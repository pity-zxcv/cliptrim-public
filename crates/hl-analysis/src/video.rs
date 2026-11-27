use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use hl_render::decoder::Decoder;
use hl_render::gpu::Gpu;
use hl_render::input::VideoInput;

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
    let target_context = FrameTargetContext {
        input: &input,
        scaler: &scaler,
        target_indices: &target_indices,
        requested: &requested,
    };

    while decoded.len() < target_indices.len() {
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
    let mut kill_count = 0usize;
    let mut last_kill_time = -10.0f64;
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

        let roi = roi_change(&previous.frame, &current.frame, KILL_FEED_ROI);
        let hud_change = mean_roi_difference(&previous.frame, &current.frame, BOTTOM_HUD_ROI);
        if roi.band_activity > 0.075
            && roi.edge_density > 0.012
            && roi.contrast > 0.035
            && current.time - last_kill_time > 0.25
        {
            let mut confidence = (roi.band_activity / 0.32).clamp(0.0, 1.0) * 0.48
                + (roi.edge_density / 0.12).clamp(0.0, 1.0) * 0.27
                + (roi.contrast / 0.30).clamp(0.0, 1.0) * 0.25;
            if hud_change > 0.025 {
                confidence += 0.04;
            }
            match source_type {
                Some("replayFreeCamera") => confidence *= 0.45,
                Some("replayPov") => confidence *= 0.85,
                _ => {}
            }
            confidence = confidence.clamp(0.0, 0.95);
            kill_count += 1;
            last_kill_time = current.time;
            let evidence_frame_path = evidence_dir
                .map(|dir| write_evidence_frame(dir, "killfeed", current))
                .transpose()?;
            let mut details = serde_json::Map::new();
            details.insert("roiBandActivity".into(), roi.band_activity.into());
            details.insert("roiEdgeDensity".into(), roi.edge_density.into());
            details.insert("roiContrast".into(), roi.contrast.into());
            details.insert("bottomHudChange".into(), hud_change.into());
            details.insert(
                "heuristic".into(),
                "normalized fixed ROI temporal change + edge/contrast".into(),
            );
            events.push(AnalysisEvent {
                time: current.time,
                kind: "killFeedLineCandidate".into(),
                confidence,
                evidence_frame_path,
                details,
            });
        }
    }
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

struct RoiChange {
    band_activity: f64,
    edge_density: f64,
    contrast: f64,
}

fn roi_change(previous: &RgbFrame, current: &RgbFrame, roi: NormalizedRoi) -> RoiChange {
    let (x0, y0, width, height) = roi_pixels(current, roi);
    if width < 4 || height < 4 {
        return RoiChange {
            band_activity: 0.0,
            edge_density: 0.0,
            contrast: 0.0,
        };
    }
    let mut rows = vec![0.0f64; height];
    for (y, row) in rows.iter_mut().enumerate() {
        let mut changed = 0usize;
        for x in 0..width {
            let a = previous.pixel(x0 + x, y0 + y);
            let b = current.pixel(x0 + x, y0 + y);
            let diff = (i32::from(b[0]) - i32::from(a[0])).abs()
                + (i32::from(b[1]) - i32::from(a[1])).abs()
                + (i32::from(b[2]) - i32::from(a[2])).abs();
            if diff > 55 {
                changed += 1;
            }
        }
        *row = changed as f64 / width as f64;
    }
    let mut band_activity = 0.0f64;
    for y in 0..height {
        let before = rows.get(y.wrapping_sub(1)).copied().unwrap_or(rows[y]);
        let after = rows.get(y + 1).copied().unwrap_or(rows[y]);
        band_activity = band_activity.max((before + rows[y] * 2.0 + after) / 4.0);
    }
    let mut edges = 0usize;
    let mut dark = 0usize;
    let mut bright = 0usize;
    let mut colored = 0usize;
    let total = width * height;
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let center = current.luma_at(x0 + x, y0 + y);
            let dx =
                (current.luma_at(x0 + x + 1, y0 + y) - current.luma_at(x0 + x - 1, y0 + y)).abs();
            let dy =
                (current.luma_at(x0 + x, y0 + y + 1) - current.luma_at(x0 + x, y0 + y - 1)).abs();
            if dx + dy > 34.0 {
                edges += 1;
            }
            if center < 70.0 {
                dark += 1;
            }
            if center > 150.0 {
                bright += 1;
            }
            let [r, g, b] = current.pixel(x0 + x, y0 + y);
            if r as i32 > g as i32 + 18
                || r as i32 > b as i32 + 18
                || (r > 170 && g > 170 && b > 170)
            {
                colored += 1;
            }
        }
    }
    let dark_fraction = dark as f64 / total as f64;
    let bright_fraction = bright as f64 / total as f64;
    let colored_fraction = colored as f64 / total as f64;
    let contrast = (dark_fraction * 2.5).min(1.0)
        * (bright_fraction * 10.0).min(1.0)
        * (0.55 + colored_fraction.min(0.45));
    RoiChange {
        band_activity,
        edge_density: edges as f64 / total as f64,
        contrast,
    }
}

fn mean_roi_difference(previous: &RgbFrame, current: &RgbFrame, roi: NormalizedRoi) -> f64 {
    let (x0, y0, width, height) = roi_pixels(current, roi);
    if width == 0 || height == 0 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut count = 0usize;
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            let a = previous.pixel(x0 + x, y0 + y);
            let b = current.pixel(x0 + x, y0 + y);
            sum += ((i32::from(b[0]) - i32::from(a[0])).abs()
                + (i32::from(b[1]) - i32::from(a[1])).abs()
                + (i32::from(b[2]) - i32::from(a[2])).abs()) as f64
                / (255.0 * 3.0);
            count += 1;
        }
    }
    sum / count.max(1) as f64
}

fn roi_pixels(frame: &RgbFrame, roi: NormalizedRoi) -> (usize, usize, usize, usize) {
    let frame_width = frame.width as usize;
    let frame_height = frame.height as usize;
    let x0 = (roi.x * frame_width as f64).floor() as usize;
    let y0 = (roi.y * frame_height as f64).floor() as usize;
    let width =
        ((roi.width * frame_width as f64).floor() as usize).min(frame_width.saturating_sub(x0));
    let height =
        ((roi.height * frame_height as f64).floor() as usize).min(frame_height.saturating_sub(y0));
    (x0, y0, width, height)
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
