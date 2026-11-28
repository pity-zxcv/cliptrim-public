//! GPUI に依存しない編集モデル。EditList が唯一の正で、ここはその編集操作と
//! undo/redo だけを持つ。画面はこのモデルを描き、操作をここへ送る。

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{
    AnalysisRef, AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, DuckingRegion, Ease, EditList,
    Effect, EncoderKind, FrameSynthesis, Lut, Marker, MarkerKind, OutputSettings, Project,
    PunchKind, RationalTime, SCHEMA_VERSION, ShakeParams, Source, SourceType, SpeedKeyframe,
    TimeMap, TimeRange, Track, TrackKind, rebase_editlist_paths, validate_editlist,
};

/// JSON に書く時刻の分解能（マイクロ秒）。240fps のフレーム境界を十分に正確に表せる。
pub const TIME_RATE: i64 = 1_000_000;
const MIN_CLIP_OUTPUT_SECONDS: f64 = 0.05;
const MIN_SPEED: f64 = 0.05;
const MAX_SPEED: f64 = 10.0;

pub fn rational(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * TIME_RATE as f64).round() as i64, TIME_RATE)
}

/// ドラッグ 1 回を 1 個の Undo 単位にする小さな状態。
/// 押下や選択だけでは履歴へ触れず、最初の実変更の直前にだけ記録する。
#[derive(Clone, Debug, Default)]
pub struct DragUndoRecorder {
    recorded: bool,
}

impl DragUndoRecorder {
    pub fn begin_drag(&mut self) {
        self.recorded = false;
    }

    pub fn finish_drag(&mut self) {
        self.recorded = false;
    }

    pub fn mark_already_recorded(&mut self) {
        self.recorded = true;
    }

    pub fn record_once(&mut self, model: &mut EditorModel) {
        if !self.recorded {
            model.record_undo();
            self.recorded = true;
        }
    }

    pub fn recorded(&self) -> bool {
        self.recorded
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipEdge {
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LutTarget {
    Clip(usize),
    Project,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerDeviationLevel {
    Green,
    Yellow,
    Red,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EventAlignmentResult {
    pub before_deviation_ms: f64,
    pub after_deviation_ms: f64,
    pub speed_scale: f64,
    pub event_output_time: f64,
    pub target_output_time: f64,
    pub output_duration: f64,
}

#[derive(Clone, Debug)]
pub struct SourceMeta {
    pub path: PathBuf,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub duration_seconds: f64,
}

/// EditList と、編集に必要な最小限の UI 状態。undo/redo は EditList 全体のスナップショット。
pub struct EditorModel {
    edit: EditList,
    /// 最後に開いた/保存した EditList。undo がここへ戻ったときは dirty を立てない。
    clean_edit: EditList,
    file_path: Option<PathBuf>,
    dirty: bool,
    selected_clip: Option<usize>,
    selected_source: Option<usize>,
    selected_audio_track: Option<usize>,
    selected_marker_ids: HashSet<String>,
    playhead: f64,
    view_start: f64,
    view_len: f64,
    undo: Vec<EditList>,
    redo: Vec<EditList>,
    next_clip: u32,
    next_source: u32,
    next_audio: u32,
    next_marker: u32,
    revision: u64,
}

impl Default for EditorModel {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorModel {
    /// ワーカーへ渡すためのスナップショット JSON。GUI/裏仕事は EditList 内部へ直接触れず、
    /// 編集はこのモデルの操作だけが行う。
    pub fn editlist_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(&self.edit)?)
    }

    /// レンダラーへ渡す型付きスナップショット。編集中モデルとは独立して
    /// worker へ移せるように複製する。
    pub fn editlist(&self) -> EditList {
        self.edit.clone()
    }

    pub fn source_count(&self) -> usize {
        self.edit.sources.len()
    }

    pub fn source_path(&self, index: usize) -> Option<&str> {
        self.edit.sources.get(index).map(|s| s.path.as_str())
    }

    pub fn source_path_by_id(&self, id: &str) -> Option<&str> {
        self.edit
            .sources
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.path.as_str())
    }

    pub fn source_info(&self, index: usize) -> Option<(String, f64, u32, u32, f64)> {
        self.edit.sources.get(index).map(|s| {
            (
                s.path.clone(),
                s.fps,
                s.width,
                s.height,
                s.duration.seconds(),
            )
        })
    }

    pub fn file_path(&self) -> Option<&Path> {
        self.file_path.as_deref()
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn selected_clip(&self) -> Option<usize> {
        self.selected_clip
    }

    pub fn selected_source(&self) -> Option<usize> {
        self.selected_source
    }

    pub fn set_selected_clip(&mut self, index: Option<usize>) {
        self.selected_clip = index.filter(|i| *i < self.video_clips().len());
    }

    pub fn playhead(&self) -> f64 {
        self.playhead
    }

    pub fn view_start(&self) -> f64 {
        self.view_start
    }

    pub fn view_len(&self) -> f64 {
        self.view_len
    }

    pub fn set_view_start(&mut self, start: f64) {
        self.view_start = start;
        self.clamp_view();
    }

    pub fn set_view_len(&mut self, len: f64) {
        self.view_len = len;
        self.clamp_view();
    }

    pub fn pan_view_seconds(&mut self, delta: f64) {
        self.view_start += delta;
        self.clamp_view();
    }

    pub fn fit_view(&mut self) {
        self.view_start = 0.0;
        self.view_len = self.timeline_duration();
        self.clamp_view();
    }

    pub fn new() -> Self {
        let edit = EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 2560,
                    height: 1440,
                    fps: hl_editlist::RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 24_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: Vec::new(),
            markers: Vec::new(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: Vec::new(),
            }],
            audio_tracks: Vec::new(),
            delivery: None,
            smart_render: None,
        };
        let clean_edit = edit.clone();
        Self {
            edit,
            clean_edit,
            file_path: None,
            dirty: false,
            selected_clip: None,
            selected_source: None,
            selected_audio_track: None,
            selected_marker_ids: HashSet::new(),
            playhead: 0.0,
            view_start: 0.0,
            view_len: 1.0,
            undo: Vec::new(),
            redo: Vec::new(),
            next_clip: 1,
            next_source: 1,
            next_audio: 1,
            next_marker: 1,
            revision: 0,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("EditList を読めません: {}", path.display()))?;
        let edit: EditList = serde_json::from_str(&text)
            .with_context(|| format!("EditList を解釈できません: {}", path.display()))?;
        let report = validate_editlist(&edit);
        if !report.errors.is_empty() {
            let details = report
                .errors
                .iter()
                .map(|e| format!("{}: {}", e.path, e.message))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("EditList の検証に失敗しました:\n{details}");
        }
        let mut model = Self::new();
        model.next_clip = next_number(edit.tracks[0].clips.iter().map(|c| c.id.as_str()), "clip-");
        model.next_source = next_number(edit.sources.iter().map(|s| s.id.as_str()), "src-");
        model.next_audio = next_number(edit.audio_tracks.iter().map(|t| t.id.as_str()), "audio-");
        model.next_marker = next_number(edit.markers.iter().map(|m| m.id.as_str()), "marker-");
        model.edit = edit;
        model.clean_edit = model.edit.clone();
        model.file_path = Some(path.to_path_buf());
        model.selected_clip = (!model.edit.tracks[0].clips.is_empty()).then_some(0);
        model.view_len = model.timeline_duration().max(1.0);
        model.clamp_view();
        Ok(model)
    }

    /// EditList を原子的に近い手順で保存する（完成した一時ファイルを rename）。
    pub fn save(&mut self) -> Result<()> {
        let path = self
            .file_path
            .clone()
            .ok_or_else(|| anyhow!("保存先が決まっていません"))?;
        self.save_to(&path)
    }

    pub fn save_to(&mut self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("保存先を作れません: {}", parent.display()))?;
        }
        // 相対パスの基準は EditList のあるディレクトリ。別フォルダーへ保存するときは
        // 映像・BGM・LUT・解析参照が同じ実体を指すよう、書き込む複製だけを先に張り替える。
        // 書き込みや rename に失敗した場合、編集中モデルは元の基準のまま残す。
        let old_base = self.base_dir();
        let new_base = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut write_edit = self.edit.clone();
        rebase_editlist_paths(&mut write_edit, &old_base, &new_base);
        let json = serde_json::to_string_pretty(&write_edit)?;
        write_json_atomically(path, json.as_bytes())
            .with_context(|| format!("保存済みファイルを置けません: {}", path.display()))?;
        for snapshot in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            rebase_editlist_paths(snapshot, &old_base, &new_base);
        }
        self.clean_edit = write_edit.clone();
        self.edit = write_edit;
        self.file_path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(())
    }

    pub fn base_dir(&self) -> PathBuf {
        self.file_path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn video_clips(&self) -> &[Clip] {
        &self.edit.tracks[0].clips
    }

    fn video_clips_mut(&mut self) -> &mut Vec<Clip> {
        &mut self.edit.tracks[0].clips
    }

    pub fn source_of(&self, clip_index: usize) -> Option<&Source> {
        let clip = self.video_clips().get(clip_index)?;
        self.edit.sources.iter().find(|s| s.id == clip.source_id)
    }

    pub fn clip_output_duration(clip: &Clip) -> f64 {
        clip.time_map
            .output_duration_for_source_duration(clip.source_range.duration.seconds())
    }

    pub fn clip_start_time(&self, index: usize) -> f64 {
        self.video_clips()
            .iter()
            .take(index)
            .map(Self::clip_output_duration)
            .sum()
    }

    pub fn clip_span(&self, index: usize) -> Option<(f64, f64)> {
        let clip = self.video_clips().get(index)?;
        let start = self.clip_start_time(index);
        Some((start, Self::clip_output_duration(clip)))
    }

    /// 全クリップの開始時刻と尺を 1 回の前方累積で返す。
    /// 描画や可視範囲の計算がクリップごとに先頭から再集計するのを避ける。
    pub fn clip_spans(&self) -> Vec<(f64, f64)> {
        let mut start = 0.0;
        self.video_clips()
            .iter()
            .map(|clip| {
                let duration = Self::clip_output_duration(clip);
                let span = (start, duration);
                start += duration;
                span
            })
            .collect()
    }

    pub fn timeline_duration(&self) -> f64 {
        self.video_clips()
            .iter()
            .map(Self::clip_output_duration)
            .sum::<f64>()
            .max(0.001)
    }

    pub fn clip_at_time(&self, time: f64) -> Option<(usize, f64, f64, f64)> {
        let mut start = 0.0;
        for (index, clip) in self.video_clips().iter().enumerate() {
            let duration = Self::clip_output_duration(clip);
            if time < start + duration || index + 1 == self.video_clips().len() {
                return Some((index, start, (time - start).clamp(0.0, duration), duration));
            }
            start += duration;
        }
        None
    }

    pub fn seek(&mut self, time: f64) {
        self.playhead = time.clamp(0.0, self.timeline_duration());
    }

    pub fn clamp_view(&mut self) {
        let duration = self.timeline_duration().max(0.001);
        let min_len = (duration / 400.0).max(0.1).min(duration);
        self.view_len = self.view_len.clamp(min_len, duration);
        self.view_start = self
            .view_start
            .clamp(0.0, (duration - self.view_len).max(0.0));
    }

    pub fn zoom_at(&mut self, factor: f64, anchor: f64) {
        let frac = ((anchor - self.view_start) / self.view_len).clamp(0.0, 1.0);
        self.view_len *= factor;
        self.clamp_view();
        self.view_start = anchor - frac * self.view_len;
        self.clamp_view();
    }

    fn mark_dirty(&mut self) {
        self.dirty = self.edit != self.clean_edit;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 取り消し単位を手動で始める（ドラッグ中の連続変更の直前に 1 回呼ぶ）。
    pub fn record_undo(&mut self) {
        self.undo.push(self.edit.clone());
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.edit.clone());
        self.edit = previous;
        self.after_edit_restore();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.edit.clone());
        self.edit = next;
        self.after_edit_restore();
        true
    }

    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_depth(&self) -> usize {
        self.redo.len()
    }

    fn after_edit_restore(&mut self) {
        self.mark_dirty();
        let len = self.video_clips().len();
        self.selected_clip = self.selected_clip.filter(|i| *i < len);
        if self.selected_clip.is_none() && len > 0 {
            self.selected_clip = Some(len - 1);
        }
        self.selected_audio_track = self
            .selected_audio_track
            .filter(|i| *i < self.edit.audio_tracks.len());
        let marker_ids: HashSet<&str> = self
            .edit
            .markers
            .iter()
            .map(|marker| marker.id.as_str())
            .collect();
        self.selected_marker_ids
            .retain(|id| marker_ids.contains(id.as_str()));
        self.seek(self.playhead);
        self.clamp_view();
    }

    /// 素材を足す。同じパスは二重に足さず、既存の index を返す。
    pub fn add_source(&mut self, meta: SourceMeta) -> usize {
        let path_text = meta.path.to_string_lossy().replace('\\', "/");
        if let Some(index) = self
            .edit
            .sources
            .iter()
            .position(|s| s.path == path_text || s.path == meta.path.to_string_lossy().as_ref())
        {
            self.selected_source = Some(index);
            return index;
        }
        let index = self.edit.sources.len();
        let id = format!("src-{}", self.next_source);
        self.next_source += 1;
        self.record_undo();
        self.edit.sources.push(Source {
            id,
            path: path_text,
            fps: meta.fps,
            width: meta.width,
            height: meta.height,
            duration: rational(meta.duration_seconds),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::ReplayPov,
        });
        self.selected_source = Some(index);
        self.mark_dirty();
        index
    }

    /// 素材からクリップを末尾へ足す。`duration` が None なら残り 5 秒まで。
    pub fn add_clip_from_source(
        &mut self,
        source_index: usize,
        source_start: f64,
        duration: Option<f64>,
    ) -> Result<usize> {
        self.record_undo();
        self.add_clip_from_source_no_record(source_index, source_start, duration)
    }

    pub fn add_clip_from_source_no_record(
        &mut self,
        source_index: usize,
        source_start: f64,
        duration: Option<f64>,
    ) -> Result<usize> {
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        let start = source_start.clamp(0.0, source_duration);
        let len = duration
            .unwrap_or_else(|| (source_duration - start).min(5.0))
            .clamp(0.1, (source_duration - start).max(0.1));
        if len <= 0.0 {
            bail!("素材の末尾です");
        }
        let id = format!("clip-{}", self.next_clip);
        self.next_clip += 1;
        let clip = Clip {
            id,
            source_id: source.id,
            source_range: TimeRange {
                start: rational(start),
                duration: rational(len),
            },
            time_map: TimeMap::constant(1.0),
            frame_synthesis: FrameSynthesis::Blend2,
            effects: Vec::new(),
            interpolate: None,
            lut: None,
            analysis_ref: None,
        };
        self.video_clips_mut().push(clip);
        let index = self.video_clips().len() - 1;
        self.selected_clip = Some(index);
        self.mark_dirty();
        self.after_edit_restore();
        Ok(index)
    }

    pub fn delete_clip(&mut self, index: usize) -> bool {
        if index >= self.video_clips().len() {
            return false;
        }
        self.record_undo();
        self.delete_clip_no_record(index)
    }

    pub fn delete_clip_no_record(&mut self, index: usize) -> bool {
        if index >= self.video_clips().len() {
            return false;
        }
        self.video_clips_mut().remove(index);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    pub fn reorder_clip(&mut self, from: usize, to: usize) -> bool {
        let len = self.video_clips().len();
        if from >= len || to >= len || from == to {
            return false;
        }
        self.record_undo();
        self.reorder_clip_no_record(from, to)
    }

    pub fn reorder_clip_no_record(&mut self, from: usize, to: usize) -> bool {
        let len = self.video_clips().len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let clip = self.video_clips_mut().remove(from);
        self.video_clips_mut().insert(to, clip);
        self.selected_clip = Some(to);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    /// 出力タイムライン上の delta 秒だけ端を動かす。クリップは連結なので、
    /// 先頭側の変更は後続全体の開始位置へ波及する。
    pub fn trim_clip_output_edge(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta_output: f64,
    ) -> bool {
        self.record_undo();
        self.trim_clip_output_edge_no_record(index, edge, delta_output)
    }

    pub fn trim_clip_output_edge_no_record(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta_output: f64,
    ) -> bool {
        if delta_output.abs() < 1e-9 || index >= self.video_clips().len() {
            return false;
        }
        let Some((clip, source)) = self.video_clips().get(index).cloned().and_then(|clip| {
            self.edit
                .sources
                .iter()
                .find(|s| s.id == clip.source_id)
                .cloned()
                .map(|source| (clip, source))
        }) else {
            return false;
        };
        let output_duration = Self::clip_output_duration(&clip);
        let source_start = clip.source_range.start.seconds();
        let source_end = clip.source_range.end_seconds();
        let source_limit = source.duration.seconds();
        let (new_start, new_duration) = match edge {
            ClipEdge::End => {
                let new_output = (output_duration + delta_output).max(MIN_CLIP_OUTPUT_SECONDS);
                let wanted_source = clip.time_map.map_output_time(new_output);
                let max_source = (source_limit - source_start).max(0.0);
                (source_start, wanted_source.min(max_source))
            }
            ClipEdge::Start => {
                let new_output = (output_duration - delta_output).max(MIN_CLIP_OUTPUT_SECONDS);
                let actual_delta = output_duration - new_output;
                // 先頭付近では現在の先頭速度でソース時間へ換算する。timeMap を厳密に
                // ずらす表現はスキーマ上不可なので、近似であることを結果文書へ書く。
                let speed0 = clip.time_map.speed_at(0.0);
                let wanted_start = source_start + actual_delta * speed0;
                let start = wanted_start.clamp(0.0, source_end - 0.01);
                (start, source_end - start)
            }
        };
        if new_duration < 0.01 {
            return false;
        }
        let clip = &mut self.video_clips_mut()[index];
        clip.source_range.start = rational(new_start);
        clip.source_range.duration = rational(new_duration);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    /// 再生位置でクリップを 2 つに分ける。timeMap は hl-editlist の共通分割を使い、
    /// easing 区間の途中でも速度と積分済み写像を保つ。
    pub fn split_clip_at(&mut self, timeline_time: f64) -> Option<usize> {
        let (index, _, local, duration) = self.clip_at_time(timeline_time)?;
        if local <= 0.01 || local >= duration - 0.01 {
            return None;
        }
        self.record_undo();
        self.split_clip_no_record(index, local)
    }

    pub fn split_clip_no_record(&mut self, index: usize, local_output: f64) -> Option<usize> {
        let clip = self.video_clips().get(index)?.clone();
        let duration = Self::clip_output_duration(&clip);
        if local_output <= 0.01 || local_output >= duration - 0.01 {
            return None;
        }
        let consumed = clip.time_map.map_output_time(local_output);
        let source_duration = clip.source_range.duration.seconds();
        if consumed <= 0.0 || consumed >= source_duration {
            return None;
        }
        let (first_map, second_map) = clip.time_map.split_at(local_output)?;
        let second_id = format!("clip-{}", self.next_clip);
        self.next_clip += 1;
        let mut second = clip.clone();
        let (first_effects, second_effects) = split_effects(&clip.effects, local_output);
        second.id = second_id;
        second.source_range.start = rational(clip.source_range.start.seconds() + consumed);
        second.source_range.duration = rational(source_duration - consumed);
        second.time_map = second_map;
        second.effects = second_effects;
        let first = &mut self.video_clips_mut()[index];
        first.source_range.duration = rational(consumed);
        first.time_map = first_map;
        first.effects = first_effects;
        self.video_clips_mut().insert(index + 1, second);
        self.selected_clip = Some(index + 1);
        self.mark_dirty();
        self.after_edit_restore();
        Some(index + 1)
    }

    pub fn add_speed_key(&mut self, clip_index: usize, t: f64, speed: f64) -> Option<usize> {
        self.record_undo();
        self.add_speed_key_no_record(clip_index, t, speed)
    }

    pub fn add_speed_key_no_record(
        &mut self,
        clip_index: usize,
        t: f64,
        speed: f64,
    ) -> Option<usize> {
        let clip = self.video_clips_mut().get_mut(clip_index)?;
        let duration = Self::clip_output_duration(clip);
        let t = t.clamp(0.0, duration);
        let curve_t = clip.time_map.curve_time_for_output(t);
        let speed = speed.clamp(MIN_SPEED, MAX_SPEED);
        let key = SpeedKeyframe {
            t: rational(curve_t),
            speed,
            ease: Ease::Linear,
        };
        let pos = clip
            .time_map
            .keyframes
            .iter()
            .position(|k| (k.t.seconds() - curve_t).abs() < 0.005)
            .or_else(|| {
                let pos = clip
                    .time_map
                    .keyframes
                    .partition_point(|k| k.t.seconds() < curve_t);
                Some(pos)
            })?;
        if pos < clip.time_map.keyframes.len()
            && (clip.time_map.keyframes[pos].t.seconds() - curve_t).abs() < 0.005
        {
            clip.time_map.keyframes[pos].speed = speed;
        } else {
            clip.time_map.keyframes.insert(pos, key);
        }
        sort_time_keys(&mut clip.time_map);
        self.mark_dirty();
        self.after_edit_restore();
        clip_index_key_pos(self.video_clips().get(clip_index)?, t)
    }

    pub fn move_speed_key(
        &mut self,
        clip_index: usize,
        key_index: usize,
        t: f64,
        speed: f64,
    ) -> Option<usize> {
        self.record_undo();
        self.move_speed_key_no_record(clip_index, key_index, t, speed)
    }

    pub fn move_speed_key_no_record(
        &mut self,
        clip_index: usize,
        key_index: usize,
        t: f64,
        speed: f64,
    ) -> Option<usize> {
        let clip = self.video_clips_mut().get_mut(clip_index)?;
        if key_index >= clip.time_map.keyframes.len() {
            return None;
        }
        sort_time_keys(&mut clip.time_map);
        let duration = Self::clip_output_duration(clip);
        let mut t = t.clamp(0.0, duration);
        if key_index == 0 && clip.time_map.output_offset.is_zero() {
            t = 0.0;
        } else {
            t = t.max(0.005);
        }
        let curve_t = clip.time_map.curve_time_for_output(t);
        clip.time_map.keyframes[key_index].t = rational(curve_t);
        clip.time_map.keyframes[key_index].speed = speed.clamp(MIN_SPEED, MAX_SPEED);
        sort_time_keys(&mut clip.time_map);
        self.mark_dirty();
        self.after_edit_restore();
        clip_index_key_pos(self.video_clips().get(clip_index)?, t)
    }

    pub fn delete_speed_key(&mut self, clip_index: usize, key_index: usize) -> bool {
        self.record_undo();
        self.delete_speed_key_no_record(clip_index, key_index)
    }

    pub fn delete_speed_key_no_record(&mut self, clip_index: usize, key_index: usize) -> bool {
        let Some(clip) = self.video_clips_mut().get_mut(clip_index) else {
            return false;
        };
        if key_index == 0 || key_index >= clip.time_map.keyframes.len() {
            return false;
        }
        clip.time_map.keyframes.remove(key_index);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    pub fn set_speed_key_ease(&mut self, clip_index: usize, key_index: usize, ease: Ease) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if key_index >= clip.time_map.keyframes.len() {
            return false;
        }
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        clip.time_map.keyframes[key_index].ease = ease;
        self.mark_dirty();
        true
    }

    pub fn audio_tracks(&self) -> &[AudioTrack] {
        &self.edit.audio_tracks
    }

    pub fn selected_audio_track(&self) -> Option<usize> {
        self.selected_audio_track
    }

    pub fn set_selected_audio_track(&mut self, index: Option<usize>) {
        self.selected_audio_track = index.filter(|i| *i < self.edit.audio_tracks.len());
    }

    pub fn add_audio_track(&mut self, path: &str, start: f64) -> usize {
        self.record_undo();
        let index = self.edit.audio_tracks.len();
        let id = format!("audio-{}", self.next_audio);
        self.next_audio += 1;
        self.edit.audio_tracks.push(AudioTrack {
            id,
            path: path.replace('\\', "/"),
            start: rational(start.max(0.0)),
            source_start: RationalTime::ZERO,
            duration: None,
            volume: 1.0,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: Vec::new(),
        });
        self.selected_audio_track = Some(index);
        self.after_edit_restore();
        index
    }

    pub fn remove_audio_track(&mut self, index: usize) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks.remove(index);
        self.after_edit_restore();
        true
    }

    pub fn move_audio_track(&mut self, index: usize, start: f64) -> bool {
        self.record_undo();
        self.move_audio_track_no_record(index, start)
    }

    pub fn move_audio_track_no_record(&mut self, index: usize, start: f64) -> bool {
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        track.start = rational(start.max(0.0));
        self.selected_audio_track = Some(index);
        self.after_edit_restore();
        true
    }

    pub fn trim_audio_track_edge(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta: f64,
        effective_duration: f64,
    ) -> bool {
        self.record_undo();
        self.trim_audio_track_edge_no_record(index, edge, delta, effective_duration)
    }

    pub fn trim_audio_track_edge_no_record(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta: f64,
        effective_duration: f64,
    ) -> bool {
        if delta.abs() < 1e-9 {
            return false;
        }
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        let current_duration = track
            .duration
            .map(|d| d.seconds())
            .unwrap_or(effective_duration)
            .max(0.1);
        match edge {
            ClipEdge::Start => {
                let start = track.start.seconds();
                let source_start = track.source_start.seconds();
                let negative_room = start.min(source_start);
                let delta = delta.clamp(-negative_room, (current_duration - 0.1).max(0.0));
                if delta.abs() < 1e-9 {
                    return false;
                }
                track.start = rational(start + delta);
                track.source_start = rational(source_start + delta);
                track.duration = Some(rational((current_duration - delta).max(0.1)));
            }
            ClipEdge::End => {
                track.duration = Some(rational((current_duration + delta).max(0.1)));
            }
        }
        self.selected_audio_track = Some(index);
        self.after_edit_restore();
        true
    }

    pub fn set_audio_source_start(&mut self, index: usize, source_start: f64) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].source_start = rational(source_start.max(0.0));
        self.after_edit_restore();
        true
    }

    pub fn set_audio_duration(&mut self, index: usize, duration: Option<f64>) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].duration = duration.map(|d| rational(d.max(0.1)));
        self.after_edit_restore();
        true
    }

    pub fn set_audio_volume(&mut self, index: usize, volume: f64) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].volume = volume.clamp(0.0, 4.0);
        self.after_edit_restore();
        true
    }

    pub fn set_audio_fades(&mut self, index: usize, fade_in: f64, fade_out: f64) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].fade_in = rational(fade_in.clamp(0.0, 30.0));
        self.edit.audio_tracks[index].fade_out = rational(fade_out.clamp(0.0, 30.0));
        self.after_edit_restore();
        true
    }

    pub fn add_ducking_region(
        &mut self,
        index: usize,
        start: f64,
        duration: f64,
        gain: f64,
    ) -> Option<usize> {
        if index >= self.edit.audio_tracks.len() {
            return None;
        }
        self.record_undo();
        let duck = DuckingRegion {
            start: rational(start.max(0.0)),
            duration: rational(duration.clamp(0.05, 600.0)),
            gain: gain.clamp(0.0, 1.0),
        };
        let track = &mut self.edit.audio_tracks[index];
        let pos = track
            .ducking
            .partition_point(|d| d.start.seconds() < duck.start.seconds());
        track.ducking.insert(pos, duck);
        self.after_edit_restore();
        Some(pos)
    }

    pub fn update_ducking_region(
        &mut self,
        index: usize,
        duck_index: usize,
        start: f64,
        duration: f64,
        gain: f64,
    ) -> bool {
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        if duck_index >= track.ducking.len() {
            return false;
        }
        self.record_undo();
        let track = &mut self.edit.audio_tracks[index];
        track.ducking[duck_index] = DuckingRegion {
            start: rational(start.max(0.0)),
            duration: rational(duration.clamp(0.05, 600.0)),
            gain: gain.clamp(0.0, 1.0),
        };
        self.after_edit_restore();
        true
    }

    pub fn remove_ducking_region(&mut self, index: usize, duck_index: usize) -> bool {
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        if duck_index >= track.ducking.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].ducking.remove(duck_index);
        self.after_edit_restore();
        true
    }

    pub fn markers(&self) -> &[Marker] {
        &self.edit.markers
    }

    pub fn add_marker(&mut self, time: f64, kind: MarkerKind) -> usize {
        self.record_undo();
        let id = format!("marker-{}", self.next_marker);
        self.next_marker += 1;
        let marker = Marker {
            id,
            at: rational(time.max(0.0)),
            kind,
            weight: 1.0,
        };
        let pos = self
            .edit
            .markers
            .partition_point(|m| m.at.seconds() < marker.at.seconds());
        self.edit.markers.insert(pos, marker);
        self.selected_marker_ids.clear();
        self.selected_marker_ids
            .insert(self.edit.markers[pos].id.clone());
        self.after_edit_restore();
        pos
    }

    pub fn select_marker(&mut self, index: usize, additive: bool) -> bool {
        let Some(marker) = self.edit.markers.get(index) else {
            return false;
        };
        let id = marker.id.clone();
        if additive {
            if !self.selected_marker_ids.remove(&id) {
                self.selected_marker_ids.insert(id);
            }
        } else {
            self.selected_marker_ids.clear();
            self.selected_marker_ids.insert(id);
        }
        true
    }

    pub fn clear_marker_selection(&mut self) {
        self.selected_marker_ids.clear();
    }

    pub fn marker_selected(&self, index: usize) -> bool {
        self.edit
            .markers
            .get(index)
            .is_some_and(|m| self.selected_marker_ids.contains(&m.id))
    }

    pub fn selected_marker_indices(&self) -> Vec<usize> {
        self.edit
            .markers
            .iter()
            .enumerate()
            .filter_map(|(i, marker)| self.selected_marker_ids.contains(&marker.id).then_some(i))
            .collect()
    }

    pub fn delete_selected_markers(&mut self) -> bool {
        let indices = self.selected_marker_indices();
        if indices.is_empty() {
            return false;
        }
        self.record_undo();
        for index in indices.into_iter().rev() {
            self.edit.markers.remove(index);
        }
        self.selected_marker_ids.clear();
        self.after_edit_restore();
        true
    }

    pub fn move_markers_no_record(&mut self, indices: &[usize], delta: f64) -> bool {
        let mut moved = false;
        for &index in indices {
            if let Some(marker) = self.edit.markers.get_mut(index) {
                marker.at = rational((marker.at.seconds() + delta).max(0.0));
                moved = true;
            }
        }
        if moved {
            self.edit
                .markers
                .sort_by(|a, b| a.at.seconds().total_cmp(&b.at.seconds()));
            self.after_edit_restore();
        }
        moved
    }

    pub fn move_markers(&mut self, indices: &[usize], delta: f64) -> bool {
        self.record_undo();
        self.move_markers_no_record(indices, delta)
    }

    pub fn move_selected_markers_frames(&mut self, frames: i32) -> bool {
        let indices = self.selected_marker_indices();
        if indices.is_empty() {
            return false;
        }
        self.record_undo();
        self.move_markers_no_record(&indices, frames as f64 / self.output_fps())
    }

    pub fn set_selected_marker_kind(&mut self, kind: MarkerKind) -> bool {
        let indices = self.selected_marker_indices();
        if indices.is_empty() {
            return false;
        }
        self.record_undo();
        for index in indices {
            if let Some(marker) = self.edit.markers.get_mut(index) {
                marker.kind = kind;
            }
        }
        self.after_edit_restore();
        true
    }

    pub fn add_impact(&mut self, clip_index: usize, at: f64) -> Option<usize> {
        self.record_undo();
        self.add_impact_no_record(clip_index, at)
    }

    pub fn add_impact_no_record(&mut self, clip_index: usize, at: f64) -> Option<usize> {
        let clip = self.video_clips_mut().get_mut(clip_index)?;
        let duration = Self::clip_output_duration(clip);
        let effect = Effect::Impact {
            at: rational(at.clamp(0.0, duration)),
            punch: 0.9,
            punch_kind: PunchKind::Impact,
            shake: 0.7,
            shake_params: Some(ShakeParams::default()),
            flash: 0.5,
            intensity: 0.85,
        };
        let pos = clip
            .effects
            .partition_point(|effect| effect_time(effect) < at);
        clip.effects.insert(pos, effect);
        self.after_edit_restore();
        Some(pos)
    }

    pub fn delete_impact(&mut self, clip_index: usize, effect_index: usize) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        self.record_undo();
        self.video_clips_mut()[clip_index]
            .effects
            .remove(effect_index);
        self.after_edit_restore();
        true
    }

    pub fn move_impact(&mut self, clip_index: usize, effect_index: usize, at: f64) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        let duration = Self::clip_output_duration(clip);
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        let Effect::Impact { at: effect_at, .. } = &mut clip.effects[effect_index];
        *effect_at = rational(at.clamp(0.0, duration));
        self.after_edit_restore();
        true
    }

    pub fn set_impact_values(
        &mut self,
        clip_index: usize,
        effect_index: usize,
        punch: f64,
        shake: f64,
        flash: f64,
        intensity: f64,
    ) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        let Effect::Impact {
            punch: effect_punch,
            shake: effect_shake,
            shake_params,
            flash: effect_flash,
            intensity: effect_intensity,
            ..
        } = &mut clip.effects[effect_index];
        *effect_punch = punch.clamp(0.0, 4.0);
        *effect_shake = shake.clamp(0.0, 4.0);
        if *effect_shake > 0.0 && shake_params.is_none() {
            *shake_params = Some(ShakeParams::default());
        }
        *effect_flash = flash.clamp(0.0, 4.0);
        *effect_intensity = intensity.clamp(0.0, 1.0);
        self.after_edit_restore();
        true
    }

    pub fn set_impact_punch_kind(
        &mut self,
        clip_index: usize,
        effect_index: usize,
        kind: PunchKind,
    ) -> bool {
        if kind == PunchKind::TrackPunch {
            return false;
        }
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        let Effect::Impact { punch_kind, .. } = &mut clip.effects[effect_index];
        *punch_kind = kind;
        self.after_edit_restore();
        true
    }

    pub fn effect_density_per_10s(&self) -> f64 {
        let count: usize = self
            .video_clips()
            .iter()
            .map(|clip| clip.effects.len())
            .sum();
        count as f64 / self.timeline_duration().max(0.001) * 10.0
    }

    pub fn lut(&self, target: LutTarget) -> Option<&Lut> {
        match target {
            LutTarget::Clip(index) => self.video_clips().get(index)?.lut.as_ref(),
            LutTarget::Project => self.edit.project.lut.as_ref(),
        }
    }

    fn lut_slot(&mut self, target: LutTarget) -> Option<&mut Option<Lut>> {
        match target {
            LutTarget::Clip(index) => self
                .video_clips_mut()
                .get_mut(index)
                .map(|clip| &mut clip.lut),
            LutTarget::Project => Some(&mut self.edit.project.lut),
        }
    }

    pub fn set_lut_path(&mut self, target: LutTarget, path: &str) -> bool {
        if path.trim().is_empty() {
            return false;
        }
        let valid_target = match target {
            LutTarget::Clip(index) => index < self.video_clips().len(),
            LutTarget::Project => true,
        };
        if !valid_target {
            return false;
        }
        self.record_undo();
        let intensity = self.lut(target).map(|lut| lut.intensity).unwrap_or(0.6);
        let Some(slot) = self.lut_slot(target) else {
            return false;
        };
        *slot = Some(Lut {
            path: path.replace('\\', "/"),
            intensity,
        });
        self.after_edit_restore();
        true
    }

    pub fn clear_lut(&mut self, target: LutTarget) -> bool {
        if self.lut(target).is_none() {
            return false;
        }
        self.record_undo();
        let Some(slot) = self.lut_slot(target) else {
            return false;
        };
        *slot = None;
        self.after_edit_restore();
        true
    }

    pub fn set_lut_intensity(&mut self, target: LutTarget, intensity: f64) -> bool {
        if self.lut(target).is_none() {
            return false;
        }
        self.record_undo();
        self.set_lut_intensity_no_record(target, intensity)
    }

    pub fn set_lut_intensity_no_record(&mut self, target: LutTarget, intensity: f64) -> bool {
        let Some(slot) = self.lut_slot(target) else {
            return false;
        };
        let Some(lut) = slot.as_mut() else {
            return false;
        };
        lut.intensity = intensity.clamp(0.0, 1.0);
        self.after_edit_restore();
        true
    }

    pub fn output_settings(&self) -> &OutputSettings {
        &self.edit.project.output
    }

    pub fn audio_policy(&self) -> AudioPolicy {
        self.edit.project.audio_policy
    }

    pub fn set_output_resolution(&mut self, width: u32, height: u32) -> bool {
        if !matches!((width, height), (1920, 1080) | (2560, 1440)) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.width = width;
        self.edit.project.output.height = height;
        self.after_edit_restore();
        true
    }

    pub fn set_output_fps(&mut self, num: u32, den: u32) -> bool {
        if num == 0 || den == 0 || !(24.0..=240.0).contains(&(num as f64 / den as f64)) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.fps = hl_editlist::RationalRate::new(num, den);
        self.after_edit_restore();
        true
    }

    pub fn set_output_bitrate(&mut self, bitrate: u32) -> bool {
        if !(1_000_000..=200_000_000).contains(&bitrate) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.bitrate = bitrate;
        self.after_edit_restore();
        true
    }

    pub fn set_output_encoder(&mut self, encoder: EncoderKind) -> bool {
        self.record_undo();
        self.edit.project.output.encoder = encoder;
        self.after_edit_restore();
        true
    }

    pub fn set_audio_policy(&mut self, policy: AudioPolicy) -> bool {
        self.record_undo();
        self.edit.project.audio_policy = policy;
        self.after_edit_restore();
        true
    }

    /// 出力時刻を含むクリップと、その位置に対応するソース時刻を返す。
    /// 手動のキル候補を、再生中に見た場面から同じ候補経路へ足すために使う。
    pub fn output_time_to_source(&self, output_time: f64) -> Option<(usize, usize, f64)> {
        let (clip_index, _, local_output, _) = self.clip_at_time(output_time)?;
        let clip = self.video_clips().get(clip_index)?;
        let consumed = clip.time_map.map_output_time(local_output);
        let source_time = clip.source_range.start.seconds() + consumed;
        let source_index = self
            .edit
            .sources
            .iter()
            .position(|source| source.id == clip.source_id)?;
        Some((clip_index, source_index, source_time))
    }

    /// ソース時刻がこのクリップ内で出力タイムラインのどこへ出るかを返す。
    /// timeMap は output -> source 消費量なので、ここでは逆写像を使う。
    pub fn source_time_to_output(&self, clip_index: usize, source_time: f64) -> Option<f64> {
        let clip = self.video_clips().get(clip_index)?;
        let rel = source_time - clip.source_range.start.seconds();
        if rel < -1e-7 || rel > clip.source_range.duration.seconds() + 1e-7 {
            return None;
        }
        let local_output = clip.time_map.invert(rel.max(0.0));
        Some(self.clip_start_time(clip_index) + local_output)
    }

    /// キル候補などのソース時刻を中心に、前後の余白付きクリップを末尾へ作る。
    /// 端では素材範囲へクランプする（前 3 秒・後 2 秒は呼び出し側の既定）。
    pub fn create_clip_from_event(
        &mut self,
        source_index: usize,
        event_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        analysis_path: Option<&str>,
    ) -> Result<usize> {
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        if source_duration <= 0.0 || !(0.0..=source_duration).contains(&event_time) {
            bail!("イベント時刻が素材の範囲外です");
        }
        let start = (event_time - pre_seconds.max(0.0)).clamp(0.0, event_time);
        let end = (event_time + post_seconds.max(0.0)).clamp(event_time, source_duration);
        let duration = end - start;
        if duration < 0.1 {
            bail!("素材端ではクリップを作れません");
        }
        let index = self.add_clip_from_source(source_index, start, Some(duration))?;
        if let Some(path) = analysis_path.filter(|p| !p.trim().is_empty()) {
            self.video_clips_mut()[index].analysis_ref = Some(AnalysisRef {
                path: path.replace('\\', "/"),
            });
        }
        Ok(index)
    }

    /// 近接した複数イベントをまたぐ 1 本のクリップを末尾へ作る。
    /// 先頭イベントの前余白から末尾イベントの後余白までを素材範囲へクランプして含める。
    pub fn create_clip_from_event_span(
        &mut self,
        source_index: usize,
        first_event_time: f64,
        last_event_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        analysis_path: Option<&str>,
    ) -> Result<usize> {
        let first = first_event_time.min(last_event_time);
        let last = first_event_time.max(last_event_time);
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        if source_duration <= 0.0
            || !(0.0..=source_duration).contains(&first)
            || !(0.0..=source_duration).contains(&last)
        {
            bail!("イベント時刻が素材の範囲外です");
        }
        let start = (first - pre_seconds.max(0.0)).clamp(0.0, first);
        let end = (last + post_seconds.max(0.0)).clamp(last, source_duration);
        let duration = end - start;
        if duration < 0.1 {
            bail!("素材端ではクリップを作れません");
        }
        let index = self.add_clip_from_source(source_index, start, Some(duration))?;
        if let Some(path) = analysis_path.filter(|p| !p.trim().is_empty()) {
            self.video_clips_mut()[index].analysis_ref = Some(AnalysisRef {
                path: path.replace('\\', "/"),
            });
        }
        Ok(index)
    }

    /// 追加前のキル候補を試聴するための一時 EditList を作る。
    /// 実際に `create_clip_from_event` したときと同じ末尾位置へ仮のクリップを足し、
    /// 素材音声を確認できるよう複製側だけ audioPolicy を Keep にする。
    pub fn audition_editlist_for_event(
        &self,
        source_index: usize,
        event_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        analysis_path: Option<&str>,
    ) -> Result<(EditList, f64, f64)> {
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        if source_duration <= 0.0 || !(0.0..=source_duration).contains(&event_time) {
            bail!("イベント時刻が素材の範囲外です");
        }
        let start = (event_time - pre_seconds.max(0.0)).clamp(0.0, event_time);
        let end = (event_time + post_seconds.max(0.0)).clamp(event_time, source_duration);
        let duration = end - start;
        if duration < 0.1 {
            bail!("素材端では試聴できません");
        }
        let mut edit = self.edit.clone();
        edit.project.audio_policy = AudioPolicy::Keep;
        edit.tracks[0].clips.push(Clip {
            id: "audition-kill".into(),
            source_id: source.id,
            source_range: TimeRange {
                start: rational(start),
                duration: rational(duration),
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
        });
        let output_start = self.timeline_duration();
        let output_end = output_start + duration;
        Ok((edit, output_start, output_end))
    }

    /// 既にクリップへ配置済みの候補を、現在の編集内容込みでループ試聴するための
    /// EditList と出力範囲を返す。時間伸縮済みのクリップでは出力時間の前後パッドになる。
    pub fn audition_editlist_for_placed_event(
        &self,
        clip_index: usize,
        source_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
    ) -> Option<(EditList, f64, f64)> {
        let output = self.source_time_to_output(clip_index, source_time)?;
        let (clip_start, duration) = self.clip_span(clip_index)?;
        let clip_end = clip_start + duration;
        let start = (output - pre_seconds.max(0.0)).clamp(clip_start, output);
        let end = (output + post_seconds.max(0.0)).clamp(output, clip_end);
        if end - start < 1.0 / self.output_fps() {
            return None;
        }
        let mut edit = self.edit.clone();
        edit.project.audio_policy = AudioPolicy::Keep;
        Some((edit, start, end))
    }

    /// クリップに含まれるソースイベントへ impact を置く。`at` は clip-local 出力秒。
    pub fn add_impact_for_source_event(
        &mut self,
        clip_index: usize,
        source_time: f64,
    ) -> Option<usize> {
        let clip = self.video_clips().get(clip_index)?;
        let rel = source_time - clip.source_range.start.seconds();
        if rel < -1e-7 || rel > clip.source_range.duration.seconds() + 1e-7 {
            return None;
        }
        let at = clip.time_map.invert(rel.max(0.0));
        self.add_impact(clip_index, at)
    }

    /// 選択クリップ中のソースイベントを指定した出力時刻（多くは最寄りの拍）へ合わせる。
    /// クリップの配置は連結リストなので動かせず、timeMap の全キー速度を同じ比で
    /// スケールする。カーブ形状は保たれるが、クリップ出力長と後続クリップの開始は動く。
    pub fn align_clip_event_to_output_time(
        &mut self,
        clip_index: usize,
        source_time: f64,
        target_output_time: f64,
    ) -> Result<EventAlignmentResult> {
        let Some(clip) = self.video_clips().get(clip_index).cloned() else {
            bail!("クリップがありません");
        };
        let rel = source_time - clip.source_range.start.seconds();
        if rel <= 0.0 || rel >= clip.source_range.duration.seconds() {
            bail!("イベントがクリップの内側にありません");
        }
        let clip_start = self.clip_start_time(clip_index);
        let current_pre_output = clip.time_map.invert(rel);
        if current_pre_output <= 1.0e-6 {
            bail!("イベントの出力位置を計算できません");
        }
        let desired_pre_output = target_output_time - clip_start;
        if desired_pre_output <= 1.0 / self.output_fps() {
            bail!("拍がクリップ開始より前なので timeMap では合わせられません");
        }
        let scale = current_pre_output / desired_pre_output;
        if !scale.is_finite() || scale <= 0.0 {
            bail!("速度スケールを計算できません");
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
            bail!(
                "速度が {:.2}x..{:.2}x の範囲を外れます",
                MIN_SPEED,
                MAX_SPEED
            );
        }
        let current_output = clip_start + current_pre_output;
        let before_ms = (current_output - target_output_time) * 1000.0;
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        for key in &mut clip.time_map.keyframes {
            key.speed = (key.speed * scale).clamp(MIN_SPEED, MAX_SPEED);
        }
        self.selected_clip = Some(clip_index);
        self.after_edit_restore();
        let clip = self.video_clips().get(clip_index).cloned().unwrap();
        let output_duration = Self::clip_output_duration(&clip);
        let after_output = self.clip_start_time(clip_index) + clip.time_map.invert(rel);
        Ok(EventAlignmentResult {
            before_deviation_ms: before_ms,
            after_deviation_ms: (after_output - target_output_time) * 1000.0,
            speed_scale: scale,
            event_output_time: after_output,
            target_output_time,
            output_duration,
        })
    }

    /// 解析済みの拍列を確定マーカーへ取り込む。既存マーカーに 25ms 以内の
    /// ものは重複登録しない。戻り値は新規に足した件数。
    pub fn import_beat_markers(&mut self, beats: &[(f64, MarkerKind, f64)]) -> usize {
        let mut sorted = beats
            .iter()
            .copied()
            .filter(|(time, _, _)| time.is_finite() && *time >= 0.0)
            .collect::<Vec<_>>();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut additions = Vec::new();
        for (time, kind, weight) in sorted {
            let duplicate = self
                .edit
                .markers
                .iter()
                .any(|marker| (marker.at.seconds() - time).abs() <= 0.025)
                || additions
                    .iter()
                    .any(|(added, _, _): &(f64, MarkerKind, f64)| (*added - time).abs() <= 0.025);
            if !duplicate {
                additions.push((time, kind, weight.clamp(0.0, 2.0)));
            }
        }
        if additions.is_empty() {
            return 0;
        }
        self.record_undo();
        let count = additions.len();
        for (time, kind, weight) in additions {
            let id = format!("marker-{}", self.next_marker);
            self.next_marker += 1;
            self.edit.markers.push(Marker {
                id,
                at: rational(time),
                kind,
                weight,
            });
        }
        self.edit
            .markers
            .sort_by(|a, b| a.at.seconds().total_cmp(&b.at.seconds()));
        self.after_edit_restore();
        count
    }

    /// 素材パスに対応するクリップへ解析 JSON への参照を付ける。既に持つクリップは変えない。
    pub fn attach_analysis_ref_for_source_path(
        &mut self,
        source_path: &str,
        analysis_path: &str,
    ) -> usize {
        if analysis_path.trim().is_empty() {
            return 0;
        }
        fn normalize_media_path(path: &str) -> String {
            let path = path.replace('\\', "/");
            path.strip_prefix("//?/")
                .unwrap_or(&path)
                .to_ascii_lowercase()
        }
        let wanted = normalize_media_path(source_path);
        let source_ids: HashSet<String> = self
            .edit
            .sources
            .iter()
            .filter(|source| normalize_media_path(&source.path) == wanted)
            .map(|source| source.id.clone())
            .collect();
        if source_ids.is_empty() {
            return 0;
        }
        let count = self
            .video_clips()
            .iter()
            .filter(|clip| source_ids.contains(&clip.source_id) && clip.analysis_ref.is_none())
            .count();
        if count == 0 {
            return 0;
        }
        self.record_undo();
        let path = analysis_path.replace('\\', "/");
        for clip in self.video_clips_mut() {
            if source_ids.contains(&clip.source_id) && clip.analysis_ref.is_none() {
                clip.analysis_ref = Some(AnalysisRef { path: path.clone() });
            }
        }
        self.after_edit_restore();
        count
    }

    pub fn effective_fps_at(&self, clip_index: usize, local_output: f64) -> Option<f64> {
        let clip = self.video_clips().get(clip_index)?;
        let source = self.source_of(clip_index)?;
        Some(source.fps * clip.time_map.speed_at(local_output))
    }

    pub fn output_fps(&self) -> f64 {
        self.edit.project.output.fps.fps()
    }

    pub fn low_fps_at(&self, clip_index: usize, local_output: f64) -> bool {
        self.effective_fps_at(clip_index, local_output)
            .is_some_and(|fps| fps < self.output_fps() * 0.5)
    }
}

fn effect_time(effect: &Effect) -> f64 {
    let Effect::Impact { at, .. } = effect;
    at.seconds()
}

fn split_effects(effects: &[Effect], split: f64) -> (Vec<Effect>, Vec<Effect>) {
    let mut first = Vec::new();
    let mut second = Vec::new();
    for effect in effects {
        let at = effect_time(effect);
        if at < split - 1e-7 {
            first.push(effect.clone());
        } else {
            let mut shifted = effect.clone();
            let Effect::Impact { at, .. } = &mut shifted;
            *at = rational((at.seconds() - split).max(0.0));
            second.push(shifted);
        }
    }
    (first, second)
}

pub fn marker_deviation_ms(time: f64, references: &[f64]) -> Option<f64> {
    references
        .iter()
        .map(|reference| (time - reference) * 1000.0)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

pub fn marker_deviation_level(deviation_ms: f64, output_fps: f64) -> MarkerDeviationLevel {
    let frame_ms = 1000.0 / output_fps.max(1.0);
    let abs = deviation_ms.abs();
    if abs <= frame_ms * 2.0 + 1e-6 {
        MarkerDeviationLevel::Green
    } else if abs <= frame_ms * 4.0 + 1e-6 {
        MarkerDeviationLevel::Yellow
    } else {
        MarkerDeviationLevel::Red
    }
}

pub fn onset_candidates(peaks: &[f32], duration_seconds: f64) -> Vec<f64> {
    if peaks.len() < 3 || duration_seconds <= 0.0 {
        return Vec::new();
    }
    let mean = peaks.iter().copied().sum::<f32>() / peaks.len() as f32;
    let threshold = (mean * 1.35).max(0.16);
    let bucket_seconds = duration_seconds / peaks.len() as f64;
    let minimum_separation = 0.08_f64;
    let mut out: Vec<f64> = Vec::new();
    for i in 1..peaks.len() - 1 {
        let peak = peaks[i];
        if peak < threshold || peak <= peaks[i - 1] || peak < peaks[i + 1] {
            continue;
        }
        let time = (i as f64 + 0.5) * bucket_seconds;
        if out
            .last()
            .is_some_and(|last| time - *last < minimum_separation)
        {
            continue;
        }
        out.push(time);
    }
    out
}

fn sort_time_keys(map: &mut TimeMap) {
    map.keyframes
        .sort_by(|a, b| a.t.seconds().total_cmp(&b.t.seconds()));
}

fn clip_index_key_pos(clip: &Clip, t: f64) -> Option<usize> {
    let curve_t = clip.time_map.curve_time_for_output(t);
    clip.time_map
        .keyframes
        .iter()
        .position(|k| (k.t.seconds() - curve_t).abs() < 0.006)
}

fn next_number<'a>(ids: impl Iterator<Item = &'a str>, prefix: &str) -> u32 {
    ids.filter_map(|id| id.strip_prefix(prefix)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

fn write_json_atomically(path: &Path, json: &[u8]) -> std::io::Result<()> {
    let (tmp, mut file) = create_exclusive_temp(path)?;
    let write_result = (|| {
        file.write_all(json)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = replace_file_overwrite(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn create_exclusive_temp(path: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "editlist.json".into());
    for _ in 0..100 {
        let tmp = path.with_file_name(format!(
            "{name}.{}.{}.tmp",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "排他的な一時ファイル名を作れません",
    ))
}

#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn replace_file_overwrite(source: &Path, destination: &Path) -> std::io::Result<()> {
    const MOVE_RETRY_ATTEMPTS: u32 = 5;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;

    for attempt in 1..=MOVE_RETRY_ATTEMPTS {
        match replace_file_overwrite_once(source, destination) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                ) && attempt < MOVE_RETRY_ATTEMPTS =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10 * attempt as u64));
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

#[cfg(windows)]
fn replace_file_overwrite_once(source: &Path, destination: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, ReplaceFileW};

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 0x0000_0002;
    let source_wide = wide_path(source);
    let destination_wide = wide_path(destination);
    let ok = if destination.exists() {
        unsafe {
            ReplaceFileW(
                destination_wide.as_ptr(),
                source_wide.as_ptr(),
                std::ptr::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        }
    } else {
        unsafe {
            MoveFileExW(
                source_wide.as_ptr(),
                destination_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING,
            )
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file_overwrite(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(source, destination)
}

pub fn format_time(seconds: f64, millis: bool) -> String {
    let seconds = seconds.max(0.0);
    let minutes = (seconds / 60.0).floor() as u64;
    let rest = seconds - minutes as f64 * 60.0;
    if millis {
        format!("{minutes}:{rest:06.3}")
    } else {
        format!("{minutes}:{:02}", rest.floor() as u64)
    }
}
