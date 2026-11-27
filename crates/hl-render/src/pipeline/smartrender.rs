use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{
    AudioPolicy, Clip, EditList, SmartRenderEvaluation, SmartRenderSourceInfo,
    evaluate_smart_render,
};

use crate::encoder::{Nv12Encoder, Nv12EncoderSettings};
use crate::gpu::Gpu;
use crate::input::VideoInput;
use crate::packetmux::validate_packet_output;
use crate::packetmux::{PacketCopySegment, PacketMuxInput, mux_copy_segments, whole_file_segments};
use crate::render_types::{RenderOptions, RenderReport, SerialRenderFn, clip_output_frame_count};

pub(crate) enum SmartRenderOutcome {
    Rendered(Box<RenderReport>),
    FallBack(String),
}

pub(crate) struct SmartRenderRequest<'a> {
    pub edit: &'a EditList,
    pub inputs: &'a HashMap<String, VideoInput>,
    pub base_dir: &'a Path,
    pub temp_output_path: &'a Path,
    pub final_output_path: &'a Path,
    pub options: &'a RenderOptions,
    pub evaluation: SmartRenderEvaluation,
    pub serial_render: SerialRenderFn,
    pub wall: Instant,
}

/// Build the renderer-side probe facts consumed by the pure evaluator in
/// hl-editlist. Color metadata currently comes from the validated EditList
/// source record; codec, profile, size, keyframes, and reordering come from the
/// actual MP4 sample table and decoder configuration.
pub(crate) fn evaluate_sources(
    edit: &EditList,
    inputs: &HashMap<String, VideoInput>,
    expected_output_profile: Option<&str>,
) -> SmartRenderEvaluation {
    let probes: Vec<SmartRenderSourceInfo> = edit
        .sources
        .iter()
        .filter_map(|source| {
            let input = inputs.get(&source.id)?;
            let codec = input.codec();
            Some(SmartRenderSourceInfo {
                source_id: source.id.clone(),
                fps: input.fps,
                width: input.width,
                height: input.height,
                frame_count: input.frame_count as u64,
                codec: codec.name().to_string(),
                profile: codec.profile().to_string(),
                color_space: input.color_space().unwrap_or(source.color_space),
                keyframes: input.keyframe_presentation_ordinals(),
                has_b_frames: input.has_b_frame_reordering(),
            })
        })
        .collect();
    evaluate_smart_render(edit, &probes, expected_output_profile)
}

pub(crate) fn try_smart_render(request: SmartRenderRequest<'_>) -> Result<SmartRenderOutcome> {
    if request.evaluation.copy_clips == 0 {
        return Ok(SmartRenderOutcome::FallBack(
            "no clip satisfies the packet-copy prerequisites".to_string(),
        ));
    }
    let mixed = request.evaluation.copy_clips != request.evaluation.total_clips;
    let work_dir = request
        .temp_output_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(
            ".{}-smart-{}",
            request
                .temp_output_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("render"),
            std::process::id()
        ));
    if work_dir.exists() {
        std::fs::remove_dir_all(&work_dir)?;
    }
    std::fs::create_dir_all(&work_dir)?;

    let result = smart_render_inner(&request, mixed, &work_dir);
    let _ = std::fs::remove_dir_all(&work_dir);
    match result {
        Ok(report) => Ok(SmartRenderOutcome::Rendered(Box::new(report))),
        Err(error) => {
            let _ = std::fs::remove_file(request.temp_output_path);
            Ok(SmartRenderOutcome::FallBack(format!("{error:#}")))
        }
    }
}

fn smart_render_inner(
    request: &SmartRenderRequest<'_>,
    mixed: bool,
    work_dir: &Path,
) -> Result<RenderReport> {
    let edit = request.edit;
    let inputs = request.inputs;
    let base_dir = request.base_dir;
    let temp_output_path = request.temp_output_path;
    let final_output_path = request.final_output_path;
    let options = request.options;
    let evaluation = &request.evaluation;
    let wall = request.wall;
    let gpu = Gpu::create()?;
    let output = &edit.project.output;
    let output_fps = output.fps.fps();
    let mut packet_inputs: Vec<PacketMuxInput> = Vec::new();
    let mut source_packet_input: HashMap<String, usize> = HashMap::new();
    let mut rendered_input: HashMap<String, usize> = HashMap::new();
    let mut segments = Vec::new();
    let mut rendered_reports = Vec::new();

    // When re-encoded clips are mixed with copied clips, first measure the
    // platform encoder's actual H.264 parameter sets. A mismatch is not papered
    // over: the caller falls back to a full re-encode.
    let reencode_parameters = if mixed {
        Some(probe_reencode_parameters(&gpu, edit, work_dir)?)
    } else {
        None
    };

    for (clip, decision) in edit.tracks[0].clips.iter().zip(evaluation.clips.iter()) {
        if decision.copy {
            let input = inputs
                .get(&clip.source_id)
                .ok_or_else(|| anyhow!("missing input '{}'", clip.source_id))?;
            let source = edit
                .sources
                .iter()
                .find(|source| source.id == clip.source_id)
                .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
            let input_index = match source_packet_input.get(&clip.source_id) {
                Some(index) => *index,
                None => {
                    let path = resolve_source_path(base_dir, source);
                    packet_inputs.push(PacketMuxInput::open(&path)?);
                    let index = packet_inputs.len() - 1;
                    source_packet_input.insert(clip.source_id.clone(), index);
                    index
                }
            };
            if let Some(expected) = &reencode_parameters {
                let actual = packet_inputs[input_index]
                    .h264_parameter_sets()?
                    .ok_or_else(|| anyhow!("copied input is not H.264"))?;
                if actual.avcc_key() != expected.avcc_key() {
                    bail!(
                        "re-encoded H.264 SPS/PPS do not match copied source '{}'; full re-encode is required",
                        clip.source_id
                    );
                }
            }
            segments.push(copy_segment_for_clip(
                input,
                &packet_inputs[input_index],
                input_index,
                clip,
                edit.project.audio_policy,
            )?);
        } else {
            let rendered_path = work_dir.join(format!("reencode-{}.mp4", segments.len()));
            if !rendered_input.contains_key(&clip.id) {
                let mut child_edit = edit.clone();
                child_edit.smart_render = None;
                child_edit.tracks[0].clips = vec![clip.clone()];
                let child_edit_path = work_dir.join(format!("reencode-{}.json", segments.len()));
                std::fs::write(&child_edit_path, serde_json::to_string_pretty(&child_edit)?)?;
                let mut child_options = options.clone();
                child_options.parallel_encode = false;
                child_options.frames_png_dir = None;
                rendered_reports.push((request.serial_render)(
                    &child_edit_path,
                    &rendered_path,
                    &rendered_path,
                    &child_options,
                    None,
                )?);
                crate::input::mp4color::ensure_bt709_limited_colr(&rendered_path).with_context(
                    || {
                        format!(
                            "write deterministic BT.709 color metadata to smart-render segment {}",
                            rendered_path.display()
                        )
                    },
                )?;
                packet_inputs.push(PacketMuxInput::open(&rendered_path)?);
                rendered_input.insert(clip.id.clone(), packet_inputs.len() - 1);
            }
            let input_index = rendered_input[&clip.id];
            let mut whole = whole_file_segments(&packet_inputs[input_index..input_index + 1]);
            let mut segment = whole.remove(0);
            segment.input = input_index;
            segments.push(segment);
        }
    }

    let _mux = mux_copy_segments(&packet_inputs, &segments, temp_output_path, mixed)?;
    let expected_frames: usize = edit.tracks[0]
        .clips
        .iter()
        .map(|clip| clip_output_frame_count(clip, output_fps))
        .sum();
    validate_packet_output(
        temp_output_path,
        expected_frames,
        output_fps,
        edit.project.audio_policy == AudioPolicy::Keep,
    )?;
    let elapsed = wall.elapsed().as_secs_f64();
    let output_duration = expected_frames as f64 / output_fps;
    Ok(RenderReport {
        output_path: final_output_path.to_string_lossy().to_string(),
        frames: expected_frames,
        output_duration_seconds: output_duration,
        elapsed_seconds: elapsed,
        realtime_multiplier: if elapsed > 0.0 {
            output_duration / elapsed
        } else {
            0.0
        },
        width: output.width,
        height: output.height,
        fps: output_fps,
        encoder_name: if mixed {
            "smart-copy+reencode".to_string()
        } else {
            "smart-copy".to_string()
        },
        warnings: rendered_reports
            .iter()
            .flat_map(|report| report.warnings.clone())
            .collect(),
        parallel: None,
        smart_render: Some(evaluation.clone()),
    })
}

/// Encode one black frame with the exact output settings and return the H.264
/// profile string seen in the resulting sample entry. Smart render uses this
/// measured value instead of guessing which profile Media Foundation selects.
pub(crate) fn probe_output_profile(gpu: &Gpu, edit: &EditList, work_dir: &Path) -> Result<String> {
    let output = &edit.project.output;
    let probe_path = work_dir.join("profile-probe.mp4");
    let mut encoder = Nv12Encoder::new(
        gpu,
        &probe_path,
        &Nv12EncoderSettings {
            codec: match output.codec {
                hl_editlist::Codec::H264 => "h264",
                hl_editlist::Codec::Hevc => "hevc",
            }
            .into(),
            width: output.width,
            height: output.height,
            fps_num: output.fps.num,
            fps_den: output.fps.den,
            bitrate: output.bitrate,
            use_hardware: output.encoder == hl_editlist::EncoderKind::Hardware,
        },
    )?;
    encoder.write_nv12_bytes(&vec![
        0u8;
        output.width as usize * output.height as usize * 3 / 2
    ])?;
    encoder.finalize()?;
    let probe = VideoInput::open(&probe_path)?;
    Ok(probe.codec().profile().to_string())
}

fn probe_reencode_parameters(
    gpu: &Gpu,
    edit: &EditList,
    work_dir: &Path,
) -> Result<crate::packetmux::H264ParameterSets> {
    let output = &edit.project.output;
    let probe_path = work_dir.join("encoder-probe.mp4");
    let mut encoder = Nv12Encoder::new(
        gpu,
        &probe_path,
        &Nv12EncoderSettings {
            codec: match output.codec {
                hl_editlist::Codec::H264 => "h264",
                hl_editlist::Codec::Hevc => "hevc",
            }
            .into(),
            width: output.width,
            height: output.height,
            fps_num: output.fps.num,
            fps_den: output.fps.den,
            bitrate: output.bitrate,
            use_hardware: output.encoder == hl_editlist::EncoderKind::Hardware,
        },
    )?;
    encoder.write_nv12_bytes(&vec![
        0u8;
        output.width as usize * output.height as usize * 3 / 2
    ])?;
    encoder.finalize()?;
    let probe = PacketMuxInput::open(&probe_path)?;
    probe
        .h264_parameter_sets()?
        .ok_or_else(|| anyhow!("platform output encoder did not produce H.264"))
}

fn copy_segment_for_clip(
    input: &VideoInput,
    packet_input: &PacketMuxInput,
    input_index: usize,
    clip: &Clip,
    audio_policy: AudioPolicy,
) -> Result<PacketCopySegment> {
    let fps = input.fps;
    let first = (clip.source_range.start.seconds() * fps).round() as usize;
    let count = (clip.source_range.duration.seconds() * fps).round() as usize;
    if first + count > input.frame_count || count == 0 {
        bail!("copy range {} + {count} exceeds input frames", first);
    }
    let decode_first = input.presentation_to_decode(first);
    let decode_end = input.presentation_to_decode(first + count - 1);
    if decode_end < decode_first {
        bail!("copy range is reordered and cannot be represented as one decode range");
    }
    let video_count = decode_end + 1 - decode_first;
    let (audio_first, audio_count) = if audio_policy == AudioPolicy::Keep {
        match packet_input.audio_track() {
            Some(track) => audio_range(track, first as f64 / fps, (first + count) as f64 / fps),
            None => (None, 0),
        }
    } else {
        (None, 0)
    };
    Ok(PacketCopySegment {
        input: input_index,
        video_first: decode_first,
        video_count,
        audio_first,
        audio_count,
        inject_h264_parameter_sets: false,
    })
}

fn audio_range(
    track: &cliptrim_media::export::sample_table::Mp4SampleTrack,
    start: f64,
    end: f64,
) -> (Option<usize>, usize) {
    let mut first_audio = None;
    let mut last_audio = None;
    for ordinal in 0..track.sample_count() {
        let sample = track.sample_at(ordinal);
        let sample_start = sample.pts as f64 / track.time_scale as f64;
        let sample_end = (sample.pts + i64::from(sample.duration)) as f64 / track.time_scale as f64;
        if sample_end > start + 1e-9 && sample_start < end - 1e-9 {
            first_audio.get_or_insert(ordinal);
            last_audio = Some(ordinal);
        }
    }
    match (first_audio, last_audio) {
        (Some(first), Some(last)) => (Some(first), last + 1 - first),
        _ => (None, 0),
    }
}

fn resolve_source_path(base_dir: &Path, source: &hl_editlist::Source) -> PathBuf {
    let path = PathBuf::from(&source.path);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}
