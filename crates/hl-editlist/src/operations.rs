//! GPUI や MCP に依存しない EditList 編集操作。
//!
//! ここにある操作は undo や選択状態を持たず、呼び出し側が transaction / undo
//! の単位を決める。時間分解能は GUI と同じマイクロ秒にそろえる。

use thiserror::Error;

use crate::{
    AnalysisRef, Clip, Ease, EditList, FrameSynthesis, Marker, MarkerKind, RationalTime,
    SpeedCurveStyle, TimeMap, TimeRange, TrackKind,
};

pub const TIME_RATE: i64 = 1_000_000;
pub const MIN_SPEED: f64 = 0.05;
pub const MAX_SPEED: f64 = 10.0;
const BEAT_DUPLICATE_SECONDS: f64 = 0.025;
const EVENT_CONTAINMENT_TOLERANCE_SECONDS: f64 = 1.0 / TIME_RATE as f64;

pub fn rational_time(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * TIME_RATE as f64).round() as i64, TIME_RATE)
}

#[derive(Clone, Debug, Error, PartialEq)]
pub enum EditOperationError {
    #[error("EditList has no video track")]
    MissingVideoTrack,
    #[error("unknown source id '{source_id}'")]
    UnknownSource { source_id: String },
    #[error(
        "event time {event_time:.3}s is outside source '{source_id}' (duration {duration:.3}s)"
    )]
    EventOutsideSource {
        source_id: String,
        event_time: f64,
        duration: f64,
    },
    #[error("cannot create a clip at the source boundary")]
    ClipTooShort,
    #[error("event time {source_time:.3}s is not inside clip '{clip_id}'")]
    EventOutsideClip { clip_id: String, source_time: f64 },
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("cannot align event to output time: {0}")]
    Alignment(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct EventClipPlacement {
    pub clip_index: usize,
    pub clip_id: String,
    pub created_clip: bool,
    pub source_id: String,
    pub source_time: f64,
    pub source_start: f64,
    pub source_end: f64,
    pub event_output_time: f64,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct BeatImportResult {
    pub added: usize,
    pub duplicates: usize,
    pub marker_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct EventAlignmentResult {
    pub before_deviation_ms: f64,
    pub after_deviation_ms: f64,
    pub speed_scale: f64,
    pub event_output_time: f64,
    pub target_output_time: f64,
    pub output_duration: f64,
}

fn video_track_mut(edit: &mut EditList) -> Result<&mut crate::Track, EditOperationError> {
    edit.tracks
        .iter_mut()
        .find(|track| track.kind == TrackKind::Video)
        .ok_or(EditOperationError::MissingVideoTrack)
}

pub fn output_clip_durations(edit: &EditList) -> Vec<f64> {
    edit.tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)
        .map(|track| {
            track
                .clips
                .iter()
                .map(|clip| {
                    clip.time_map
                        .output_duration_for_source_duration(clip.source_range.duration.seconds())
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn clip_output_duration(clip: &Clip) -> f64 {
    clip.time_map
        .output_duration_for_source_duration(clip.source_range.duration.seconds())
}

pub fn transition_after_clip<'a>(
    edit: &'a EditList,
    clip_id: &str,
) -> Option<&'a crate::TransitionEdge> {
    edit.transitions
        .iter()
        .find(|transition| transition.after_clip_id == clip_id)
}

pub fn timeline_duration(edit: &EditList) -> f64 {
    let Some(track) = edit
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)
    else {
        return 0.0;
    };
    let mut total = 0.0;
    for clip in &track.clips {
        total += clip_output_duration(clip);
        if let Some(transition) = transition_after_clip(edit, &clip.id) {
            total -= transition.duration.seconds();
        }
    }
    total.max(0.0)
}

pub fn clip_start_times(edit: &EditList) -> Vec<f64> {
    let durations = output_clip_durations(edit);
    let Some(track) = edit
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)
    else {
        return Vec::new();
    };
    let mut starts = Vec::with_capacity(durations.len());
    let mut cursor = 0.0;
    for (clip, duration) in track.clips.iter().zip(durations) {
        starts.push(cursor);
        cursor += duration;
        if let Some(transition) = transition_after_clip(edit, &clip.id) {
            cursor -= transition.duration.seconds();
        }
    }
    starts
}

/// Frame-exact output layout used by the final renderer and playback preview.
/// Adjacent clips overlap by the transition after the earlier clip; without a
/// transition the layout is the legacy concatenation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimelineFrameLayout {
    pub clip_starts: Vec<usize>,
    pub clip_frames: Vec<usize>,
    /// Overlap after clip `i`; empty when there is no following clip.
    pub overlap_frames: Vec<usize>,
    pub total_frames: usize,
}

pub fn timeline_frame_layout(edit: &EditList) -> TimelineFrameLayout {
    let output_fps = edit.project.output.fps.fps();
    let Some(track) = edit
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)
    else {
        return TimelineFrameLayout::default();
    };
    let clip_frames = track
        .clips
        .iter()
        .map(|clip| (clip_output_duration(clip) * output_fps).round().max(1.0) as usize)
        .collect::<Vec<_>>();
    let mut overlap_frames = Vec::with_capacity(clip_frames.len().saturating_sub(1));
    for index in 0..clip_frames.len().saturating_sub(1) {
        let overlap = transition_after_clip(edit, &track.clips[index].id)
            .map(|transition| {
                (transition.duration.seconds() * output_fps)
                    .round()
                    .max(1.0) as usize
            })
            .unwrap_or(0)
            .min(clip_frames[index].min(clip_frames[index + 1]));
        overlap_frames.push(overlap);
    }
    let mut clip_starts = Vec::with_capacity(clip_frames.len());
    let mut cursor = 0usize;
    for (index, frames) in clip_frames.iter().copied().enumerate() {
        clip_starts.push(cursor);
        cursor = cursor + frames - overlap_frames.get(index).copied().unwrap_or(0);
    }
    let total_frames = clip_starts
        .last()
        .zip(clip_frames.last())
        .map(|(start, frames)| start + frames)
        .unwrap_or(0);
    TimelineFrameLayout {
        clip_starts,
        clip_frames,
        overlap_frames,
        total_frames,
    }
}

/// ソース時刻がこのクリップ内で出力タイムラインのどこへ出るかを返す。
/// timeMap は output -> source 消費量なので、ここでは逆写像を使う。
pub fn source_time_to_output(edit: &EditList, clip_index: usize, source_time: f64) -> Option<f64> {
    let track = edit
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)?;
    let clip = track.clips.get(clip_index)?;
    let rel = source_time - clip.source_range.start.seconds();
    if rel < -EVENT_CONTAINMENT_TOLERANCE_SECONDS
        || rel > clip.source_range.duration.seconds() + EVENT_CONTAINMENT_TOLERANCE_SECONDS
    {
        return None;
    }
    let local_output = clip.time_map.invert(rel.max(0.0));
    let clip_start = clip_start_times(edit).get(clip_index).copied()?;
    Some(clip_start + local_output)
}

fn next_number<'a>(ids: impl Iterator<Item = &'a str>, prefix: &str) -> u32 {
    ids.filter_map(|id| id.strip_prefix(prefix)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

/// キル候補などのソース時刻を中心に、前後の余白付きクリップを末尾へ作る。
/// 既にそのイベントを含むクリップがあるときは `reuse_existing` の既定どおりそれを返す。
/// 端では素材範囲へクランプする（前 3 秒・後 2 秒は呼び出し側の既定）。
pub fn create_clip_for_event(
    edit: &mut EditList,
    source_id: &str,
    event_time: f64,
    pre_seconds: f64,
    post_seconds: f64,
    analysis_path: Option<&str>,
    reuse_existing: bool,
) -> Result<EventClipPlacement, EditOperationError> {
    if !event_time.is_finite()
        || !pre_seconds.is_finite()
        || !post_seconds.is_finite()
        || pre_seconds < 0.0
        || post_seconds < 0.0
    {
        return Err(EditOperationError::InvalidInput(
            "event time and pre/post seconds must be finite non-negative numbers".into(),
        ));
    }
    let Some(source) = edit.sources.iter().find(|source| source.id == source_id) else {
        return Err(EditOperationError::UnknownSource {
            source_id: source_id.into(),
        });
    };
    let source_duration = source.duration.seconds();
    if source_duration <= 0.0 || !(0.0..=source_duration).contains(&event_time) {
        return Err(EditOperationError::EventOutsideSource {
            source_id: source_id.into(),
            event_time,
            duration: source_duration,
        });
    }

    if reuse_existing {
        let existing = edit
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Video)
            .and_then(|track| {
                track.clips.iter().enumerate().find_map(|(index, clip)| {
                    if clip.source_id != source_id {
                        return None;
                    }
                    let rel = event_time - clip.source_range.start.seconds();
                    (rel >= -EVENT_CONTAINMENT_TOLERANCE_SECONDS
                        && rel
                            <= clip.source_range.duration.seconds()
                                + EVENT_CONTAINMENT_TOLERANCE_SECONDS)
                        .then_some((index, clip.id.clone()))
                })
            });
        if let Some((clip_index, clip_id)) = existing {
            let event_output_time = source_time_to_output(edit, clip_index, event_time)
                .ok_or_else(|| EditOperationError::EventOutsideClip {
                    clip_id: clip_id.clone(),
                    source_time: event_time,
                })?;
            let clip = &edit
                .tracks
                .iter()
                .find(|track| track.kind == TrackKind::Video)
                .ok_or(EditOperationError::MissingVideoTrack)?
                .clips[clip_index];
            return Ok(EventClipPlacement {
                clip_index,
                clip_id,
                created_clip: false,
                source_id: source_id.into(),
                source_time: event_time,
                source_start: clip.source_range.start.seconds(),
                source_end: clip.source_range.end_seconds(),
                event_output_time,
            });
        }
    }

    let start = (event_time - pre_seconds.max(0.0)).clamp(0.0, event_time);
    let end = (event_time + post_seconds.max(0.0)).clamp(event_time, source_duration);
    let duration = end - start;
    if duration < 0.1 {
        return Err(EditOperationError::ClipTooShort);
    }

    let next_clip = next_number(
        edit.tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Video)
            .flat_map(|track| track.clips.iter().map(|clip| clip.id.as_str())),
        "clip-",
    );
    let clip_id = format!("clip-{next_clip}");
    let clip = Clip {
        id: clip_id.clone(),
        source_id: source.id.clone(),
        source_range: TimeRange {
            start: rational_time(start),
            duration: rational_time(duration),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: FrameSynthesis::Blend2,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: analysis_path
            .filter(|path| !path.trim().is_empty())
            .map(|path| AnalysisRef {
                path: path.replace('\\', "/"),
            }),
    };
    let event_output_time =
        timeline_duration(edit) + (event_time - clip.source_range.start.seconds()).max(0.0);
    let track = video_track_mut(edit)?;
    track.clips.push(clip);
    let clip_index = track.clips.len() - 1;
    Ok(EventClipPlacement {
        clip_index,
        clip_id,
        created_clip: true,
        source_id: source_id.into(),
        source_time: event_time,
        source_start: start,
        source_end: end,
        event_output_time,
    })
}

/// 解析済みの拍列を確定マーカーへ取り込む。既存マーカーに 25ms 以内の
/// ものは重複登録しない。
pub fn import_beat_markers(
    edit: &mut EditList,
    beats: &[(f64, MarkerKind, f64)],
) -> BeatImportResult {
    let mut sorted = beats
        .iter()
        .copied()
        .filter(|(time, _, _)| time.is_finite() && *time >= 0.0)
        .collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut additions = Vec::new();
    let mut duplicates = 0usize;
    for (time, kind, weight) in sorted {
        let duplicate = edit
            .markers
            .iter()
            .any(|marker| (marker.at.seconds() - time).abs() <= BEAT_DUPLICATE_SECONDS)
            || additions
                .iter()
                .any(|(added, _, _): &(f64, MarkerKind, f64)| {
                    (*added - time).abs() <= BEAT_DUPLICATE_SECONDS
                });
        if duplicate {
            duplicates += 1;
        } else {
            additions.push((time, kind, weight.clamp(0.0, 2.0)));
        }
    }
    let next_marker = next_number(
        edit.markers.iter().map(|marker| marker.id.as_str()),
        "marker-",
    );
    let mut marker_ids = Vec::with_capacity(additions.len());
    for (offset, (time, kind, weight)) in additions.into_iter().enumerate() {
        let id = format!("marker-{}", next_marker + offset as u32);
        marker_ids.push(id.clone());
        edit.markers.push(Marker {
            id,
            at: rational_time(time),
            kind,
            weight,
        });
    }
    edit.markers
        .sort_by(|a, b| a.at.seconds().total_cmp(&b.at.seconds()));
    BeatImportResult {
        added: marker_ids.len(),
        duplicates,
        marker_ids,
    }
}

pub fn nearest_marker_time(edit: &EditList, output_time: f64) -> Option<f64> {
    edit.markers
        .iter()
        .map(|marker| marker.at.seconds())
        .min_by(|a, b| {
            (*a - output_time)
                .abs()
                .total_cmp(&(*b - output_time).abs())
        })
}

fn infer_style_speed_curve(time_map: &TimeMap, anchor_output: f64) -> Option<SpeedCurveStyle> {
    if time_map.output_offset.seconds().abs() > 1.0e-9 || time_map.keyframes.len() != 5 {
        return None;
    }
    let mut keys = time_map.keyframes.clone();
    keys.sort_by(|a, b| a.t.seconds().total_cmp(&b.t.seconds()));
    let output = keys
        .iter()
        .map(|key| time_map.output_time_for_curve(key.t.seconds()))
        .collect::<Vec<_>>();
    if output[0].abs() > 0.006
        || !(output[1] < output[2] && output[2] < output[3] && output[3] < output[4])
        || (output[2] - anchor_output).abs() > 0.006
        || keys[2].ease != Ease::Hold
        || (keys[0].speed - keys[1].speed).abs() > 1.0e-6
        || (keys[2].speed - keys[3].speed).abs() > 1.0e-6
    {
        return None;
    }
    let brake_seconds = output[2] - output[1];
    let hold_seconds = output[3] - output[2];
    let release_seconds = output[4] - output[3];
    if brake_seconds <= 0.0 || hold_seconds <= 0.0 || release_seconds <= 0.0 {
        return None;
    }
    Some(SpeedCurveStyle {
        approach_speed: keys[0].speed,
        slow_speed: keys[2].speed,
        exit_speed: keys[4].speed,
        brake_seconds,
        hold_seconds,
        release_seconds,
        brake_ease: keys[1].ease,
        release_ease: keys[3].ease,
    })
}

/// クリップ中のソースイベントを指定した出力時刻（多くは最寄りの拍）へ合わせる。
/// 演出の型が作ったカーブでは slow 頂点をイベントへ固定して approach 速度を解き、
/// それ以外では全キー速度を同じ比でスケールする。クリップ出力長と後続開始は動く。
pub fn align_clip_event_to_output_time(
    edit: &mut EditList,
    clip_index: usize,
    source_time: f64,
    target_output_time: f64,
) -> Result<EventAlignmentResult, EditOperationError> {
    if !source_time.is_finite() || !target_output_time.is_finite() || target_output_time < 0.0 {
        return Err(EditOperationError::InvalidInput(
            "source time and target output time must be finite, and target must be non-negative"
                .into(),
        ));
    }
    let output_fps = edit.project.output.fps.fps();
    let track = edit
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)
        .ok_or(EditOperationError::MissingVideoTrack)?;
    let Some(mut clip) = track.clips.get(clip_index).cloned() else {
        return Err(EditOperationError::InvalidInput(format!(
            "clip index {clip_index} is out of range"
        )));
    };
    let rel = source_time - clip.source_range.start.seconds();
    if rel <= 0.0 || rel >= clip.source_range.duration.seconds() {
        return Err(EditOperationError::EventOutsideClip {
            clip_id: clip.id.clone(),
            source_time,
        });
    }
    let clip_start = clip_start_times(edit)
        .get(clip_index)
        .copied()
        .unwrap_or(0.0);
    if clip.time_map.keyframes.is_empty()
        || clip
            .time_map
            .keyframes
            .iter()
            .any(|key| !key.speed.is_finite() || key.speed <= 0.0)
    {
        return Err(EditOperationError::Alignment("invalid speed curve".into()));
    }
    let current_pre_output = clip.time_map.invert(rel);
    if current_pre_output <= 1.0e-6 {
        return Err(EditOperationError::Alignment(
            "event output position could not be calculated".into(),
        ));
    }
    let desired_pre_output = target_output_time - clip_start;
    if desired_pre_output <= 1.0 / output_fps {
        return Err(EditOperationError::Alignment(
            "target beat is before the clip start, so timeMap scaling cannot align it".into(),
        ));
    }
    let original_time_map = clip.time_map.clone();
    let original_effects = clip.effects.clone();
    let speed_scale =
        if let Some(style_curve) = infer_style_speed_curve(&clip.time_map, current_pre_output) {
            let original_approach = style_curve.approach_speed;
            let aligned = style_curve
                .time_map_at_output_anchor(rel, desired_pre_output)
                .map_err(|error| {
                    EditOperationError::Alignment(format!(
                        "style curve cannot be preserved while aligning: {error}"
                    ))
                })?;
            let aligned_approach = aligned
                .keyframes
                .first()
                .map(|key| key.speed)
                .unwrap_or(original_approach);
            clip.time_map = aligned;
            aligned_approach / original_approach.max(1.0e-9)
        } else {
            let scale = rel / clip.time_map.map_output_time(desired_pre_output);
            if !scale.is_finite() || scale <= 0.0 {
                return Err(EditOperationError::Alignment(
                    "speed scale could not be calculated".into(),
                ));
            }
            let max_speed = clip
                .time_map
                .keyframes
                .iter()
                .map(|key| key.speed)
                .fold(0.0_f64, f64::max);
            let min_speed = clip
                .time_map
                .keyframes
                .iter()
                .map(|key| key.speed)
                .fold(f64::INFINITY, f64::min);
            let allowed_low = MIN_SPEED / min_speed.max(1e-9);
            let allowed_high = MAX_SPEED / max_speed.max(1e-9);
            if scale < allowed_low || scale > allowed_high {
                return Err(EditOperationError::Alignment(format!(
                    "speed would leave the {:.2}x..{:.2}x range",
                    MIN_SPEED, MAX_SPEED
                )));
            }
            for key in &mut clip.time_map.keyframes {
                key.speed = (key.speed * scale).clamp(MIN_SPEED, MAX_SPEED);
            }
            scale
        };
    let output_duration = clip_output_duration(&clip);
    for (effect, original_effect) in clip.effects.iter_mut().zip(original_effects.iter()) {
        let (
            crate::Effect::Impact { at, .. },
            crate::Effect::Impact {
                at: original_at, ..
            },
        ) = (effect, original_effect);
        let original_output = original_at.seconds();
        let moved = if (original_output - current_pre_output).abs() <= 0.001 {
            desired_pre_output
        } else {
            let source_position = original_time_map.map_output_time(original_output);
            clip.time_map.invert(source_position)
        };
        if moved.is_finite() {
            *at = rational_time(moved.clamp(0.0, output_duration));
        }
    }
    let current_output = clip_start + current_pre_output;
    let before_ms = (current_output - target_output_time) * 1000.0;
    let after_output = clip_start + clip.time_map.invert(rel);
    let after_deviation_ms = (after_output - target_output_time) * 1000.0;
    if !after_deviation_ms.is_finite() || after_deviation_ms.abs() >= 0.05 {
        return Err(EditOperationError::Alignment(format!(
            "event is still {after_deviation_ms:+.1}ms from the beat"
        )));
    }
    video_track_mut(edit)?.clips[clip_index] = clip;
    Ok(EventAlignmentResult {
        before_deviation_ms: before_ms,
        after_deviation_ms,
        speed_scale,
        event_output_time: after_output,
        target_output_time,
        output_duration,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioPolicy, Codec, ColorSpace, OutputSettings, Project, SCHEMA_VERSION, Source,
        SourceType, Track,
    };

    fn edit() -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: crate::RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 12_000_000,
                    encoder: crate::EncoderKind::Hardware,
                    encoder_quality: crate::EncoderQuality::Speed,
                    bit_depth: 8,
                    transfer: crate::OutputTransfer::Sdr,
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![Source {
                id: "src-1".into(),
                path: "source.mp4".into(),
                fps: 60.0,
                width: 1920,
                height: 1080,
                duration: rational_time(20.0),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::ReplayPov,
            }],
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: Vec::new(),
            }],
            markers: Vec::new(),
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn transition_overlap_shortens_starts_and_frame_layout() {
        let mut edit = edit();
        create_clip_for_event(&mut edit, "src-1", 4.0, 0.0, 2.0, None, false).unwrap();
        create_clip_for_event(&mut edit, "src-1", 8.0, 0.0, 2.0, None, false).unwrap();
        edit.transitions.push(crate::TransitionEdge::crossfade(
            edit.tracks[0].clips[0].id.clone(),
            rational_time(0.5),
        ));
        assert!((timeline_duration(&edit) - 3.5).abs() < 1e-6);
        let starts = clip_start_times(&edit);
        assert!((starts[1] - 1.5).abs() < 1e-6);
        let layout = timeline_frame_layout(&edit);
        assert_eq!(layout.clip_frames, vec![120, 120]);
        assert_eq!(layout.overlap_frames, vec![30]);
        assert_eq!(layout.clip_starts, vec![0, 90]);
        assert_eq!(layout.total_frames, 210);
    }

    #[test]
    fn create_clip_for_event_clamps_to_source_and_reuses_existing_clip() {
        let mut edit = edit();
        let created = create_clip_for_event(
            &mut edit,
            "src-1",
            1.0,
            3.0,
            2.0,
            Some("analysis/source.json"),
            true,
        )
        .unwrap();
        assert!(created.created_clip);
        assert_eq!(created.source_start, 0.0);
        assert_eq!(created.source_end, 3.0);
        assert_eq!(edit.tracks[0].clips.len(), 1);
        assert_eq!(
            edit.tracks[0].clips[0].analysis_ref.as_ref().unwrap().path,
            "analysis/source.json"
        );

        let reused = create_clip_for_event(
            &mut edit,
            "src-1",
            1.0,
            3.0,
            2.0,
            Some("analysis/source.json"),
            true,
        )
        .unwrap();
        assert!(!reused.created_clip);
        assert_eq!(reused.clip_id, created.clip_id);
        assert_eq!(edit.tracks[0].clips.len(), 1);
    }

    #[test]
    fn zero_pre_roll_handles_rounding_at_the_event_boundary() {
        let mut edit = edit();
        let event = 5.000_000_6;
        let placed =
            create_clip_for_event(&mut edit, "src-1", event, 0.0, 2.0, None, false).unwrap();
        assert_eq!(placed.event_output_time, 0.0);
        assert_eq!(
            source_time_to_output(&edit, placed.clip_index, event),
            Some(0.0)
        );
    }

    #[test]
    fn import_beat_markers_deduplicates_within_twenty_five_ms() {
        let mut edit = edit();
        let first = import_beat_markers(
            &mut edit,
            &[
                (1.0, MarkerKind::Downbeat, 1.0),
                (1.01, MarkerKind::Snare, 1.0),
                (0.5, MarkerKind::Snare, 3.0),
            ],
        );
        assert_eq!(first.added, 2);
        assert_eq!(first.duplicates, 1);
        assert_eq!(edit.markers[0].at.seconds(), 0.5);
        assert_eq!(edit.markers[0].weight, 2.0);
        let second = import_beat_markers(&mut edit, &[(1.005, MarkerKind::Snare, 1.0)]);
        assert_eq!(second.added, 0);
        assert_eq!(second.duplicates, 1);
    }

    #[test]
    fn align_clip_event_scales_speed_and_reports_near_zero_error() {
        let mut edit = edit();
        let created = create_clip_for_event(&mut edit, "src-1", 5.0, 3.0, 2.0, None, true).unwrap();
        import_beat_markers(&mut edit, &[(4.0, MarkerKind::Downbeat, 1.0)]);
        edit.tracks[0].clips[created.clip_index]
            .effects
            .push(crate::Effect::Impact {
                at: rational_time(3.0),
                punch: 1.0,
                punch_kind: crate::PunchKind::Impact,
                shake: 1.0,
                shake_params: None,
                flash: 1.0,
                intensity: 1.0,
                radial_blur: 0.0,
                chromatic_aberration: 0.0,
            });
        let before = source_time_to_output(&edit, created.clip_index, 5.0).unwrap();
        assert!((before - 3.0).abs() < 1e-6);
        let aligned =
            align_clip_event_to_output_time(&mut edit, created.clip_index, 5.0, 4.0).unwrap();
        assert!(aligned.after_deviation_ms.abs() < 0.01);
        assert!(aligned.speed_scale < 1.0);
        let after = source_time_to_output(&edit, created.clip_index, 5.0).unwrap();
        assert!((after - 4.0).abs() < 1e-5);
        let crate::Effect::Impact { at, .. } = &edit.tracks[0].clips[created.clip_index].effects[0];
        assert!((at.seconds() - 4.0).abs() < 1e-6);
    }
}
