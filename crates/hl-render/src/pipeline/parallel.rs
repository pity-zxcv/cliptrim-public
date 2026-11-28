use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{Clip, EditList, EncoderKind, RationalTime, TimeMap, validate_editlist};

use crate::packetmux::{PacketMuxInput, mux_copy_segments, whole_file_segments};
use crate::render_types::{
    ParallelRenderReport, RenderOptions, RenderProgressCallback, RenderReport, SerialRenderFn,
    clip_output_frame_count,
};

/// Render an EditList as several independent constant-speed timeline slices.
/// Unsupported shapes (speed curves, timed effects, extra audio beds) fall back
/// to the normal serial renderer rather than changing correctness rules.
pub(crate) fn render_parallel_inner(
    editlist_path: &Path,
    temp_output_path: &Path,
    final_output_path: &Path,
    options: &RenderOptions,
    serial_render: SerialRenderFn,
    progress: Option<RenderProgressCallback>,
) -> Result<RenderReport> {
    let wall = Instant::now();
    let edit_text = std::fs::read_to_string(editlist_path)
        .with_context(|| format!("read EditList {}", editlist_path.display()))?;
    let edit: EditList = serde_json::from_str(&edit_text)
        .with_context(|| format!("parse EditList {}", editlist_path.display()))?;
    let validation = validate_editlist(&edit);
    if !validation.errors.is_empty() {
        let details = validation
            .errors
            .iter()
            .map(|error| format!("{}: {}", error.path, error.message))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("EditList validation failed before parallel render:\n{details}");
    }
    if let Some(reason) = unsupported_reason(&edit) {
        let mut serial_options = options.clone();
        serial_options.parallel_encode = false;
        let mut report = serial_render(
            editlist_path,
            temp_output_path,
            final_output_path,
            &serial_options,
            progress,
        )?;
        report.warnings.push(format!(
            "parallel encode fell back to serial render: {reason}"
        ));
        return Ok(report);
    }

    let output_fps = options
        .output_fps_override
        .unwrap_or(edit.project.output.fps)
        .fps();
    let total_frames: usize = edit.tracks[0]
        .clips
        .iter()
        .map(|clip| clip_output_frame_count(clip, output_fps))
        .sum();
    let requested = options.parallel_segments.min(total_frames).max(2);
    let effective_rate = options
        .output_fps_override
        .unwrap_or(edit.project.output.fps);
    let boundaries = split_boundaries(total_frames, requested, &effective_rate);
    let segment_count = boundaries.len() - 1;
    if segment_count < 2 {
        let mut serial_options = options.clone();
        serial_options.parallel_encode = false;
        return serial_render(
            editlist_path,
            temp_output_path,
            final_output_path,
            &serial_options,
            progress,
        );
    }

    let work_dir = temp_output_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(
            ".{}-parallel-{}",
            temp_output_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("render"),
            std::process::id()
        ));
    if work_dir.exists() {
        std::fs::remove_dir_all(&work_dir)
            .with_context(|| format!("remove stale parallel work dir {}", work_dir.display()))?;
    }
    std::fs::create_dir_all(&work_dir)
        .with_context(|| format!("create parallel work dir {}", work_dir.display()))?;

    let mut segment_jobs = Vec::new();
    for segment in 0..segment_count {
        let (mut segment_edit, tap_source_ranges) = split_segment_edit(
            &edit,
            boundaries[segment],
            boundaries[segment + 1],
            output_fps,
            segment,
        )?;
        segment_edit.project.output.encoder = if segment % 2 == 0 {
            EncoderKind::Hardware
        } else {
            EncoderKind::Software
        };
        let edit_path = work_dir.join(format!("segment-{segment}.json"));
        let output_path = work_dir.join(format!("segment-{segment}.mp4"));
        let options_path = work_dir.join(format!("segment-{segment}.options.json"));
        std::fs::write(&edit_path, serde_json::to_string_pretty(&segment_edit)?)?;
        let mut child_options = options.clone();
        child_options.parallel_encode = false;
        child_options.frames_png_dir = None;
        child_options.parallel_tap_source_ranges = tap_source_ranges;
        std::fs::write(&options_path, serde_json::to_string_pretty(&child_options)?)?;
        segment_jobs.push((edit_path, output_path, options_path));
    }

    // AMD's current user-mode driver keeps video-processor interpolation data in
    // process-global state. Two in-process renderers overlap in that state and
    // one eventually reads a null table in VideoProcessorBlt. Isolate each
    // encode segment in its own process; the segments still run concurrently,
    // but every process has only one video-processor pipeline.
    let child_exe = parallel_child_exe(options)?;
    let mut children = Vec::new();
    let mut spawn_failure = None;
    for (segment, (edit_path, output_path, options_path)) in segment_jobs.iter().enumerate() {
        let stdout_path = work_dir.join(format!("segment-{segment}.stdout.txt"));
        let stderr_path = work_dir.join(format!("segment-{segment}.stderr.txt"));
        let spawn = (|| -> Result<_> {
            let stdout = File::create(&stdout_path)
                .with_context(|| format!("create {}", stdout_path.display()))?;
            let stderr = File::create(&stderr_path)
                .with_context(|| format!("create {}", stderr_path.display()))?;
            Command::new(&child_exe)
                .arg(edit_path)
                .arg("--output")
                .arg(output_path)
                .arg("--render-options-json")
                .arg(options_path)
                .stdout(stdout)
                .stderr(stderr)
                .spawn()
                .with_context(|| format!("spawn {}", child_exe.display()))
        })();
        match spawn {
            Ok(child) => children.push((segment, child, stdout_path, stderr_path)),
            Err(error) => {
                spawn_failure = Some(error);
                break;
            }
        }
    }
    if let Some(error) = spawn_failure {
        for (_, mut child, _, _) in children {
            let _ = child.kill();
            let _ = child.wait();
        }
        return Err(error).context("spawn process-isolated parallel segment renderer");
    }

    let completed_frames = Arc::new(AtomicUsize::new(0));
    let mut indexed_reports = Vec::new();
    let mut failures = Vec::new();
    for (segment, mut child, stdout_path, stderr_path) in children {
        let status = child
            .wait()
            .with_context(|| format!("wait for parallel segment {segment}"))?;
        let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
        let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        if !status.success() {
            failures.push(format!(
                "segment {segment} exited with {status}: {}",
                stderr.trim()
            ));
            continue;
        }
        match parse_child_report(&stdout) {
            Ok(report) => {
                let total =
                    completed_frames.fetch_add(report.frames, Ordering::Relaxed) + report.frames;
                if let Some(callback) = progress.as_ref() {
                    callback(total, total_frames);
                }
                indexed_reports.push((segment, report));
            }
            Err(error) => failures.push(format!(
                "segment {segment} did not produce a render report: {error:#}"
            )),
        }
    }
    if !failures.is_empty() {
        bail!("parallel child render failed:\n{}", failures.join("\n"));
    }
    indexed_reports.sort_by_key(|(segment, _)| *segment);
    let child_reports: Vec<RenderReport> = indexed_reports
        .into_iter()
        .map(|(_, report)| report)
        .collect();

    let inputs = segment_jobs
        .iter()
        .map(|(_, output_path, _)| PacketMuxInput::open(output_path))
        .collect::<Result<Vec<_>>>()?;
    let mut segments = whole_file_segments(&inputs);
    for segment in &mut segments {
        // Independently started encoders must carry their parameter sets at
        // every concat point even when a decoder ignores stsd transitions.
        segment.inject_video_parameter_sets = true;
    }
    let mux = mux_copy_segments(&inputs, &segments, temp_output_path, false)
        .context("packet-concatenate parallel encode segments")?;
    let has_audio = inputs.iter().any(|input| input.audio_track().is_some());
    crate::packetmux::validate_packet_output(
        temp_output_path,
        total_frames,
        output_fps,
        has_audio,
    )?;

    for (_, output_path, _) in &segment_jobs {
        let _ = std::fs::remove_file(output_path);
    }
    for (edit_path, _, _) in &segment_jobs {
        let _ = std::fs::remove_file(edit_path);
    }
    for segment in 0..segment_count {
        let _ = std::fs::remove_file(work_dir.join(format!("segment-{segment}.options.json")));
        let _ = std::fs::remove_file(work_dir.join(format!("segment-{segment}.stdout.txt")));
        let _ = std::fs::remove_file(work_dir.join(format!("segment-{segment}.stderr.txt")));
    }
    let _ = std::fs::remove_dir(&work_dir);

    let elapsed = wall.elapsed().as_secs_f64();
    let output_duration = total_frames as f64 / output_fps;
    Ok(RenderReport {
        output_path: final_output_path.to_string_lossy().to_string(),
        frames: total_frames,
        output_duration_seconds: output_duration,
        elapsed_seconds: elapsed,
        realtime_multiplier: if elapsed > 0.0 {
            output_duration / elapsed
        } else {
            0.0
        },
        width: options
            .output_size_override
            .map(|(width, _)| width)
            .unwrap_or(edit.project.output.width),
        height: options
            .output_size_override
            .map(|(_, height)| height)
            .unwrap_or(edit.project.output.height),
        fps: output_fps,
        encoder_name: "parallel(hw+sw)".to_string(),
        amf_stats: None,
        warnings: {
            let mut warnings: Vec<String> = child_reports
                .iter()
                .flat_map(|report| report.warnings.iter().cloned())
                .collect();
            warnings.sort();
            warnings.dedup();
            warnings
        },
        smart_render: None,
        parallel: Some(ParallelRenderReport {
            segments: segment_count,
            segment_realtime_multipliers: child_reports
                .iter()
                .map(|report| report.realtime_multiplier)
                .collect(),
            segment_encoder_names: child_reports
                .iter()
                .map(|report| report.encoder_name.clone())
                .collect(),
            mux_video_samples: mux.video_samples,
            mux_audio_samples: mux.audio_samples,
            video_sample_descriptions: mux.video_sample_descriptions,
        }),
    })
}

fn parse_child_report(stdout: &str) -> Result<RenderReport> {
    let json = stdout
        .lines()
        .find_map(|line| line.strip_prefix("report-json: "))
        .ok_or_else(|| anyhow!("child stdout has no report-json line"))?;
    serde_json::from_str(json).context("parse child render report")
}

fn parallel_child_exe(options: &RenderOptions) -> Result<PathBuf> {
    if let Some(path) = &options.parallel_child_exe {
        if path.is_file() {
            return Ok(path.clone());
        }
        bail!(
            "configured parallel child renderer does not exist: {}",
            path.display()
        );
    }
    let current = std::env::current_exe().context("resolve current executable")?;
    if current.file_stem().and_then(|s| s.to_str()) == Some("hl-render") {
        return Ok(current);
    }
    let sibling = current
        .parent()
        .and_then(|deps| deps.parent())
        .map(|target| target.join(format!("hl-render{}", std::env::consts::EXE_SUFFIX)));
    if let Some(sibling) = sibling
        && sibling.is_file()
    {
        return Ok(sibling);
    }
    bail!(
        "could not locate the hl-render executable for process-isolated parallel encode (current executable: {})",
        current.display()
    )
}

fn unsupported_reason(edit: &EditList) -> Option<&'static str> {
    if edit.project.output.codec != hl_editlist::Codec::H264 {
        return Some("parallel encode currently has no software HEVC encoder pair");
    }
    if !edit.audio_tracks.is_empty() {
        return Some("additional audio tracks are output-timeline media and cannot yet be split");
    }
    for clip in &edit.tracks[0].clips {
        if !clip.effects.is_empty() {
            return Some("time-dependent effects cannot yet be split across encode segments");
        }
        if clip.interpolate.is_some() {
            return Some("frame interpolation cannot yet be split across encode segments");
        }
        if constant_speed(&clip.time_map).is_none() {
            return Some("non-constant speed curves cannot yet be split across encode segments");
        }
    }
    None
}

fn constant_speed(map: &TimeMap) -> Option<f64> {
    let first = map.keyframes.first()?;
    if map
        .keyframes
        .iter()
        .all(|key| (key.speed - first.speed).abs() < 1e-12)
    {
        Some(first.speed)
    } else {
        None
    }
}

fn split_boundaries(
    total_frames: usize,
    requested_segments: usize,
    fps: &hl_editlist::RationalRate,
) -> Vec<usize> {
    let mut boundaries = vec![0usize];
    let alignment = audio_aligned_video_frames(fps).unwrap_or(1);
    for index in 1..requested_segments {
        let ideal = total_frames * index / requested_segments;
        let aligned = if alignment > 1 && total_frames / requested_segments >= alignment {
            ((ideal + alignment / 2) / alignment * alignment).clamp(1, total_frames - 1)
        } else {
            ideal
        };
        if aligned > *boundaries.last().unwrap() && aligned < total_frames {
            boundaries.push(aligned);
        }
    }
    boundaries.push(total_frames);
    boundaries
}

/// Smallest positive number of video frames whose duration is also an integral
/// number of AAC frames at the renderer's fixed 48 kHz output rate.
fn audio_aligned_video_frames(fps: &hl_editlist::RationalRate) -> Option<usize> {
    const AAC_FRAME: u64 = 1024;
    const RATE: u64 = 48_000;
    for audio_frames in 1u64..=20_000 {
        let numerator = audio_frames * AAC_FRAME * u64::from(fps.num);
        let denominator = RATE * u64::from(fps.den);
        if numerator.is_multiple_of(denominator) {
            return usize::try_from(numerator / denominator).ok();
        }
    }
    None
}

type TapSourceRanges = HashMap<String, (f64, f64)>;

fn split_segment_edit(
    edit: &EditList,
    output_start_frame: usize,
    output_end_frame: usize,
    output_fps: f64,
    segment_index: usize,
) -> Result<(EditList, TapSourceRanges)> {
    let mut out = edit.clone();
    out.markers = Vec::new();
    out.audio_tracks = Vec::new();
    out.smart_render = None;
    let mut clips = Vec::new();
    let mut tap_source_ranges = HashMap::new();
    let mut clip_output_start = 0usize;
    for clip in &edit.tracks[0].clips {
        let frames = clip_output_frame_count(clip, output_fps);
        let clip_output_end = clip_output_start + frames;
        let start = output_start_frame.max(clip_output_start);
        let end = output_end_frame.min(clip_output_end);
        if start < end {
            let speed = constant_speed(&clip.time_map)
                .ok_or_else(|| anyhow!("internal error: non-constant speed in parallel split"))?;
            let local_start_seconds = (start - clip_output_start) as f64 / output_fps;
            let local_duration_seconds = (end - start) as f64 / output_fps;
            let source_start = clip.source_range.start.seconds() + speed * local_start_seconds;
            let source_duration = speed * local_duration_seconds;
            if source_duration <= 0.0 {
                clip_output_start = clip_output_end;
                continue;
            }
            let mut split: Clip = clip.clone();
            split.id = format!("{}-p{segment_index}", clip.id);
            let quantized_start = rational_seconds(source_start);
            let original_end =
                clip.source_range.start.seconds() + clip.source_range.duration.seconds();
            let ideal_end = source_start + source_duration;
            // A final segment is mathematically the original clip end. Keep
            // that exact rational endpoint instead of independently rounded
            // floating-point start+duration values, which can drift a few
            // hundred nanoseconds past the validated source duration.
            let source_end = if ideal_end >= original_end - 1.0e-6 {
                original_end
            } else {
                ideal_end
            };
            let quantized_end = rational_seconds(source_end);
            split.source_range.start = quantized_start;
            split.source_range.duration =
                rational_seconds((quantized_end.seconds() - quantized_start.seconds()).max(0.0));
            split.time_map = TimeMap::constant(speed);
            tap_source_ranges.insert(
                split.id.clone(),
                (
                    clip.source_range.start.seconds(),
                    clip.source_range.duration.seconds(),
                ),
            );
            clips.push(split);
        }
        clip_output_start = clip_output_end;
    }
    if clips.is_empty() {
        bail!("parallel split produced an empty segment");
    }
    out.tracks[0].clips = clips;
    Ok((out, tap_source_ranges))
}

fn rational_seconds(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * 1_000_000.0).round() as i64, 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_aligned_boundary_for_60fps_is_32_frames() {
        assert_eq!(
            audio_aligned_video_frames(&hl_editlist::RationalRate::FPS_60),
            Some(32)
        );
    }

    #[test]
    fn split_boundaries_are_strictly_increasing() {
        let boundaries = split_boundaries(3600, 2, &hl_editlist::RationalRate::FPS_60);
        assert_eq!(boundaries.len(), 3);
        assert_eq!(boundaries[0], 0);
        assert_eq!(boundaries[2], 3600);
        assert!(boundaries[1] > boundaries[0]);
        assert_eq!(boundaries[1] % 32, 0);
    }

    #[test]
    fn split_segment_preserves_original_tap_bounds_across_artificial_boundary() {
        let mut edit = EditList {
            schema_version: 1,
            project: hl_editlist::Project {
                output: hl_editlist::OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: hl_editlist::RationalRate::FPS_60,
                    codec: hl_editlist::Codec::H264,
                    bitrate: 1_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: hl_editlist::AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![],
            markers: vec![],
            tracks: vec![hl_editlist::Track {
                id: "video".into(),
                kind: hl_editlist::TrackKind::Video,
                clips: vec![Clip {
                    id: "clip".into(),
                    source_id: "src".into(),
                    source_range: hl_editlist::TimeRange {
                        start: RationalTime::new(10, 1),
                        duration: RationalTime::new(10, 1),
                    },
                    time_map: TimeMap::constant(1.0),
                    frame_synthesis: hl_editlist::FrameSynthesis::Nearest,
                    effects: vec![],
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                }],
            }],
            audio_tracks: vec![],
            delivery: None,
            smart_render: None,
        };
        edit.tracks[0].clips[0].frame_synthesis = hl_editlist::FrameSynthesis::Windowed {
            blur_amount: 1.0,
            weighting: hl_editlist::Weighting::Equal,
        };
        let (first, first_bounds) = split_segment_edit(&edit, 0, 160, 60.0, 0).unwrap();
        let (second, second_bounds) = split_segment_edit(&edit, 160, 600, 60.0, 1).unwrap();
        for (segment, bounds) in [(&first, &first_bounds), (&second, &second_bounds)] {
            let clip = &segment.tracks[0].clips[0];
            assert_eq!(
                bounds.get(&clip.id),
                Some(&(10.0, 10.0)),
                "artificial split boundary must not become a temporal clamp"
            );
        }
        let first_start = first.tracks[0].clips[0].source_range.start.seconds();
        let second_start = second.tracks[0].clips[0].source_range.start.seconds();
        assert!((first_start - 10.0).abs() < 1e-9);
        assert!((second_start - (10.0 + 160.0 / 60.0)).abs() < 1e-5);
    }

    #[test]
    fn split_segment_at_exact_source_end_does_not_round_past_duration() {
        let mut edit = EditList {
            schema_version: 1,
            project: hl_editlist::Project {
                output: hl_editlist::OutputSettings {
                    width: 2560,
                    height: 1440,
                    fps: hl_editlist::RationalRate::FPS_60,
                    codec: hl_editlist::Codec::H264,
                    bitrate: 1_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: hl_editlist::AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![hl_editlist::Source {
                id: "src".into(),
                path: "input.mp4".into(),
                fps: 240.0,
                width: 2560,
                height: 1440,
                duration: RationalTime::new(179_683, 1_000),
                color_space: hl_editlist::ColorSpace::Bt709Limited,
                source_type: hl_editlist::SourceType::ReplayPov,
            }],
            markers: vec![],
            tracks: vec![hl_editlist::Track {
                id: "video".into(),
                kind: hl_editlist::TrackKind::Video,
                clips: vec![Clip {
                    id: "clip".into(),
                    source_id: "src".into(),
                    source_range: hl_editlist::TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(179_683, 1_000),
                    },
                    time_map: TimeMap::constant(1.0),
                    frame_synthesis: hl_editlist::FrameSynthesis::Nearest,
                    effects: vec![],
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                }],
            }],
            audio_tracks: vec![],
            delivery: None,
            smart_render: None,
        };
        edit.tracks[0].clips[0].frame_synthesis = hl_editlist::FrameSynthesis::Windowed {
            blur_amount: 1.0,
            weighting: hl_editlist::Weighting::Equal,
        };
        let (segment, _) = split_segment_edit(&edit, 5_408, 10_781, 60.0, 1).unwrap();
        let clip = &segment.tracks[0].clips[0];
        let end = clip.source_range.start.seconds() + clip.source_range.duration.seconds();
        assert!(
            end <= 179.683 + 1e-12,
            "split end {end} must not exceed the original source range"
        );
        assert_eq!(hl_editlist::validate_editlist(&segment).errors, Vec::new());
    }
}
