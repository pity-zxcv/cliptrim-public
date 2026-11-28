use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{
    AudioPolicy, Clip, EditList, EncoderKind, RationalTime, SmartRenderClipDecision,
    SmartRenderEvaluation, SmartRenderSourceInfo, evaluate_smart_render,
};

use crate::audio::prepare_audio;
use crate::audio::{AAC_BITRATE, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, AudioTimeline};
use crate::encoder::{AacEncoder, AacEncoderSettings, Nv12Encoder, Nv12EncoderSettings};
use crate::gpu::Gpu;
use crate::input::VideoInput;
use crate::packetmux::{
    PacketAudioCopySegment, PacketCopySegment, PacketMuxInput, VideoParameterSets,
    mux_copy_segments, mux_copy_segments_with_audio, validate_packet_output,
};
use crate::render_types::{
    RenderOptions, RenderReport, SerialRenderFn, VideoEncoderBackend, clip_output_frame_count,
};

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
            let (copy_start_keyframes, copy_end_boundaries) = copy_boundary_info(input);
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
                copy_start_keyframes: Some(copy_start_keyframes),
                copy_end_boundaries: Some(copy_end_boundaries),
                has_b_frames: has_presentation_reordering(input),
            })
        })
        .collect();
    evaluate_smart_render(edit, &probes, expected_output_profile)
}

/// Calculate copy-safe boundaries from the presentation/decode permutation.
/// A boundary is aligned when every frame before it in presentation order is
/// also before every later frame in decode order. Ending a copied span there
/// cannot leave a copied frame dependent on a future packet that was cut away.
/// Starts are the sync samples themselves: open-GOP random-access points are
/// usable because leading pictures before their presentation time belong to
/// the re-encoded head and are omitted from the copied packet list. Ends use
/// every aligned presentation boundary in reordered streams; in un-reordered
/// streams the historical keyframe boundary rule is retained.
fn has_presentation_reordering(input: &VideoInput) -> bool {
    (0..input.frame_count)
        .any(|presentation| input.presentation_to_decode(presentation) != presentation)
}

fn copy_boundary_info(input: &VideoInput) -> (Vec<u64>, Vec<u64>) {
    let frame_count = input.frame_count;
    if frame_count == 0 {
        return (Vec::new(), Vec::new());
    }
    let permutation: Vec<isize> = (0..frame_count)
        .map(|presentation| input.presentation_to_decode(presentation) as isize)
        .collect();
    let mut prefix_max_decode = vec![-1isize; frame_count + 1];
    for presentation in 0..frame_count {
        prefix_max_decode[presentation + 1] =
            prefix_max_decode[presentation].max(permutation[presentation]);
    }
    let mut suffix_min_decode = vec![frame_count as isize; frame_count + 1];
    for presentation in (0..frame_count).rev() {
        suffix_min_decode[presentation] =
            suffix_min_decode[presentation + 1].min(permutation[presentation]);
    }
    let mut aligned = vec![false; frame_count + 1];
    for boundary in 0..=frame_count {
        aligned[boundary] = prefix_max_decode[boundary] < suffix_min_decode[boundary];
    }

    let mut keyframes = input.keyframe_presentation_ordinals();
    keyframes.sort_unstable();
    keyframes.dedup();
    let copy_ends = if has_presentation_reordering(input) {
        (1..=frame_count)
            .filter(|boundary| aligned[*boundary])
            .map(|boundary| boundary as u64)
            .collect()
    } else {
        keyframes.clone()
    };
    (keyframes, copy_ends)
}

pub(crate) fn try_smart_render(request: SmartRenderRequest<'_>) -> Result<SmartRenderOutcome> {
    let has_smart_work =
        request.evaluation.copy_clips > 0 || request.evaluation.clips.iter().any(needs_gop_bridge);
    if !has_smart_work {
        return Ok(SmartRenderOutcome::FallBack(
            "no clip satisfies the packet-copy or GOP-bridge prerequisites".to_string(),
        ));
    }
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

    let result = smart_render_inner(&request, &work_dir);
    let _ = std::fs::remove_dir_all(&work_dir);
    match result {
        Ok(report) => Ok(SmartRenderOutcome::Rendered(Box::new(report))),
        Err(error) => {
            let _ = std::fs::remove_file(request.temp_output_path);
            Ok(SmartRenderOutcome::FallBack(format!("{error:#}")))
        }
    }
}

fn needs_gop_bridge(decision: &SmartRenderClipDecision) -> bool {
    !decision.copy && decision.bridge_possible && decision.bridge_reencode_seconds > 0.0
}

fn smart_render_inner(request: &SmartRenderRequest<'_>, work_dir: &Path) -> Result<RenderReport> {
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
    let expected_frames: usize = edit.tracks[0]
        .clips
        .iter()
        .map(|clip| clip_output_frame_count(clip, output_fps))
        .sum();
    let expected_duration = expected_frames as f64 / output_fps;
    let any_bridge = evaluation.clips.iter().any(needs_gop_bridge);
    let independent_copy_audio = edit.project.audio_policy == AudioPolicy::Keep
        && edit.audio_tracks.is_empty()
        && evaluation
            .clips
            .iter()
            .all(|decision| decision.copy || needs_gop_bridge(decision));
    let continuous_audio =
        any_bridge && edit.project.audio_policy == AudioPolicy::Keep && !independent_copy_audio;

    let mut packet_inputs: Vec<PacketMuxInput> = Vec::new();
    let mut source_packet_input: HashMap<String, usize> = HashMap::new();
    let mut segments = Vec::new();
    let mut rendered_reports = Vec::new();
    let mut warnings = Vec::new();
    if options.video_encoder_backend == VideoEncoderBackend::Amf
        && evaluation.clips.iter().any(|decision| !decision.copy)
    {
        warnings.push(
            "smart render re-encode pieces use Media Foundation; the direct AMF encoder setting applies to full re-encode output".to_string(),
        );
    }
    let mut rendered_any = false;
    let mut copied_audio_segments = Vec::new();

    // Probe both Media Foundation encoder implementations before rendering
    // bridge pieces. When one of them produces parameter sets identical to
    // the source, prefer that single-description output; otherwise the preferred encoder is
    // used and the mux carries/injects the differing parameter sets explicitly.
    let hardware_parameters =
        probe_reencode_parameters(&gpu, edit, work_dir, EncoderKind::Hardware)
            .map_err(|error| {
                warnings.push(format!(
                    "hardware encoder parameter probe failed: {error:#}"
                ));
                error
            })
            .ok();
    let software_parameters =
        probe_reencode_parameters(&gpu, edit, work_dir, EncoderKind::Software)
            .map_err(|error| {
                warnings.push(format!(
                    "software encoder parameter probe failed: {error:#}"
                ));
                error
            })
            .ok();

    let continuous_audio_path = if continuous_audio {
        let timeline = prepare_audio(edit, base_dir, expected_duration)?
            .ok_or_else(|| anyhow!("GOP bridge expected an output audio timeline"))?;
        let path = work_dir.join("continuous-audio.mp4");
        encode_continuous_audio(&timeline, &path)?;
        Some(path)
    } else {
        None
    };

    for (clip, decision) in edit.tracks[0].clips.iter().zip(evaluation.clips.iter()) {
        if decision.copy {
            let input_index = open_source_input(
                edit,
                inputs,
                base_dir,
                &mut packet_inputs,
                &mut source_packet_input,
                clip,
            )?;
            let input = inputs
                .get(&clip.source_id)
                .ok_or_else(|| anyhow!("missing input '{}'", clip.source_id))?;
            if independent_copy_audio
                && let Some(audio) =
                    audio_copy_segment_for_clip(&packet_inputs[input_index], input_index, clip)?
            {
                copied_audio_segments.push(audio);
            }
            segments.push(copy_segment_for_clip(
                input,
                &packet_inputs[input_index],
                input_index,
                clip,
                edit.project.audio_policy,
                !continuous_audio && !independent_copy_audio,
            )?);
            continue;
        }

        if needs_gop_bridge(decision) {
            let input = inputs
                .get(&clip.source_id)
                .ok_or_else(|| anyhow!("missing input '{}'", clip.source_id))?;
            if let Some(plan) = bridge_plan(input, clip)? {
                let input_index = open_source_input(
                    edit,
                    inputs,
                    base_dir,
                    &mut packet_inputs,
                    &mut source_packet_input,
                    clip,
                )?;
                if independent_copy_audio
                    && let Some(audio) =
                        audio_copy_segment_for_clip(&packet_inputs[input_index], input_index, clip)?
                {
                    copied_audio_segments.push(audio);
                }
                let source_parameters = packet_inputs[input_index].video_parameter_sets()?;
                let encoder_kind = choose_bridge_encoder(
                    output.encoder,
                    source_parameters.as_ref(),
                    hardware_parameters.as_ref(),
                    software_parameters.as_ref(),
                );
                if plan.start < plan.copy_start {
                    rendered_any = true;
                    let index = render_bridge_piece(
                        edit,
                        clip,
                        input,
                        plan.start,
                        plan.copy_start - plan.start,
                        encoder_kind,
                        options,
                        request.serial_render,
                        work_dir,
                        &mut packet_inputs,
                        &mut rendered_reports,
                        segments.len(),
                    )?;
                    segments.push(rendered_packet_segment(index, plan.copy_start - plan.start));
                }
                segments.push(copy_segment_for_frames(
                    input,
                    &packet_inputs[input_index],
                    input_index,
                    plan.copy_start,
                    plan.copy_end - plan.copy_start,
                    false,
                    AudioPolicy::Mute,
                )?);
                if plan.copy_end < plan.end {
                    rendered_any = true;
                    let index = render_bridge_piece(
                        edit,
                        clip,
                        input,
                        plan.copy_end,
                        plan.end - plan.copy_end,
                        encoder_kind,
                        options,
                        request.serial_render,
                        work_dir,
                        &mut packet_inputs,
                        &mut rendered_reports,
                        segments.len(),
                    )?;
                    segments.push(rendered_packet_segment(index, plan.end - plan.copy_end));
                }
                continue;
            }
        }

        // Processed clips (and tiny ranges with no copyable GOP) still render
        // through the normal renderer, exactly as in the keyframe-only implementation.
        rendered_any = true;
        let index = render_whole_clip(
            edit,
            clip,
            options,
            request.serial_render,
            work_dir,
            &mut packet_inputs,
            &mut rendered_reports,
            segments.len(),
            continuous_audio,
        )?;
        let count = packet_inputs[index].video_track().sample_count();
        segments.push(rendered_packet_segment(index, count));
    }

    let mux = if independent_copy_audio {
        if copied_audio_segments.is_empty() {
            bail!("smart copy audio was requested but no source AAC range was available");
        }
        mux_copy_segments_with_audio(
            &packet_inputs,
            &segments,
            &copied_audio_segments,
            temp_output_path,
            !rendered_any,
        )?
    } else if let Some(audio_path) = continuous_audio_path {
        packet_inputs.push(PacketMuxInput::open(&audio_path)?);
        let audio_input = packet_inputs.len() - 1;
        let audio_count = packet_inputs[audio_input]
            .audio_track()
            .ok_or_else(|| anyhow!("continuous AAC output has no audio track"))?
            .sample_count();
        let audio_segments = vec![PacketAudioCopySegment {
            input: audio_input,
            audio_first: 0,
            audio_count,
            presentation_start_ticks: 0,
            presentation_duration_ticks: 0,
        }];
        mux_copy_segments_with_audio(
            &packet_inputs,
            &segments,
            &audio_segments,
            temp_output_path,
            !rendered_any,
        )?
    } else {
        mux_copy_segments(&packet_inputs, &segments, temp_output_path, !rendered_any)?
    };
    if mux.video_samples != expected_frames {
        bail!(
            "smart mux wrote {} video samples, expected {expected_frames}",
            mux.video_samples
        );
    }
    validate_packet_output(
        temp_output_path,
        expected_frames,
        output_fps,
        edit.project.audio_policy == AudioPolicy::Keep,
    )?;
    let elapsed = wall.elapsed().as_secs_f64();
    warnings.extend(
        rendered_reports
            .iter()
            .flat_map(|report| report.warnings.clone()),
    );
    Ok(RenderReport {
        output_path: final_output_path.to_string_lossy().to_string(),
        frames: expected_frames,
        output_duration_seconds: expected_duration,
        elapsed_seconds: elapsed,
        realtime_multiplier: if elapsed > 0.0 {
            expected_duration / elapsed
        } else {
            0.0
        },
        width: output.width,
        height: output.height,
        fps: output_fps,
        encoder_name: if any_bridge {
            "smart-copy+gop-bridge".to_string()
        } else if rendered_any {
            "smart-copy+reencode".to_string()
        } else {
            "smart-copy".to_string()
        },
        amf_stats: None,
        warnings,
        parallel: None,
        smart_render: Some(evaluation.clone()),
    })
}

fn open_source_input(
    edit: &EditList,
    inputs: &HashMap<String, VideoInput>,
    base_dir: &Path,
    packet_inputs: &mut Vec<PacketMuxInput>,
    source_packet_input: &mut HashMap<String, usize>,
    clip: &Clip,
) -> Result<usize> {
    if let Some(index) = source_packet_input.get(&clip.source_id) {
        return Ok(*index);
    }
    if !inputs.contains_key(&clip.source_id) {
        bail!("missing input '{}'", clip.source_id);
    }
    let source = edit
        .sources
        .iter()
        .find(|source| source.id == clip.source_id)
        .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
    let path = resolve_source_path(base_dir, source);
    packet_inputs.push(PacketMuxInput::open(&path)?);
    let index = packet_inputs.len() - 1;
    source_packet_input.insert(clip.source_id.clone(), index);
    Ok(index)
}

#[derive(Clone, Copy, Debug)]
struct BridgePlan {
    start: usize,
    end: usize,
    copy_start: usize,
    copy_end: usize,
}

fn bridge_plan(input: &VideoInput, clip: &Clip) -> Result<Option<BridgePlan>> {
    let fps = input.fps;
    let start = (clip.source_range.start.seconds() * fps).round() as usize;
    let count = (clip.source_range.duration.seconds() * fps).round() as usize;
    if count == 0 || start + count > input.frame_count {
        return Ok(None);
    }
    let end = start + count;
    let (copy_start_keyframes, copy_end_boundaries) = copy_boundary_info(input);
    let copy_start_keyframes: Vec<usize> = copy_start_keyframes
        .into_iter()
        .map(|frame| frame as usize)
        .collect();
    let copy_end_boundaries: Vec<usize> = copy_end_boundaries
        .into_iter()
        .map(|frame| frame as usize)
        .collect();
    let copy_start = copy_start_keyframes
        .iter()
        .copied()
        .find(|frame| *frame >= start)
        .unwrap_or(input.frame_count);
    let copy_end = if end == input.frame_count || copy_end_boundaries.contains(&end) {
        end
    } else {
        copy_end_boundaries
            .iter()
            .copied()
            .filter(|frame| *frame <= end)
            .max()
            .unwrap_or(0)
    };
    if copy_end <= copy_start {
        return Ok(None);
    }
    Ok(Some(BridgePlan {
        start,
        end,
        copy_start,
        copy_end,
    }))
}

fn choose_bridge_encoder(
    preferred: EncoderKind,
    source: Option<&VideoParameterSets>,
    hardware: Option<&VideoParameterSets>,
    software: Option<&VideoParameterSets>,
) -> EncoderKind {
    let matches = |candidate: Option<&VideoParameterSets>| matches!((source, candidate), (Some(source), Some(candidate)) if source.key() == candidate.key());
    let alternate = match preferred {
        EncoderKind::Hardware => EncoderKind::Software,
        EncoderKind::Software => EncoderKind::Hardware,
    };
    let preferred_parameters = match preferred {
        EncoderKind::Hardware => hardware,
        EncoderKind::Software => software,
    };
    let alternate_parameters = match alternate {
        EncoderKind::Hardware => hardware,
        EncoderKind::Software => software,
    };
    if matches(preferred_parameters) {
        preferred
    } else if matches(alternate_parameters) {
        alternate
    } else {
        preferred
    }
}

#[allow(clippy::too_many_arguments)]
fn render_bridge_piece(
    edit: &EditList,
    clip: &Clip,
    input: &VideoInput,
    start_frame: usize,
    frame_count: usize,
    encoder_kind: EncoderKind,
    options: &RenderOptions,
    serial_render: SerialRenderFn,
    work_dir: &Path,
    packet_inputs: &mut Vec<PacketMuxInput>,
    rendered_reports: &mut Vec<RenderReport>,
    tag: usize,
) -> Result<usize> {
    let mut child_edit = edit.clone();
    child_edit.smart_render = None;
    child_edit.project.audio_policy = AudioPolicy::Mute;
    child_edit.project.output.encoder = encoder_kind;
    // LosslessCut uses 1.2x for the same reason: the bridge is a second
    // generation, so do not make it lower quality than the surrounding copy.
    let source_bitrate = (input.bitrate_mbps * 1_000_000.0 * 1.2).round() as u32;
    child_edit.project.output.bitrate = child_edit.project.output.bitrate.max(source_bitrate);
    let mut child_clip = clip.clone();
    child_clip.source_range.start = frame_time(
        start_frame,
        edit.project.output.fps.num,
        edit.project.output.fps.den,
    );
    child_clip.source_range.duration = frame_time(
        frame_count,
        edit.project.output.fps.num,
        edit.project.output.fps.den,
    );
    child_edit.tracks[0].clips = vec![child_clip];
    render_child_edit(
        &child_edit,
        options,
        serial_render,
        work_dir,
        packet_inputs,
        rendered_reports,
        tag,
        frame_count,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_whole_clip(
    edit: &EditList,
    clip: &Clip,
    options: &RenderOptions,
    serial_render: SerialRenderFn,
    work_dir: &Path,
    packet_inputs: &mut Vec<PacketMuxInput>,
    rendered_reports: &mut Vec<RenderReport>,
    tag: usize,
    continuous_audio: bool,
) -> Result<usize> {
    let mut child_edit = edit.clone();
    child_edit.smart_render = None;
    if continuous_audio {
        child_edit.project.audio_policy = AudioPolicy::Mute;
    }
    child_edit.tracks[0].clips = vec![clip.clone()];
    let frame_count = clip_output_frame_count(clip, edit.project.output.fps.fps());
    render_child_edit(
        &child_edit,
        options,
        serial_render,
        work_dir,
        packet_inputs,
        rendered_reports,
        tag,
        frame_count,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_child_edit(
    child_edit: &EditList,
    options: &RenderOptions,
    serial_render: SerialRenderFn,
    work_dir: &Path,
    packet_inputs: &mut Vec<PacketMuxInput>,
    rendered_reports: &mut Vec<RenderReport>,
    tag: usize,
    expected_frames: usize,
) -> Result<usize> {
    let rendered_path = work_dir.join(format!("reencode-{tag}.mp4"));
    let child_edit_path = work_dir.join(format!("reencode-{tag}.json"));
    // Top-level tests may use RenderOptions::output_size_override with small
    // synthetic frames. Validation happens before that override inside the
    // recursive renderer, so the serialized child needs a schema-supported
    // size; the override below restores the actual bridge dimensions before
    // probing/rendering.
    let mut serialized_edit = child_edit.clone();
    if options.output_size_override.is_some() {
        serialized_edit.project.output.width = 1920;
        serialized_edit.project.output.height = 1080;
    }
    std::fs::write(
        &child_edit_path,
        serde_json::to_string_pretty(&serialized_edit)?,
    )?;
    let mut child_options = options.clone();
    // Smart-render pieces are concatenated with compressed source packets.
    // Keep them on Media Foundation independently of the full-render backend:
    // AMF's SPS/PPS differ from MF-encoded sources and produce multiple sample
    // descriptions that ClipTrim's sample_table reader rejects.
    child_options.video_encoder_backend = VideoEncoderBackend::Mf;
    child_options.parallel_encode = false;
    child_options.frames_png_dir = None;
    rendered_reports.push(serial_render(
        &child_edit_path,
        &rendered_path,
        &rendered_path,
        &child_options,
        None,
    )?);
    crate::input::mp4color::ensure_bt709_limited_colr(&rendered_path).with_context(|| {
        format!(
            "write deterministic BT.709 color metadata to smart-render segment {}",
            rendered_path.display()
        )
    })?;
    packet_inputs.push(PacketMuxInput::open(&rendered_path)?);
    let index = packet_inputs.len() - 1;
    let actual = packet_inputs[index].video_track().sample_count();
    if actual != expected_frames {
        bail!("bridge piece has {actual} frames, expected {expected_frames}");
    }
    Ok(index)
}

fn frame_time(frames: usize, fps_num: u32, fps_den: u32) -> RationalTime {
    RationalTime::new(frames as i64 * i64::from(fps_den), i64::from(fps_num))
}

fn rendered_packet_segment(input: usize, frame_count: usize) -> PacketCopySegment {
    PacketCopySegment {
        input,
        video_first: 0,
        video_count: frame_count,
        video_indices: None,
        audio_first: None,
        audio_count: 0,
        inject_video_parameter_sets: true,
    }
}

fn encode_continuous_audio(timeline: &AudioTimeline, path: &Path) -> Result<()> {
    let mut encoder = AacEncoder::new(
        path,
        AacEncoderSettings {
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
            bitrate: AAC_BITRATE,
        },
    )?;
    let chunk_frames = AUDIO_SAMPLE_RATE as usize / 2;
    let chunk_len = chunk_frames * timeline.channels as usize;
    for chunk in timeline.samples.chunks(chunk_len.max(1)) {
        encoder.write_pcm(chunk)?;
    }
    encoder.finalize()?;
    Ok(())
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
            use_hardware: output.encoder == EncoderKind::Hardware,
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
    encoder_kind: EncoderKind,
) -> Result<VideoParameterSets> {
    let output = &edit.project.output;
    let probe_path = work_dir.join(format!("encoder-probe-{encoder_kind:?}.mp4"));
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
            use_hardware: encoder_kind == EncoderKind::Hardware,
        },
    )?;
    encoder.write_nv12_bytes(&vec![
        0u8;
        output.width as usize * output.height as usize * 3 / 2
    ])?;
    encoder.finalize()?;
    let probe = PacketMuxInput::open(&probe_path)?;
    probe
        .video_parameter_sets()?
        .ok_or_else(|| anyhow!("platform output encoder did not produce H.264/HEVC parameters"))
}

fn audio_copy_segment_for_clip(
    packet_input: &PacketMuxInput,
    input_index: usize,
    clip: &Clip,
) -> Result<Option<PacketAudioCopySegment>> {
    let Some(track) = packet_input.audio_track() else {
        return Ok(None);
    };
    if track.sample_count() == 0 {
        return Ok(None);
    }
    let timescale = track.time_scale as f64;
    let start_ticks = (clip.source_range.start.seconds() * timescale).round() as i64;
    let end_ticks = ((clip.source_range.start.seconds() + clip.source_range.duration.seconds())
        * timescale)
        .round() as i64;
    if end_ticks <= start_ticks {
        return Ok(None);
    }

    let mut first_overlapping = None;
    for index in 0..track.sample_count() {
        let sample = track.sample_at(index);
        let end = sample.pts + i64::from(sample.duration);
        if sample.pts < end_ticks && end > start_ticks {
            first_overlapping = Some(index);
            break;
        }
    }
    let Some(first_overlapping) = first_overlapping else {
        return Ok(None);
    };
    // AAC uses MDCT overlap-add. Carry one preceding access unit as decoder
    // context, then hide it with this segment's edit-list entry. When the cut
    // is inside an access unit, that containing packet is additionally hidden
    // up to the exact presentation start.
    let first = first_overlapping.saturating_sub(1);
    let mut last = first;
    for index in first..track.sample_count() {
        let sample = track.sample_at(index);
        if sample.pts >= end_ticks {
            break;
        }
        last = index;
    }
    let presentation_start = (start_ticks - track.sample_at(first).pts).max(0);
    Ok(Some(PacketAudioCopySegment {
        input: input_index,
        audio_first: first,
        audio_count: last + 1 - first,
        presentation_start_ticks: presentation_start,
        presentation_duration_ticks: end_ticks - start_ticks,
    }))
}

fn copy_segment_for_clip(
    input: &VideoInput,
    packet_input: &PacketMuxInput,
    input_index: usize,
    clip: &Clip,
    audio_policy: AudioPolicy,
    include_audio: bool,
) -> Result<PacketCopySegment> {
    let fps = input.fps;
    let first = (clip.source_range.start.seconds() * fps).round() as usize;
    let count = (clip.source_range.duration.seconds() * fps).round() as usize;
    copy_segment_for_frames(
        input,
        packet_input,
        input_index,
        first,
        count,
        include_audio,
        audio_policy,
    )
}

#[allow(clippy::too_many_arguments)]
fn copy_segment_for_frames(
    input: &VideoInput,
    packet_input: &PacketMuxInput,
    input_index: usize,
    first: usize,
    count: usize,
    include_audio: bool,
    audio_policy: AudioPolicy,
) -> Result<PacketCopySegment> {
    let fps = input.fps;
    if first + count > input.frame_count || count == 0 {
        bail!("copy range {first} + {count} exceeds input frames");
    }
    // Select packets by their presentation ordinals, then emit them in decode
    // order. For a closed GOP this is the old contiguous decode range. At an
    // open-GOP copy start it also drops the leading pictures whose
    // presentation belongs to the re-encoded head, while keeping the random
    // access keyframe and all decodable trailing pictures.
    let mut video_indices: Vec<usize> = (first..first + count)
        .map(|presentation| input.presentation_to_decode(presentation))
        .collect();
    video_indices.sort_unstable();
    if video_indices.windows(2).any(|pair| pair[0] == pair[1]) {
        bail!("copy range maps multiple presentation frames to one packet");
    }
    let video_first = *video_indices
        .first()
        .ok_or_else(|| anyhow!("copy range selected no video packets"))?;
    let video_count = video_indices.len();
    let (audio_first, audio_count) = if include_audio && audio_policy == AudioPolicy::Keep {
        match packet_input.audio_track() {
            Some(track) => audio_range(track, first as f64 / fps, (first + count) as f64 / fps),
            None => (None, 0),
        }
    } else {
        (None, 0)
    };
    Ok(PacketCopySegment {
        input: input_index,
        video_first,
        video_count,
        video_indices: Some(video_indices),
        audio_first,
        audio_count,
        inject_video_parameter_sets: false,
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
