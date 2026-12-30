//! 出力タイムラインのフレーム配置。映像レンダラが使う格子で、音声・
//! 画面上の表示もここから秒へ直す（監査 hl#16）。model 型だけに依存し、
//! style / validate / operations へは依存しない。

use crate::{Clip, EditList, TrackKind};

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

/// 出力タイムラインの長さ（秒）。映像のフレーム配置と同じ格子に揃える
/// （監査 hl#16。端数の秒を累積すると、フレームに丸めた映像と音声・
/// 画面上の位置がクリップをまたぐほどずれた）。
pub fn timeline_duration(edit: &EditList) -> f64 {
    let fps = edit.project.output.fps.fps();
    if !(fps.is_finite() && fps > 0.0) {
        return 0.0;
    }
    timeline_frame_layout(edit).total_frames as f64 / fps
}

/// 各クリップの出力タイムライン上の開始時刻（秒）。timeline_frame_layout の
/// フレーム位置を秒に直したもので、映像・ゲーム音・効果音・画面上の表示が
/// すべて同じフレーム境界に揃う（監査 hl#16）。クリップ内部の時刻写像は
/// 連続のままなので、クリップ内の位置は従来どおりの精度を保つ。
pub fn clip_start_times(edit: &EditList) -> Vec<f64> {
    let fps = edit.project.output.fps.fps();
    if !(fps.is_finite() && fps > 0.0) {
        return Vec::new();
    }
    let layout = timeline_frame_layout(edit);
    layout
        .clip_starts
        .iter()
        .map(|start| *start as f64 / fps)
        .collect()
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
