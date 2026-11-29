//! GPUI に依存しない編集モデル。EditList が唯一の正で、ここはその編集操作と
//! undo/redo だけを持つ。画面はこのモデルを描き、操作をここへ送る。

use crate::util::atomic_replace::replace_file_overwrite;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{
    AnalysisRef, AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, Delivery, DeliveryAspect,
    DeliveryMode, DuckingRegion, Ease, EditList, Effect, EncoderKind, EncoderQuality,
    FrameSynthesis, HighlightStyle, KillGrade, Lut, Marker, MarkerKind, OutputSettings, Project,
    PunchKind, RationalTime, SCHEMA_VERSION, ShakeParams, Source, SourceType, SpeedKeyframe,
    StyleApplication, StyleTarget, TimeMap, TimeRange, Track, TrackKind, apply_style_to_editlist,
    effect_density, rebase_editlist_paths, validate_editlist,
};

/// JSON に書く時刻の分解能（マイクロ秒）。240fps のフレーム境界を十分に正確に表せる。
pub const TIME_RATE: i64 = 1_000_000;
const MIN_CLIP_OUTPUT_SECONDS: f64 = 0.05;
const MIN_SPEED: f64 = 0.05;
const MAX_SPEED: f64 = 10.0;

pub use crate::analysis::{
    MarkerDeviationLevel, marker_deviation_level, marker_deviation_ms, onset_candidates,
};

mod audio;
mod draft;
mod editing;
mod effects;
mod events;
mod markers;
mod persistence;
mod settings;
mod speed;
mod timeline;
mod undo;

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

pub use hl_editlist::EventAlignmentResult;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    hash: u64,
}

impl FileFingerprint {
    fn of(bytes: &[u8]) -> Self {
        let mut hash = 0xcbf29ce484222325u64;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        Self {
            len: bytes.len() as u64,
            hash,
        }
    }

    fn read(path: &Path) -> Option<Self> {
        std::fs::read(path).ok().map(|bytes| Self::of(&bytes))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified_nanos: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileWatchState {
    Present(FileStamp),
    Missing,
}

impl FileWatchState {
    fn read(path: &Path) -> Self {
        let Ok(metadata) = std::fs::metadata(path) else {
            return Self::Missing;
        };
        let modified_nanos = metadata
            .modified()
            .map(system_time_nanos)
            .unwrap_or(i128::MIN);
        Self::Present(FileStamp {
            len: metadata.len(),
            modified_nanos,
        })
    }
}

fn system_time_nanos(time: std::time::SystemTime) -> i128 {
    const NANOS_PER_SECOND: i128 = 1_000_000_000;
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as i128 * NANOS_PER_SECOND + i128::from(duration.subsec_nanos())
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as i128 * NANOS_PER_SECOND + i128::from(duration.subsec_nanos()))
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ExternalChangeCheck {
    changed: bool,
    read_contents: bool,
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
    file_fingerprint: Option<FileFingerprint>,
    file_watch_state: Cell<Option<FileWatchState>>,
    external_file_changed: Cell<bool>,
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

    pub fn source_id(&self, index: usize) -> Option<&str> {
        self.edit.sources.get(index).map(|s| s.id.as_str())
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

    pub fn scroll_view_to(&mut self, start: f64) {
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
