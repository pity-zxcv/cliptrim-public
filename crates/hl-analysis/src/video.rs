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
use crate::killfeed_legacy::{
    KillfeedFrame as LegacyKillfeedFrame, detect_killfeed as detect_killfeed_legacy,
};
use crate::model::{
    AnalysisEvent, KillfeedAnalysisMode, MotionSample, NormalizedRoi, RoiSummary, SceneChange,
    VideoAnalysis,
};
use crate::scaler::{AnalysisScaler, RgbFrame};

/// キルフィード検出に使うソース領域。GPU 上でこの矩形だけを 1/2 スケールへ切り出す。
/// レーン座標は引き続き全画面正規化座標で持ち、検出時にこの矩形へ写す。
pub const KILL_FEED_ROI: NormalizedRoi = NormalizedRoi {
    x: 0.66,
    y: 0.06,
    width: 0.34,
    height: 0.22,
};

pub const BOTTOM_HUD_ROI: NormalizedRoi = NormalizedRoi {
    x: 0.25,
    y: 0.87,
    width: 0.50,
    height: 0.12,
};

const FULL_FRAME_ROI: NormalizedRoi = NormalizedRoi {
    x: 0.0,
    y: 0.0,
    width: 1.0,
    height: 1.0,
};

const RESEEK_GAP_SECONDS: f64 = 4.0;
const NOT_ACCEPTING_LIMIT: usize = 512;

#[derive(Clone)]
pub struct TimedRgbFrame {
    pub time: f64,
    pub frame_index: usize,
    /// 全体の縮小フレーム。シーン変化・動き・MCP の確認画像に使う。
    pub frame: RgbFrame,
    /// 解析経路だけが持つ GPU 直接クロップ。汎用フレーム抽出では None。
    pub killfeed_roi: Option<RgbFrame>,
}

impl TimedRgbFrame {
    pub fn killfeed_frame(&self) -> (&RgbFrame, NormalizedRoi) {
        if let Some(roi) = &self.killfeed_roi {
            (roi, KILL_FEED_ROI)
        } else {
            (&self.frame, FULL_FRAME_ROI)
        }
    }

    pub fn evidence_image(&self, killfeed: bool) -> &RgbFrame {
        if killfeed {
            self.killfeed_frame().0
        } else {
            &self.frame
        }
    }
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
    let input = VideoInput::open(path)?;
    extract_frames_impl(&input, times_seconds, output_width, cancel, progress, false)
}

pub fn extract_analysis_frames(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
) -> Result<Vec<TimedRgbFrame>> {
    extract_analysis_frames_with_cancel(path, times_seconds, output_width, CancelToken::none())
}

pub fn extract_analysis_frames_with_cancel(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
) -> Result<Vec<TimedRgbFrame>> {
    extract_analysis_frames_with_cancel_and_progress(
        path,
        times_seconds,
        output_width,
        cancel,
        None,
    )
}

pub fn extract_analysis_frames_with_cancel_and_progress(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
) -> Result<Vec<TimedRgbFrame>> {
    extract_analysis_frames_with_cancel_progress_and_roi(
        path,
        times_seconds,
        output_width,
        cancel,
        progress,
        true,
    )
}

pub(crate) fn extract_analysis_frames_with_cancel_progress_and_roi(
    path: &Path,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
    include_killfeed_roi: bool,
) -> Result<Vec<TimedRgbFrame>> {
    let input = VideoInput::open(path)?;
    extract_analysis_frames_with_cancel_progress_roi_and_input(
        &input,
        times_seconds,
        output_width,
        cancel,
        progress,
        include_killfeed_roi,
    )
}

pub(crate) fn extract_analysis_frames_with_cancel_progress_roi_and_input(
    input: &VideoInput,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
    include_killfeed_roi: bool,
) -> Result<Vec<TimedRgbFrame>> {
    extract_frames_impl(
        input,
        times_seconds,
        output_width,
        cancel,
        progress,
        include_killfeed_roi,
    )
}

fn extract_frames_impl(
    input: &VideoInput,
    times_seconds: &[f64],
    output_width: u32,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
    include_killfeed_roi: bool,
) -> Result<Vec<TimedRgbFrame>> {
    check_cancel(cancel)?;
    if times_seconds.is_empty() {
        return Ok(Vec::new());
    }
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
    if target_indices.is_empty() {
        bail!("no frame indices requested");
    }
    let gpu = Gpu::create()?;
    let scaler = if include_killfeed_roi {
        AnalysisScaler::new_with_killfeed_roi(
            &gpu,
            input.width,
            input.height,
            output_width,
            KILL_FEED_ROI,
        )?
    } else {
        AnalysisScaler::new(&gpu, input.width, input.height, output_width)?
    };
    let mut file =
        File::open(input.path()).with_context(|| format!("open {}", input.path().display()))?;
    let mut decoded = BTreeMap::new();
    let target_context = FrameTargetContext {
        gpu: &gpu,
        input,
        scaler: &scaler,
        target_indices: &target_indices,
        requested: &requested,
    };
    let segments = plan_extraction_segments(input, &target_indices);
    let mut last_reported = usize::MAX;
    for segment in segments {
        check_cancel(cancel)?;
        target_context.decode_segment(
            &mut file,
            segment,
            cancel,
            &mut decoded,
            progress,
            &mut last_reported,
        )?;
        if decoded.len() == target_indices.len() {
            break;
        }
    }
    report_progress(
        progress,
        &mut last_reported,
        decoded.len(),
        target_indices.len(),
    );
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExtractionSegment {
    start_decode: usize,
    end_decode: usize,
    target_count: usize,
}

fn group_target_indices(targets: &BTreeSet<usize>, max_gap: usize) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for target in targets.iter().copied() {
        let extend = groups
            .last()
            .and_then(|group| group.last())
            .is_some_and(|last| target.saturating_sub(*last) <= max_gap);
        if extend {
            if let Some(group) = groups.last_mut() {
                group.push(target);
            }
        } else {
            groups.push(vec![target]);
        }
    }
    groups
}

fn plan_extraction_segments(
    input: &VideoInput,
    target_indices: &BTreeSet<usize>,
) -> Vec<ExtractionSegment> {
    let max_gap = (input.fps * RESEEK_GAP_SECONDS).ceil().max(1.0) as usize;
    let mut segments: Vec<ExtractionSegment> = Vec::new();
    for group in group_target_indices(target_indices, max_gap) {
        let mut min_decode = usize::MAX;
        let mut max_decode = 0usize;
        let group_len = group.len();
        for presentation in group {
            let decode = input.presentation_to_decode(presentation);
            min_decode = min_decode.min(decode);
            max_decode = max_decode.max(decode);
        }
        if min_decode == usize::MAX {
            continue;
        }
        let start = input.keyframe_decode_before(min_decode);
        if let Some(last) = segments.last_mut()
            && start <= last.end_decode.saturating_add(1)
        {
            last.end_decode = last.end_decode.max(max_decode);
            last.target_count += group_len;
            continue;
        }
        segments.push(ExtractionSegment {
            start_decode: start,
            end_decode: max_decode,
            target_count: group_len,
        });
    }
    segments
}

struct FrameTargetContext<'a> {
    gpu: &'a Gpu,
    input: &'a VideoInput,
    scaler: &'a AnalysisScaler,
    target_indices: &'a BTreeSet<usize>,
    requested: &'a BTreeMap<usize, f64>,
}

impl FrameTargetContext<'_> {
    fn decode_segment(
        &self,
        file: &mut File,
        segment: ExtractionSegment,
        cancel: &CancelToken,
        decoded: &mut BTreeMap<usize, TimedRgbFrame>,
        progress: Option<&dyn Fn(f64)>,
        last_reported: &mut usize,
    ) -> Result<()> {
        let decoder = Decoder::new(
            self.gpu,
            &self.input.codec(),
            self.input.width,
            self.input.height,
            self.input.fps.round().max(1.0) as u32,
        )?;
        let mut read_buffer = Vec::new();
        let mut packet = Vec::new();
        let mut timestamp_to_decode = BTreeMap::new();
        let mut pending_presentations = BTreeSet::new();
        let decoded_before_segment = decoded.len();
        let mut next_decode = segment.start_decode;
        let mut drain_started = false;
        let mut drained = false;
        let mut idle_guard = 0usize;
        loop {
            check_cancel(cancel)?;
            let mut made_progress = false;
            if next_decode <= segment.end_decode {
                let decode = next_decode;
                let (pts, duration) =
                    self.input
                        .read_annexb_packet(file, decode, &mut read_buffer, &mut packet)?;
                let pts_100ns = self.input.time_to_100ns(pts);
                let duration_100ns = self.input.time_to_100ns(duration).max(1);
                let presentation = self.input.decode_to_presentation(decode);
                let sample = decoder.make_sample(&packet, pts_100ns, duration_100ns)?;
                self.process_input_with_backpressure(
                    &decoder,
                    &sample,
                    &timestamp_to_decode,
                    &mut pending_presentations,
                    decoded,
                    cancel,
                )?;
                timestamp_to_decode.insert(pts_100ns, decode);
                if presentation != usize::MAX {
                    pending_presentations.insert(presentation);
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
                    check_cancel(cancel)?;
                    match decoder.receive()? {
                        Some(frame) => {
                            insert_if_target(
                                self,
                                &timestamp_to_decode,
                                &mut pending_presentations,
                                decoded,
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
            } else {
                break;
            }
            made_progress |= receive_available(
                self,
                &decoder,
                &timestamp_to_decode,
                &mut pending_presentations,
                decoded,
            )?;
            report_progress(
                progress,
                last_reported,
                decoded.len(),
                self.target_indices.len(),
            );
            if decoded.len() - decoded_before_segment >= segment.target_count {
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
            if next_decode > segment.end_decode && drained {
                break;
            }
        }
        Ok(())
    }

    fn process_input_with_backpressure(
        &self,
        decoder: &Decoder,
        sample: &windows::Win32::Media::MediaFoundation::IMFSample,
        timestamp_to_decode: &BTreeMap<i64, usize>,
        pending_presentations: &mut BTreeSet<usize>,
        decoded: &mut BTreeMap<usize, TimedRgbFrame>,
        cancel: &CancelToken,
    ) -> Result<()> {
        for _ in 0..NOT_ACCEPTING_LIMIT {
            check_cancel(cancel)?;
            if decoder.process_input(sample)? {
                return Ok(());
            }
            receive_available(
                self,
                decoder,
                timestamp_to_decode,
                pending_presentations,
                decoded,
            )?;
        }
        bail!("decoder did not accept input after {NOT_ACCEPTING_LIMIT} attempts");
    }
}

fn report_progress(
    progress: Option<&dyn Fn(f64)>,
    last_reported: &mut usize,
    decoded: usize,
    total: usize,
) {
    if let Some(progress) = progress
        && decoded != *last_reported
    {
        *last_reported = decoded;
        progress(decoded as f64 / total.max(1) as f64);
    }
}

fn receive_available(
    context: &FrameTargetContext<'_>,
    decoder: &Decoder,
    timestamp_to_decode: &BTreeMap<i64, usize>,
    pending_presentations: &mut BTreeSet<usize>,
    decoded: &mut BTreeMap<usize, TimedRgbFrame>,
) -> Result<bool> {
    let mut made_progress = false;
    for _ in 0..64 {
        match decoder.receive()? {
            Some(frame) => {
                made_progress |= insert_if_target(
                    context,
                    timestamp_to_decode,
                    pending_presentations,
                    decoded,
                    frame,
                )?;
            }
            None => return Ok(made_progress),
        }
    }
    Ok(made_progress)
}

fn insert_if_target(
    context: &FrameTargetContext<'_>,
    timestamp_to_decode: &BTreeMap<i64, usize>,
    pending_presentations: &mut BTreeSet<usize>,
    decoded: &mut BTreeMap<usize, TimedRgbFrame>,
    frame: hl_render::decoder::DecodedFrame,
) -> Result<bool> {
    let timestamp = unsafe { frame.sample.GetSampleTime() }
        .map_err(|e| anyhow!("decoded frame has no sample time: {e}"))?;
    let matched = decode_for_timestamp(timestamp_to_decode, timestamp).and_then(|decode| {
        let presentation = context.input.decode_to_presentation(decode);
        (presentation != usize::MAX && pending_presentations.contains(&presentation))
            .then_some(presentation)
    });
    let presentation = match matched {
        Some(presentation) => {
            pending_presentations.retain(|&pending| pending > presentation);
            presentation
        }
        None => {
            // AMD のハードウェアデコーダーが出力サンプルの時刻を壊すことが
            // ある。出力順は提示順のままなので、未回収の先頭フレームへ割り当てる。
            let Some(presentation) = pending_presentations.pop_first() else {
                return Ok(false);
            };
            presentation
        }
    };
    if !context.target_indices.contains(&presentation) || decoded.contains_key(&presentation) {
        return Ok(false);
    }
    let scaled = context.scaler.scale_frames(context.gpu, &frame)?;
    decoded.insert(
        presentation,
        TimedRgbFrame {
            time: context
                .requested
                .get(&presentation)
                .copied()
                .unwrap_or_else(|| presentation as f64 / context.input.fps),
            frame_index: presentation,
            frame: scaled.frame,
            killfeed_roi: scaled.killfeed_roi,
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

fn write_evidence_frame(
    dir: &Path,
    prefix: &str,
    sample: &TimedRgbFrame,
    killfeed: bool,
) -> Result<String> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("create evidence dir {}", dir.display()))?;
    let filename = format!("{prefix}-{:.3}-f{}.png", sample.time, sample.frame_index)
        .replace([':', '\\', '/'], "-");
    let path = dir.join(filename);
    write_rgb_png(sample.evidence_image(killfeed), &path)?;
    Ok(path.to_string_lossy().to_string())
}

pub(crate) fn write_evidence_contact_strip(
    dir: &Path,
    prefix: &str,
    samples: &[TimedRgbFrame],
    event_time: f64,
    killfeed: bool,
) -> Result<String> {
    if samples.is_empty() {
        bail!("contact strip needs samples");
    }
    let mut nearest = samples
        .iter()
        .enumerate()
        .map(|(index, sample)| (index, (sample.time - event_time).abs()))
        .collect::<Vec<_>>();
    nearest.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut chosen = nearest
        .into_iter()
        .filter(|(_, distance)| *distance <= 0.75)
        .take(5)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if chosen.is_empty() {
        chosen.push(
            samples
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    (a.time - event_time)
                        .abs()
                        .total_cmp(&(b.time - event_time).abs())
                })
                .map(|(index, _)| index)
                .unwrap_or(0),
        );
    }
    chosen.sort_unstable();
    let frames = chosen
        .iter()
        .map(|index| samples[*index].evidence_image(killfeed))
        .collect::<Vec<_>>();
    let width = frames
        .iter()
        .map(|frame| frame.width as usize)
        .sum::<usize>();
    let height = frames
        .iter()
        .map(|frame| frame.height as usize)
        .max()
        .unwrap_or(1);
    if width == 0 || height == 0 || width.checked_mul(height).is_none() {
        bail!("contact strip dimensions overflow");
    }
    let mut rgb = vec![0_u8; width * height * 3];
    let mut x_offset = 0usize;
    for frame in frames {
        for y in 0..frame.height as usize {
            let dst = (y * width + x_offset) * 3;
            let src = y * frame.width as usize * 3;
            rgb[dst..dst + frame.width as usize * 3]
                .copy_from_slice(&frame.rgb[src..src + frame.width as usize * 3]);
        }
        x_offset += frame.width as usize;
    }
    std::fs::create_dir_all(dir)
        .with_context(|| format!("create evidence dir {}", dir.display()))?;
    let filename = format!("{prefix}-strip-{event_time:.3}.png").replace([':', '\\', '/'], "-");
    let path = dir.join(filename);
    write_rgb_png(
        &RgbFrame {
            width: width as u32,
            height: height as u32,
            rgb,
        },
        &path,
    )?;
    Ok(path.to_string_lossy().to_string())
}

pub fn analyze_video_samples(
    samples: &[TimedRgbFrame],
    sample_fps: f64,
    source_type: Option<&str>,
    evidence_dir: Option<&Path>,
    killfeed_mode: KillfeedAnalysisMode,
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
            // 証拠画像の保存失敗で解析全体を止めない（監査 hl#9。
            // 時刻・候補・拍は画像がなくても使える）。
            let evidence_frame_path = evidence_dir
                .and_then(|dir| write_evidence_frame(dir, "scene", current, false).ok());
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
        .map(|sample| {
            if killfeed_mode.uses_roi() {
                let (frame, source_rect) = sample.killfeed_frame();
                (sample.time, frame, source_rect)
            } else {
                (sample.time, &sample.frame, FULL_FRAME_ROI)
            }
        })
        .collect::<Vec<_>>();
    let mut killfeed_events = if killfeed_mode.uses_v6_tracker() {
        let frames = killfeed_frames
            .iter()
            .map(|(time, frame, source_rect)| KillfeedFrame {
                time: *time,
                frame,
                source_rect: *source_rect,
            })
            .collect::<Vec<_>>();
        detect_killfeed(&frames)
    } else {
        let frames = killfeed_frames
            .iter()
            .map(|(time, frame, source_rect)| LegacyKillfeedFrame {
                time: *time,
                frame,
                source_rect: *source_rect,
            })
            .collect::<Vec<_>>();
        detect_killfeed_legacy(&frames)
    };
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
            event.evidence_frame_path = write_evidence_frame(dir, prefix, sample, true).ok();
            if let Ok(strip) = write_evidence_contact_strip(dir, prefix, samples, event.time, true)
            {
                event
                    .details
                    .insert("contactStripPath".into(), strip.into());
            }
        }
    }
    events.extend(killfeed_events);
    let (width, height) = samples
        .first()
        .map(|sample| (sample.frame.width, sample.frame.height))
        .unwrap_or((0, 0));
    let (kill_feed_frame_width, kill_feed_frame_height, kill_feed_source_roi) = samples
        .first()
        .map(|sample| {
            let (frame, source_rect) = if killfeed_mode.uses_roi() {
                sample.killfeed_frame()
            } else {
                (&sample.frame, FULL_FRAME_ROI)
            };
            (
                Some(frame.width),
                Some(frame.height),
                (killfeed_mode.uses_roi() && sample.killfeed_roi.is_some()).then_some(source_rect),
            )
        })
        .unwrap_or((None, None, None));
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
                kill_feed_source_roi,
                kill_feed_frame_width,
                kill_feed_frame_height,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_targets_are_grouped_only_within_reseek_gap() {
        let targets = [10, 20, 980, 990, 2_000]
            .into_iter()
            .collect::<BTreeSet<_>>();
        let groups = group_target_indices(&targets, 40);
        assert_eq!(groups, vec![vec![10, 20], vec![980, 990], vec![2_000]]);
    }

    #[test]
    fn adjacent_targets_stay_in_one_group() {
        let targets = [10, 20, 59].into_iter().collect::<BTreeSet<_>>();
        let groups = group_target_indices(&targets, 40);
        assert_eq!(groups, vec![vec![10, 20, 59]]);
    }

    #[test]
    fn evidence_contact_strip_joins_nearby_killfeed_crops() {
        let dir = std::env::temp_dir().join(format!("hl-strip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let samples = [9.5, 9.75, 10.0, 10.25, 10.5]
            .into_iter()
            .enumerate()
            .map(|(index, time)| TimedRgbFrame {
                time,
                frame_index: index,
                frame: RgbFrame {
                    width: 8,
                    height: 4,
                    rgb: vec![index as u8; 8 * 4 * 3],
                },
                killfeed_roi: Some(RgbFrame {
                    width: 3,
                    height: 2,
                    rgb: vec![255 - index as u8; 3 * 2 * 3],
                }),
            })
            .collect::<Vec<_>>();
        let path_text =
            write_evidence_contact_strip(&dir, "ownkill", &samples, 10.0, true).unwrap();
        let bytes = std::fs::read(&path_text).unwrap();
        assert_eq!(&bytes[1..4], b"PNG");
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((width, height), (15, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
