use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_media::CancelToken;
use hl_render::decoder::Decoder;
use hl_render::gpu::Gpu;
use hl_render::input::VideoInput;

use crate::check_cancel;
use crate::killfeed::{KillfeedFrame, detect_killfeed};
use crate::model::{
    AnalysisEvent, MotionSample, NormalizedRoi, RoiSummary, SceneChange, VideoAnalysis,
};
use crate::scaler::{AnalysisScaler, RgbFrame};

pub const KILL_FEED_ROI: NormalizedRoi = NormalizedRoi {
    x: 0.78,
    y: 0.035,
    width: 0.215,
    height: 0.14,
};

pub const BOTTOM_HUD_ROI: NormalizedRoi = NormalizedRoi {
    x: 0.25,
    y: 0.87,
    width: 0.50,
    height: 0.12,
};

#[derive(Clone)]
pub struct TimedRgbFrame {
    pub time: f64,
    pub frame_index: usize,
    pub frame: RgbFrame,
}

pub fn extract_video_frames(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
) -> Result<Vec<TimedRgbFrame>> {
    extract_video_frames_with_cancel(path, times_seconds, output_width, CancelToken::none())
}

pub fn extract_video_frames_with_cancel(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
) -> Result<Vec<TimedRgbFrame>> {
    extract_video_frames_with_cancel_and_progress(path, times_seconds, output_width, cancel, None)
}

pub fn extract_video_frames_with_cancel_and_progress(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
) -> Result<Vec<TimedRgbFrame>> {
    check_cancel(cancel)?;
    if times_seconds.is_empty() {
        return Ok(Vec::new());
    }
    let input = VideoInput::open(path)?;
    let mut requested = BTreeMap::new();
    for time in times_seconds {
        if !time.is_finite() || *time < 0.0 {
            bail!("frame extraction times must be non-negative finite seconds");
        }
        let index = ((*time * input.fps) + 1e-7)
            .round()
            .min(input.frame_count.saturating_sub(1) as f64) as usize;
        requested.entry(index).or_insert(*time);
    }
    let target_indices: BTreeSet<usize> = requested.keys().copied().collect();
    let start = *target_indices
        .iter()
        .next()
        .ok_or_else(|| anyhow!("no frame indices requested"))?;
    let max_target = *target_indices
        .iter()
        .next_back()
        .ok_or_else(|| anyhow!("no frame indices requested"))?;
    let gpu = Gpu::create()?;
    let scaler = AnalysisScaler::new(&gpu, input.width, input.height, output_width)?;
    let target_decode = input.presentation_to_decode(start);
    let key_decode = input.keyframe_decode_before(target_decode);
    let decoder = Decoder::new(
        &gpu,
        &input.codec(),
        input.width,
        input.height,
        input.fps.round().max(1.0) as u32,
    )?;
    let mut file =
        File::open(input.path()).with_context(|| format!("open {}", input.path().display()))?;
    let mut read_buffer = Vec::new();
    let mut packet = Vec::new();
    let mut timestamp_to_decode = BTreeMap::new();
    let mut decoded = BTreeMap::new();
    let mut next_decode = key_decode;
    let mut drain_started = false;
    let mut drained = false;
    let mut idle_guard = 0usize;
    let mut last_reported = usize::MAX;
    let target_context = FrameTargetContext {
        input: &input,
        scaler: &scaler,
        target_indices: &target_indices,
        requested: &requested,
    };

    while decoded.len() < target_indices.len() {
        check_cancel(cancel)?;
        let mut made_progress = false;
        if next_decode < input.frame_count {
            let decode = next_decode;
            let (pts, duration) =
                input.read_annexb_packet(&mut file, decode, &mut read_buffer, &mut packet)?;
            let pts_100ns = input.time_to_100ns(pts);
            let duration_100ns = input.time_to_100ns(duration).max(1);
            timestamp_to_decode.insert(pts_100ns, decode);
            let sample = decoder.make_sample(&packet, pts_100ns, duration_100ns)?;
            loop {
                if decoder.process_input(&sample)? {
                    break;
                }
                receive_available(
                    &gpu,
                    &decoder,
                    &target_context,
                    &timestamp_to_decode,
                    &mut decoded,
                )?;
            }
            next_decode += 1;
            made_progress = true;
        } else if !drained {
            if !drain_started {
                decoder.drain();
                drain_started = true;
            }
            let before = decoded.len();
            for _ in 0..4096 {
                match decoder.receive()? {
                    Some(frame) => {
                        insert_if_target(
                            &gpu,
                            &target_context,
                            &timestamp_to_decode,
                            &mut decoded,
                            frame,
                        )?;
                    }
                    None => {
                        drained = true;
                        break;
                    }
                }
            }
            made_progress |= decoded.len() != before;
            if drained {
                break;
            }
        }
        made_progress |= receive_available(
            &gpu,
            &decoder,
            &target_context,
            &timestamp_to_decode,
            &mut decoded,
        )?;
        if let Some(progress) = progress
            && decoded.len() != last_reported
        {
            last_reported = decoded.len();
            progress(decoded.len() as f64 / target_indices.len().max(1) as f64);
        }
        if decoded.contains_key(&max_target) && decoded.len() == target_indices.len() {
            break;
        }
        if made_progress {
            idle_guard = 0;
        } else {
            idle_guard += 1;
            if idle_guard > 2_000 {
                bail!("frame extraction made no progress");
            }
        }
        if !made_progress && next_decode >= input.frame_count && drained {
            break;
        }
    }
    if let Some(progress) = progress {
        progress(decoded.len() as f64 / target_indices.len().max(1) as f64);
    }
    if decoded.len() != target_indices.len() {
        let missing: Vec<usize> = target_indices
            .iter()
            .copied()
            .filter(|index| !decoded.contains_key(index))
            .collect();
        bail!(
            "decoded {} of {} requested frames; missing presentation indices {:?}",
            decoded.len(),
            target_indices.len(),
            missing
        );
    }
    Ok(target_indices
        .into_iter()
        .filter_map(|index| decoded.remove(&index))
        .collect())
}

struct FrameTargetContext<'a> {
    input: &'a VideoInput,
    scaler: &'a AnalysisScaler,
    target_indices: &'a BTreeSet<usize>,
    requested: &'a BTreeMap<usize, f64>,
}

fn receive_available(
    gpu: &Gpu,
    decoder: &Decoder,
    context: &FrameTargetContext<'_>,
    timestamp_to_decode: &BTreeMap<i64, usize>,
    decoded: &mut BTreeMap<usize, TimedRgbFrame>,
) -> Result<bool> {
    let mut made_progress = false;
    for _ in 0..64 {
        match decoder.receive()? {
            Some(frame) => {
                made_progress |=
                    insert_if_target(gpu, context, timestamp_to_decode, decoded, frame)?;
            }
            None => return Ok(made_progress),
        }
    }
    Ok(made_progress)
}

fn insert_if_target(
    gpu: &Gpu,
    context: &FrameTargetContext<'_>,
    timestamp_to_decode: &BTreeMap<i64, usize>,
    decoded: &mut BTreeMap<usize, TimedRgbFrame>,
    frame: hl_render::decoder::DecodedFrame,
) -> Result<bool> {
    let timestamp = unsafe { frame.sample.GetSampleTime() }
        .map_err(|e| anyhow!("decoded frame has no sample time: {e}"))?;
    let Some(decode) = decode_for_timestamp(timestamp_to_decode, timestamp) else {
        return Ok(false);
    };
    let presentation = context.input.decode_to_presentation(decode);
    if presentation == usize::MAX
        || !context.target_indices.contains(&presentation)
        || decoded.contains_key(&presentation)
    {
        return Ok(false);
    }
    let scaled = context.scaler.scale(gpu, &frame)?;
    decoded.insert(
        presentation,
        TimedRgbFrame {
            time: context
                .requested
                .get(&presentation)
                .copied()
                .unwrap_or_else(|| presentation as f64 / context.input.fps),
            frame_index: presentation,
            frame: scaled,
        },
    );
    Ok(true)
}

fn decode_for_timestamp(map: &BTreeMap<i64, usize>, timestamp: i64) -> Option<usize> {
    if let Some(decode) = map.get(&timestamp) {
        return Some(*decode);
    }
    const TIMESTAMP_JITTER_100NS: i64 = 2_000;
    map.range(
        timestamp.saturating_sub(TIMESTAMP_JITTER_100NS)
            ..=timestamp.saturating_add(TIMESTAMP_JITTER_100NS),
    )
    .min_by_key(|(input_timestamp, _)| (*input_timestamp).abs_diff(timestamp))
    .map(|(_, decode)| *decode)
}

fn write_evidence_frame(dir: &Path, prefix: &str, sample: &TimedRgbFrame) -> Result<String> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("create evidence dir {}", dir.display()))?;
    let filename = format!("{prefix}-{:.3}-f{}.png", sample.time, sample.frame_index)
        .replace([':', '\\', '/'], "-");
    let path = dir.join(filename);
    write_rgb_png(&sample.frame, &path)?;
    Ok(path.to_string_lossy().to_string())
}

pub fn analyze_video_samples(
    samples: &[TimedRgbFrame],
    sample_fps: f64,
    source_type: Option<&str>,
    evidence_dir: Option<&Path>,
) -> Result<(VideoAnalysis, Vec<AnalysisEvent>)> {
    let mut motion = Vec::new();
    let mut scene_changes = Vec::new();
    let mut events = Vec::new();
    for pair in samples.windows(2) {
        let previous = &pair[0];
        let current = &pair[1];
        let comparison = compare_frames(&previous.frame, &current.frame);
        motion.push(MotionSample {
            time: current.time,
            value: comparison.motion,
        });
        if comparison.histogram_change > 0.35 {
            let confidence = (comparison.histogram_change * 1.6).min(1.0);
            scene_changes.push(SceneChange {
                time: current.time,
                score: comparison.histogram_change,
                confidence,
            });
            let evidence_frame_path = evidence_dir
                .map(|dir| write_evidence_frame(dir, "scene", current))
                .transpose()?;
            let mut details = serde_json::Map::new();
            details.insert("histogramChange".into(), comparison.histogram_change.into());
            details.insert("motion".into(), comparison.motion.into());
            events.push(AnalysisEvent {
                time: current.time,
                kind: "sceneChange".into(),
                confidence,
                evidence_frame_path,
                details,
            });
        }
    }
    let killfeed_frames = samples
        .iter()
        .map(|sample| KillfeedFrame {
            time: sample.time,
            frame: &sample.frame,
        })
        .collect::<Vec<_>>();
    let mut killfeed_events = detect_killfeed(&killfeed_frames);
    let kill_count = killfeed_events
        .iter()
        .filter(|event| event.kind == "killFeedLineCandidate")
        .count();
    for event in &mut killfeed_events {
        match source_type {
            Some("replayFreeCamera") if event.kind == "killFeedLineCandidate" => {
                event.confidence *= 0.75;
            }
            Some("replayPov") if event.kind == "killFeedLineCandidate" => {
                event.confidence *= 0.92;
            }
            _ => {}
        }
        event.confidence = event.confidence.clamp(0.0, 0.96);
        if let Some(dir) = evidence_dir
            && let Some(sample) = samples.iter().min_by(|a, b| {
                (a.time - event.time)
                    .abs()
                    .partial_cmp(&(b.time - event.time).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        {
            let prefix = if event.kind == "ownKillCandidate" {
                "ownkill"
            } else {
                "killfeed"
            };
            event.evidence_frame_path = Some(write_evidence_frame(dir, prefix, sample)?);
        }
    }
    events.extend(killfeed_events);
    let (width, height) = samples
        .first()
        .map(|sample| (sample.frame.width, sample.frame.height))
        .unwrap_or((0, 0));
    Ok((
        VideoAnalysis {
            sample_fps,
            sample_width: width,
            sample_height: height,
            analyzed_frame_count: samples.len(),
            motion,
            scene_changes,
            roi_summary: RoiSummary {
                kill_feed: KILL_FEED_ROI,
                bottom_hud: BOTTOM_HUD_ROI,
                kill_feed_candidate_count: kill_count,
            },
        },
        events,
    ))
}

struct FrameComparison {
    motion: f64,
    histogram_change: f64,
}

fn compare_frames(previous: &RgbFrame, current: &RgbFrame) -> FrameComparison {
    let width = previous.width.min(current.width) as usize;
    let height = previous.height.min(current.height) as usize;
    let mut previous_hist = [0u32; 32];
    let mut current_hist = [0u32; 32];
    let mut diff_sum = 0.0f64;
    let mut count = 0usize;
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            let a = previous.luma_at(x, y);
            let b = current.luma_at(x, y);
            previous_hist[(a as usize).min(255) / 8] += 1;
            current_hist[(b as usize).min(255) / 8] += 1;
            diff_sum += (b - a).abs() as f64 / 255.0;
            count += 1;
        }
    }
    let total = count.max(1) as f64;
    let mut intersection = 0.0;
    for bin in 0..32 {
        intersection += (previous_hist[bin].min(current_hist[bin]) as f64) / total;
    }
    FrameComparison {
        motion: diff_sum / total,
        histogram_change: (1.0 - intersection).clamp(0.0, 1.0),
    }
}

pub fn write_rgb_png(frame: &RgbFrame, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path).with_context(|| format!("create PNG {}", path.display()))?;
    let mut encoder = png::Encoder::new(file, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&frame.rgb)?;
    Ok(())
}

pub fn write_contact_sheet(frames: &[TimedRgbFrame], path: &Path, columns: usize) -> Result<()> {
    if frames.is_empty() {
        bail!("contact sheet needs at least one frame");
    }
    let columns = columns.max(1);
    let tile_width = frames.iter().map(|f| f.frame.width).max().unwrap_or(1) as usize;
    let tile_height = frames.iter().map(|f| f.frame.height).max().unwrap_or(1) as usize;
    let rows = frames.len().div_ceil(columns);
    let width = tile_width * columns;
    let height = tile_height * rows;
    if width > u32::MAX as usize || height > u32::MAX as usize {
        bail!("contact sheet dimensions overflow");
    }
    let mut rgb = vec![12u8; width * height * 3];
    for (index, timed) in frames.iter().enumerate() {
        let col = index % columns;
        let row = index / columns;
        let ox = col * tile_width;
        let oy = row * tile_height;
        for y in 0..timed.frame.height as usize {
            for x in 0..timed.frame.width as usize {
                let src = (y * timed.frame.width as usize + x) * 3;
                let dst = ((oy + y) * width + ox + x) * 3;
                rgb[dst..dst + 3].copy_from_slice(&timed.frame.rgb[src..src + 3]);
            }
        }
    }
    let sheet = RgbFrame {
        width: width as u32,
        height: height as u32,
        rgb,
    };
    write_rgb_png(&sheet, path)
}
