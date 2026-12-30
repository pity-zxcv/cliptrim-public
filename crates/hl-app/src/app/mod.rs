//! GPUI の画面と入力。編集操作はすべて [`crate::model::EditorModel`] へ送り、
//! ここは描画・ファイル dialog・裏仕事（probe/波形/preview/render）の接着だけを持つ。

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::frame::{h_flex, v_flex};
use crate::kill_review::{
    KILL_CLUSTER_GAP_SECONDS, KILL_REVIEW_TIME_TOLERANCE_SECONDS, KillReviewStatus,
    KillReviewStore, MANUAL_KILL_KIND, contiguous_cluster,
};
use gpui_kit::*;
use hl_analysis::{AnalysisDocument, AnalyzeOptions};
use hl_editlist::{
    AudioPolicy, AutoDraftPlan, Ease, EncoderKind, EncoderQuality, HighlightStyleLibrary,
    KillGrade, MarkerKind, PunchKind, builtin_style_library, load_style_library,
    save_style_library,
};
use hl_render::preview_playback::PlaybackPreviewQuality;
use hl_render::render::{
    RenderOptions, RenderReport, RenderStage, render_typed_editlist_with_progress,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::analysis::{self as media_analysis, CachedAnalysis};
use crate::media::{self, WaveformPeaks};
use crate::media_key::{
    media_key_for_path, media_key_for_text, normalized_path_text, resolve_media_path,
};
use crate::model::{
    ClipEdge, DragUndoRecorder, EditorModel, LutTarget, SourceMeta, format_time,
    marker_deviation_level, marker_deviation_ms,
};
use crate::theme::{self, Palette};
use crate::ui::{
    self, AUDIO_H, AUDIO_Y, AnalysisPointKind, AnalysisPointPaint, AudioTrackPaint, BEAT_H, BEAT_Y,
    BGM_H, BGM_Y, CLIP_H, CLIP_Y, ImpactPaint, KILL_H, KILL_Y, MarkerPaint, PreviewScrubPaint,
    SpeedKeyPaint, SpeedPaint, TimelineClipPaint, TimelinePaint,
};

mod analysis;
mod export;
mod media_state;
mod playback;
mod preview;
mod project;
mod runtime;
mod scan;
mod thumbnails;
mod view;

use crate::preview_audio::{AudioClockAnchor, PlaybackSyncControl};
use crate::startup::StartupPerf;
use analysis::{AnalysisJob, AnalysisQueue};
use export::{
    ExportFormatChoice, ExportJobPlan, ExportPreflight, PreflightSeverity,
    build_export_preflight_multi, export_button_enabled, plan_export_jobs,
};
pub use playback::measure_preview_av_sync;
use playback::{
    PlaybackFrameRing, PlaybackWorkerParams, ScanoutSyncDispatcher, playback_worker,
    reset_present_sync_log,
};
use preview::{PreviewKey, PreviewQueue, WaveformJobState};
use project::PendingProjectAction;

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub dark: Option<bool>,
    pub glass: Option<bool>,
    pub background: bool,
    pub size: (f32, f32),
    pub pos: Option<(f32, f32)>,
    pub editlist: Option<PathBuf>,
    pub dir: Option<PathBuf>,
    pub demo: bool,
    pub seek: Option<f64>,
    pub play: bool,
    pub select_clip: Option<usize>,
    pub panel: Option<String>,
    pub auto_export: Option<PathBuf>,
    pub startup_report: Option<PathBuf>,
    pub main_ms_since_process: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelTab {
    Analysis,
    Audio,
    Markers,
    Effects,
    Settings,
}

struct AudioBedInfo {
    duration_seconds: f64,
    onsets: Vec<f64>,
}

#[derive(Clone, Debug)]
struct AnalysisEntry {
    document: AnalysisDocument,
    cache_path: PathBuf,
    from_cache: bool,
    review_store: KillReviewStore,
}

#[derive(Clone, Debug, Default)]
struct AnalysisStatus {
    queued: bool,
    active: bool,
    elapsed_seconds: f64,
    progress: f64,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AutoDraftConfirmation {
    draft_id: u64,
    project_generation: u64,
    edit_revision: u64,
}

#[derive(Clone, Debug)]
struct AutoDraftUiState {
    id: u64,
    base_project_generation: u64,
    base_edit_revision: u64,
    /// 案は不変で、修正は全体を作り直す。描画ごとの深い複製を避けるため共有する（監査 hl#10）。
    plan: Rc<AutoDraftPlan>,
    confirmation: Option<AutoDraftConfirmation>,
    /// 初回確認後に開いた一覧の表示状態。現版の確認状態（confirmation）とは
    /// 分けて持ち、修正で確認が消えても一覧とスクロール位置を保つ（監査 hl#4）。
    list_open: bool,
    previewing_generation: Option<u64>,
    preview_frame_seen: bool,
    excluded_cluster_keys: BTreeSet<String>,
    force_event_keys: BTreeSet<String>,
    style_overrides: BTreeMap<String, String>,
    hero_overrides: BTreeMap<String, String>,
    /// 直近の再生成に失敗した（全除外など）。古い案の再生・採用を止める（監査 hl#5）。
    generation_failed: bool,
}

impl AutoDraftUiState {
    fn plan(&self) -> Rc<AutoDraftPlan> {
        Rc::clone(&self.plan)
    }

    fn is_previewing(&self) -> bool {
        self.previewing_generation.is_some()
    }

    fn clip_count(&self) -> usize {
        self.plan.clips.len()
    }

    fn draft_edit(&self) -> &hl_editlist::EditList {
        &self.plan.edit
    }

    /// The style currently used by a cluster, falling back to a pending override.
    fn cluster_style(&self, cluster_key: &str) -> Option<String> {
        self.plan
            .clips
            .iter()
            .find(|clip| clip.cluster_key == cluster_key)
            .map(|clip| clip.style_id.clone())
            .or_else(|| self.style_overrides.get(cluster_key).cloned())
    }

    fn cluster_hero(&self, cluster_key: &str) -> Option<String> {
        self.plan
            .clips
            .iter()
            .find(|clip| clip.cluster_key == cluster_key)
            .map(|clip| clip.hero_event_key.clone())
    }

    /// Adopted event keys of a cluster, ordered by source time.
    fn cluster_hero_choices(&self, cluster_key: &str) -> Vec<String> {
        let mut events = self
            .plan
            .candidates
            .iter()
            .filter(|candidate| {
                candidate.cluster_key.as_deref() == Some(cluster_key)
                    && matches!(
                        candidate.status,
                        hl_editlist::AutoDraftCandidateStatus::AdoptedHero
                            | hl_editlist::AutoDraftCandidateStatus::AdoptedCluster
                    )
            })
            .collect::<Vec<_>>();
        events.sort_by(|a, b| a.source_time.total_cmp(&b.source_time));
        events
            .into_iter()
            .map(|candidate| candidate.key.clone())
            .collect()
    }

    fn style_overrides_with(
        &self,
        cluster_key: String,
        style_id: String,
    ) -> BTreeMap<String, String> {
        let mut overrides = self.style_overrides.clone();
        overrides.insert(cluster_key, style_id);
        overrides
    }

    fn style_overrides_snapshot(&self) -> BTreeMap<String, String> {
        self.style_overrides.clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        project_generation: u64,
        edit_revision: u64,
        plan: AutoDraftPlan,
        excluded_cluster_keys: BTreeSet<String>,
        force_event_keys: BTreeSet<String>,
        style_overrides: BTreeMap<String, String>,
        hero_overrides: BTreeMap<String, String>,
    ) -> Self {
        Self {
            id,
            base_project_generation: project_generation,
            base_edit_revision: edit_revision,
            plan: Rc::new(plan),
            confirmation: None,
            list_open: false,
            previewing_generation: None,
            preview_frame_seen: false,
            excluded_cluster_keys,
            force_event_keys,
            style_overrides,
            hero_overrides,
            generation_failed: false,
        }
    }

    fn note_generation_failed(&mut self) {
        self.generation_failed = true;
    }

    fn generation_failed(&self) -> bool {
        self.generation_failed
    }

    fn begin_preview(&mut self, playback_generation: u64) {
        self.confirmation = None;
        self.previewing_generation = Some(playback_generation);
        self.preview_frame_seen = false;
    }

    fn cancel_preview(&mut self) {
        self.previewing_generation = None;
        self.preview_frame_seen = false;
    }

    fn note_preview_frame(&mut self, playback_generation: u64) {
        if self.previewing_generation == Some(playback_generation) {
            self.preview_frame_seen = true;
        }
    }

    fn finish_preview(
        &mut self,
        playback_generation: u64,
        completed: bool,
        succeeded: bool,
    ) -> bool {
        if self.previewing_generation != Some(playback_generation) {
            return false;
        }
        self.previewing_generation = None;
        if !(completed && succeeded && self.preview_frame_seen) {
            return false;
        }
        self.confirmation = Some(AutoDraftConfirmation {
            draft_id: self.id,
            project_generation: self.base_project_generation,
            edit_revision: self.base_edit_revision,
        });
        self.list_open = true;
        true
    }

    fn matches_edit_generation(&self, project_generation: u64, edit_revision: u64) -> bool {
        self.base_project_generation == project_generation
            && self.base_edit_revision == edit_revision
    }

    fn previewed_for(&self, project_generation: u64, edit_revision: u64) -> bool {
        self.confirmation.is_some_and(|confirmation| {
            confirmation.draft_id == self.id
                && confirmation.project_generation == project_generation
                && confirmation.edit_revision == edit_revision
        })
    }

    fn list_open(&self) -> bool {
        self.list_open
    }

    fn open_list(&mut self) {
        self.list_open = true;
    }

    fn replace_mods(
        &mut self,
        excluded_cluster_keys: BTreeSet<String>,
        force_event_keys: BTreeSet<String>,
        style_overrides: BTreeMap<String, String>,
        hero_overrides: BTreeMap<String, String>,
    ) {
        self.excluded_cluster_keys = excluded_cluster_keys;
        self.force_event_keys = force_event_keys;
        self.style_overrides = style_overrides;
        self.hero_overrides = hero_overrides;
        self.confirmation = None;
        self.cancel_preview();
    }
}

#[derive(Clone, Debug)]
struct AnalysisSuccess {
    document: AnalysisDocument,
    cache_path: PathBuf,
    from_cache: bool,
    review_store: KillReviewStore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KillCandidateFilter {
    All,
    OwnOnly,
    Unreviewed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum NumericInputTarget {
    AudioStart(usize),
}

#[derive(Clone, Debug)]
struct NumericInput {
    target: NumericInputTarget,
    text: String,
}

#[derive(Clone, Debug)]
struct KillCandidateRow {
    source_index: usize,
    source_key: String,
    /// 素材内で一意の安定キー（種別・検出レーン・検出時刻）。確認メタと
    /// 下書きで共有し、同時刻の別候補と衝突しない（監査 hl#19）。
    stable_key: String,
    source_time: f64,
    identity_time: f64,
    kind: String,
    confidence: f64,
    sort_weight: f64,
    own: bool,
    cluster_size: usize,
    clip_index: Option<usize>,
    output_time: Option<f64>,
    status: KillReviewStatus,
    manual: bool,
    evidence_path: Option<String>,
    contact_strip_path: Option<String>,
}

enum WorkEvent {
    ExternalWatchTick,
    ScanInventory {
        generation: u64,
        remaining: Vec<PathBuf>,
    },
    ScanBatchDone {
        generation: u64,
    },
    Probe {
        project_generation: u64,
        generation: Option<u64>,
        result: Result<SourceMeta, String>,
    },
    Waveform {
        key: String,
        chunk: usize,
        job_id: u64,
        peaks: Option<Vec<f32>>,
    },
    AudioBed {
        key: String,
        job_id: u64,
        duration_seconds: Option<f64>,
    },
    AnalysisStarted {
        key: String,
    },
    AnalysisProgress {
        key: String,
        elapsed_seconds: f64,
        progress: f64,
    },
    AnalysisDone {
        key: String,
        result: Result<Box<AnalysisSuccess>, String>,
    },
    Thumbnail {
        key: String,
        result: Result<hl_analysis::TimedRgbFrame, String>,
    },
    Preview {
        key: PreviewKey,
        generation: u64,
        result: Result<hl_render::render::PreviewFrame, String>,
    },
    PlaybackRingReady {
        generation: u64,
    },
    PlaybackAudio {
        generation: u64,
        result: Result<(), String>,
    },
    PlaybackFinished {
        generation: u64,
        error: Option<String>,
        completed: bool,
    },
    ExportJobStarted {
        job_index: usize,
        label: String,
    },
    ExportProgress {
        job_index: usize,
        done: usize,
    },
    ExportStage {
        stage: RenderStage,
    },
    ExportDone {
        outcomes: Vec<ExportJobOutcome>,
    },
}

#[derive(Clone, Debug)]
struct ExportJobOutcome {
    label: String,
    result: Result<RenderReport, String>,
}

#[derive(Clone, Copy)]
pub(super) struct PresentSyncMeasurement {
    timeline_frame: usize,
    output_time: f64,
    output_fps: f64,
    emitted_qpc_ticks: u64,
    audio_clock: AudioClockAnchor,
}

#[derive(Clone, Debug)]
enum Drag {
    SeekTimeline,
    ScrollTimeline {
        grab_offset: f64,
    },
    Trim {
        index: usize,
        edge: ClipEdge,
        last_t: f64,
    },
    MoveClip {
        index: usize,
        moved: bool,
    },
    SpeedKey {
        clip: usize,
        key: usize,
    },
    MoveAudio {
        index: usize,
        grab_offset: f64,
    },
    TrimAudio {
        index: usize,
        edge: ClipEdge,
        last_t: f64,
        effective_duration: f64,
    },
    MoveMarkers {
        last_t: f64,
    },
    LutIntensity {
        target: LutTarget,
    },
}

struct ExportState {
    /// 開始時点のプロジェクト世代。再試行は同じ世代でのみ有効にする
    /// （監査 hl#6。別プロジェクトを開いたあとの再試行を切り離す）。
    project_generation: u64,
    done: usize,
    total: usize,
    frame_counts: Vec<usize>,
    status: String,
    running: bool,
    stage: Option<RenderStage>,
    job_index: usize,
    job_count: usize,
    job_label: String,
    attempt_jobs: Vec<ExportJobPlan>,
    retry_jobs: Vec<ExportJobPlan>,
}

struct PendingExport {
    output: PathBuf,
    choice: ExportFormatChoice,
    jobs: Vec<ExportJobPlan>,
    preflight: ExportPreflight,
    /// 確認内容を組んだ時点のプロジェクト世代と編集版。編集が変われば
    /// 確認内容を組み直す（監査 hl#6）。
    project_generation: u64,
    edit_revision: u64,
}

#[derive(Clone, Debug)]
pub struct PlaybackAudition {
    pub source_key: String,
    pub source_time: f64,
    pub output_start: f64,
    pub output_end: f64,
    pub source_start: f64,
    pub source_end: f64,
}

impl PlaybackAudition {
    pub fn source_time_at_output(&self, output_time: f64) -> Option<f64> {
        if self.source_end - self.source_start < 0.001 {
            return None;
        }
        if !(self.output_start..=self.output_end).contains(&output_time) {
            return None;
        }
        let source = self.source_start + (output_time - self.output_start);
        (source <= self.source_end + 0.001)
            .then(|| source.clamp(self.source_start, self.source_end))
    }
}

pub struct HlAppView {
    model: EditorModel,
    pal: Palette,
    glass: bool,
    ambient: crate::background::Ambient,
    focus: FocusHandle,
    opts: Options,
    bin: Vec<SourceMeta>,
    selected_bin: Option<usize>,
    scanning: bool,
    scan_generation: u64,
    scan_pending: Vec<PathBuf>,
    notice: String,
    waveforms: HashMap<String, WaveformPeaks>,
    waveform_jobs: HashMap<String, WaveformJobState>,
    audio_beds: HashMap<String, AudioBedInfo>,
    thumbnails: HashMap<String, Arc<RenderImage>>,
    thumbnail_jobs: std::collections::HashSet<String>,
    thumbnail_failed: std::collections::HashSet<String>,
    media_keys: HashMap<String, String>,
    audio_bed_pending: HashMap<String, u64>,
    next_audio_bed_job: u64,
    analysis: HashMap<String, AnalysisEntry>,
    analysis_status: HashMap<String, AnalysisStatus>,
    analysis_queue: AnalysisQueue,
    analysis_active_key: Option<String>,
    auto_draft: Option<AutoDraftUiState>,
    next_auto_draft_id: u64,
    selected_kill: Option<KillCandidateRow>,
    kill_pad_before: f64,
    kill_pad_after: f64,
    show_rejected_kills: bool,
    kill_filter: KillCandidateFilter,
    kill_scroll: ScrollHandle,
    marker_lane_expanded: bool,
    numeric_input: Option<NumericInput>,
    preview_img: Option<Arc<RenderImage>>,
    preview_key: Option<PreviewKey>,
    preview_queue: PreviewQueue,
    project_generation: u64,
    preview_error: Option<String>,
    player_img: Option<Arc<RenderImage>>,
    player_img_pts: Option<f64>,
    retired_images: Vec<Arc<RenderImage>>,
    playing: bool,
    playback_stop: Option<Arc<AtomicBool>>,
    playback_generation: u64,
    playback_ring_generation: u64,
    playback_fast: bool,
    playback_prefetch: bool,
    playback_fps: f64,
    playback_skipped_frames: usize,
    playback_audition: Option<PlaybackAudition>,
    playback_output_position: Option<f64>,
    playback_ring: Arc<PlaybackFrameRing>,
    scanout_sync: ScanoutSyncDispatcher,
    window_hwnd: Option<isize>,
    playback_sync_control: Arc<PlaybackSyncControl>,
    playback_started_at: Option<Instant>,
    playback_error: Option<String>,
    playback_audio_error: Option<String>,
    export: Option<ExportState>,
    pending_export: Option<PendingExport>,
    drag: Option<Drag>,
    drag_undo: DragUndoRecorder,
    unsaved_prompt_active: bool,
    external_change_notified: bool,
    speed_focus: bool,
    selected_speed_key: Option<usize>,
    panel_tab: PanelTab,
    marker_kind: MarkerKind,
    selected_impact: Option<(usize, usize)>,
    selected_ducking: usize,
    style_library: HighlightStyleLibrary,
    style_path: Option<PathBuf>,
    style_grade: KillGrade,
    clip_lut_bounds: Rc<Cell<Bounds<Pixels>>>,
    project_lut_bounds: Rc<Cell<Bounds<Pixels>>>,
    tl_bounds: Rc<Cell<Bounds<Pixels>>>,
    preview_scrub_bounds: Rc<Cell<Bounds<Pixels>>>,
    speed_bounds: Rc<Cell<Bounds<Pixels>>>,
    preview_generation: u64,
    wake_tx: async_channel::Sender<WorkEvent>,
    startup: Rc<std::cell::RefCell<StartupPerf>>,
    _tasks: Vec<Task<()>>,
}

fn export_stage_label(stage: Option<RenderStage>) -> &'static str {
    match stage {
        Some(RenderStage::Preparation) | None => "準備",
        Some(RenderStage::Synthesis) => "合成",
        Some(RenderStage::Encoding) => "エンコード",
        Some(RenderStage::Mux) => "mux",
        Some(RenderStage::Validation) => "検査",
    }
}

fn failed_export_retry_jobs(
    attempt_jobs: &[ExportJobPlan],
    outcomes: &[ExportJobOutcome],
) -> Vec<ExportJobPlan> {
    outcomes
        .iter()
        .filter(|outcome| outcome.result.is_err())
        .filter_map(|outcome| {
            attempt_jobs
                .iter()
                .find(|job| job.label == outcome.label)
                .cloned()
        })
        .collect()
}

fn export_outcome_summary(outcomes: &[ExportJobOutcome]) -> String {
    let reports = outcomes
        .iter()
        .filter_map(|outcome| outcome.result.as_ref().ok())
        .collect::<Vec<_>>();
    let failures = outcomes
        .iter()
        .filter_map(|outcome| {
            outcome
                .result
                .as_ref()
                .err()
                .map(|error| format!("{}・{}", outcome.label, error))
        })
        .collect::<Vec<_>>();
    if reports.is_empty() {
        return format!("書き出し失敗・{}", failures.join(" / "));
    }
    let success_text = export_completion_texts(
        &reports
            .iter()
            .map(|report| (*report).clone())
            .collect::<Vec<_>>(),
    );
    if failures.is_empty() {
        success_text
    } else {
        format!(
            "{}・失敗 {} 件・{}",
            success_text,
            failures.len(),
            failures.join(" / ")
        )
    }
}

fn export_completion_texts(reports: &[RenderReport]) -> String {
    if reports.len() == 1 {
        return export_completion_text(&reports[0]);
    }
    let paths = reports
        .iter()
        .map(|report| report.output_path.as_str())
        .collect::<Vec<_>>()
        .join(" / ");
    format!("書き出し完了・{} 件・{}", reports.len(), paths)
}

fn export_completion_text(report: &RenderReport) -> String {
    let fallback = report
        .warnings
        .iter()
        .filter(|warning| {
            warning.contains("fell back")
                || warning.contains("fallback")
                || warning.contains("initialization failed")
                || warning.contains("skipped")
        })
        .cloned()
        .collect::<Vec<_>>()
        .join(" / ");
    let fallback = if fallback.is_empty() {
        String::new()
    } else {
        format!("・fallback: {fallback}")
    };
    format!(
        "書き出し完了・{}・{} フレーム・{:.1} 秒・{:.2}x・経路 {}{}",
        report.output_path,
        report.frames,
        report.output_duration_seconds,
        report.realtime_multiplier,
        report.encoder_name,
        fallback
    )
}

fn preview_render_image(frame: hl_render::render::PreviewFrame) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn raw_hwnd(window: &Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

// ウィンドウの WindowOptions は main.rs が組み立てる（中央寄せに App 参照が要るため）。

fn make_demo_model(model: &mut EditorModel) {
    let Some(path) = media::scan_mp4s(Path::new(r"D:\obs"), 1).into_iter().next() else {
        return;
    };
    let Ok(meta) = media::probe_source(&path) else {
        return;
    };
    let source = model.add_source(meta);
    let Ok(first) = model.add_clip_from_source(source, 2.0, Some(2.0)) else {
        return;
    };
    let Ok(second) = model.add_clip_from_source(source, 8.0, Some(4.0)) else {
        return;
    };
    let _ = model.add_clip_from_source(source, 16.0, Some(2.0));
    model.add_speed_key(second, 1.0, 1.0);
    model.add_speed_key(second, 1.5, 0.1);
    model.add_speed_key(second, 2.0, 1.0);
    model.set_selected_clip(Some(second.max(first)));
    model.seek(model.clip_start_time(second) + 1.5);
}

fn resolve_path(base: &Path, path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    if p.is_absolute() { p } else { base.join(p) }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .replace('\\', "/")
        .eq_ignore_ascii_case(&b.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests;
