//! GPUI の画面と入力。編集操作はすべて [`crate::model::EditorModel`] へ送り、
//! ここは描画・ファイル dialog・裏仕事（probe/波形/preview/render）の接着だけを持つ。

use std::cell::Cell;
use std::collections::HashMap;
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
use hl_editlist::{AudioPolicy, Ease, EncoderKind, MarkerKind, PunchKind};
use hl_render::preview_playback::PlaybackPreviewQuality;
use hl_render::render::{
    RenderOptions, RenderReport, RenderStage, render_preview_frame,
    render_typed_editlist_with_progress,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::analysis::{self, CachedAnalysis};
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
    self, ANALYSIS_H, ANALYSIS_Y, AUDIO_H, AUDIO_Y, AnalysisPointKind, AnalysisPointPaint,
    AudioTrackPaint, CLIP_H, CLIP_Y, ImpactPaint, MARKER_H, MARKER_Y, MarkerPaint, SCROLL_Y,
    SPEED_H, SpeedKeyPaint, SpeedPaint, TIMELINE_H, TimelineClipPaint, TimelinePaint,
};

mod analysis_ops;
mod analysis_queue;
mod av_sync;
mod export_ops;
mod export_preflight;
mod panels;
mod playback;
mod playback_ring;
mod preview_ops;
mod preview_queue;
mod project_ops;

pub(super) use project_ops::PendingProjectAction;
mod scan;
mod view;
mod waveform_job;

use crate::preview_audio::{AudioClockAnchor, PlaybackSyncControl};
use crate::startup::StartupPerf;
use analysis_queue::{AnalysisJob, AnalysisQueue};
pub use av_sync::measure_preview_av_sync;
use av_sync::reset_present_sync_log;
use export_preflight::{ExportPreflight, PreflightSeverity, build_export_preflight};
use playback::{PlaybackWorkerParams, playback_worker};
use playback_ring::PlaybackFrameRing;
use preview_queue::{PreviewKey, PreviewQueue};
use waveform_job::WaveformJobState;

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub dark: Option<bool>,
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
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct AnalysisSuccess {
    document: AnalysisDocument,
    cache_path: PathBuf,
    from_cache: bool,
    review_store: KillReviewStore,
}

#[derive(Clone, Debug)]
struct KillCandidateRow {
    source_index: usize,
    source_key: String,
    source_time: f64,
    kind: String,
    confidence: f64,
    clip_index: Option<usize>,
    output_time: Option<f64>,
    status: KillReviewStatus,
    manual: bool,
}

enum WorkEvent {
    ScanInventory {
        generation: u64,
        remaining: Vec<PathBuf>,
    },
    ScanBatchDone {
        generation: u64,
    },
    Probe {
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
    },
    AnalysisDone {
        key: String,
        result: Result<Box<AnalysisSuccess>, String>,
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
    },
    ExportProgress {
        done: usize,
        total: usize,
    },
    ExportStage {
        stage: RenderStage,
    },
    ExportDone {
        result: Result<Box<RenderReport>, String>,
    },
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
    done: usize,
    total: usize,
    status: String,
    running: bool,
    stage: Option<RenderStage>,
}

struct PendingExport {
    output: PathBuf,
    preflight: ExportPreflight,
}

pub struct HlAppView {
    model: EditorModel,
    pal: Palette,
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
    media_keys: HashMap<String, String>,
    audio_bed_pending: HashMap<String, u64>,
    next_audio_bed_job: u64,
    analysis: HashMap<String, AnalysisEntry>,
    analysis_status: HashMap<String, AnalysisStatus>,
    analysis_queue: AnalysisQueue,
    analysis_active_key: Option<String>,
    selected_kill: Option<KillCandidateRow>,
    kill_pad_before: f64,
    kill_pad_after: f64,
    show_rejected_kills: bool,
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
    playback_audition: Option<(String, f64)>,
    playback_ring: Arc<PlaybackFrameRing>,
    scanout_sync: av_sync::ScanoutSyncDispatcher,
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
    speed_focus: bool,
    selected_speed_key: Option<usize>,
    panel_tab: PanelTab,
    marker_kind: MarkerKind,
    selected_impact: Option<(usize, usize)>,
    selected_ducking: usize,
    clip_lut_bounds: Rc<Cell<Bounds<Pixels>>>,
    project_lut_bounds: Rc<Cell<Bounds<Pixels>>>,
    tl_bounds: Rc<Cell<Bounds<Pixels>>>,
    speed_bounds: Rc<Cell<Bounds<Pixels>>>,
    preview_generation: u64,
    wake_tx: async_channel::Sender<WorkEvent>,
    startup: Rc<std::cell::RefCell<StartupPerf>>,
    _tasks: Vec<Task<()>>,
}

impl HlAppView {
    pub fn new(opts: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pal = match opts.dark {
            Some(true) => Palette::dark(),
            Some(false) => Palette::light(),
            None => Palette::for_appearance(window.appearance()),
        };
        let mut model = if let Some(path) = &opts.editlist {
            EditorModel::open(path).unwrap_or_else(|e| {
                eprintln!("hl-app: EditList を開けません: {e:#}");
                EditorModel::new()
            })
        } else {
            EditorModel::new()
        };
        if opts.demo && model.video_clips().is_empty() {
            make_demo_model(&mut model);
        }
        if let Some(i) = opts.select_clip
            && i < model.video_clips().len()
        {
            model.set_selected_clip(Some(i));
        }
        if let Some(t) = opts.seek {
            model.seek(t);
        }
        model.fit_view();
        if !model.audio_tracks().is_empty() {
            model.set_selected_audio_track(Some(0));
        }
        if !model.markers().is_empty() {
            model.select_marker(0, false);
        }
        let initial_impact = model.selected_clip().and_then(|clip| {
            model
                .video_clips()
                .get(clip)
                .filter(|clip| !clip.effects.is_empty())
                .map(|_| (clip, 0))
        });

        let initial_panel = match opts.panel.as_deref() {
            Some("analysis") => PanelTab::Analysis,
            Some("markers") => PanelTab::Markers,
            Some("effects") => PanelTab::Effects,
            Some("settings") => PanelTab::Settings,
            _ => PanelTab::Audio,
        };
        let (wake_tx, wake_rx) = async_channel::unbounded();
        let startup = Rc::new(std::cell::RefCell::new(StartupPerf::new(
            opts.main_ms_since_process,
            opts.startup_report.clone(),
        )));
        let mut this = Self {
            model,
            pal,
            focus: cx.focus_handle(),
            opts,
            bin: Vec::new(),
            selected_bin: None,
            scanning: false,
            scan_generation: 0,
            scan_pending: Vec::new(),
            notice: "素材を足すとここに表示します".into(),
            waveforms: HashMap::new(),
            waveform_jobs: HashMap::new(),
            audio_beds: HashMap::new(),
            media_keys: HashMap::new(),
            audio_bed_pending: HashMap::new(),
            next_audio_bed_job: 0,
            analysis: HashMap::new(),
            analysis_status: HashMap::new(),
            analysis_queue: AnalysisQueue::default(),
            analysis_active_key: None,
            selected_kill: None,
            kill_pad_before: 3.0,
            kill_pad_after: 2.0,
            show_rejected_kills: false,
            preview_img: None,
            preview_key: None,
            preview_queue: PreviewQueue::default(),
            project_generation: 1,
            preview_error: None,
            player_img: None,
            player_img_pts: None,
            retired_images: Vec::new(),
            playing: false,
            playback_stop: None,
            playback_generation: 0,
            playback_ring_generation: 0,
            playback_fast: true,
            playback_prefetch: true,
            playback_fps: 0.0,
            playback_skipped_frames: 0,
            playback_audition: None,
            playback_ring: Arc::new(PlaybackFrameRing::new()),
            scanout_sync: av_sync::ScanoutSyncDispatcher::new(),
            window_hwnd: None,
            playback_sync_control: Arc::new(PlaybackSyncControl::new()),
            playback_started_at: None,
            playback_error: None,
            playback_audio_error: None,
            export: None,
            pending_export: None,
            drag: None,
            drag_undo: DragUndoRecorder::default(),
            unsaved_prompt_active: false,
            speed_focus: false,
            selected_speed_key: None,
            panel_tab: initial_panel,
            marker_kind: MarkerKind::Downbeat,
            selected_impact: initial_impact,
            selected_ducking: 0,
            clip_lut_bounds: Rc::new(Cell::new(Bounds::default())),
            project_lut_bounds: Rc::new(Cell::new(Bounds::default())),
            tl_bounds: Rc::new(Cell::new(Bounds::default())),
            speed_bounds: Rc::new(Cell::new(Bounds::default())),
            preview_generation: 0,
            wake_tx,
            startup,
            _tasks: Vec::new(),
        };
        this.populate_bin_from_model();
        if !this.opts.background {
            this.focus.focus(window, cx);
        }
        this.start_listening(wake_rx, cx);
        for i in 0..this.model.source_count() {
            if let Some(path) = this.model.source_path(i).map(str::to_owned) {
                let duration = this
                    .model
                    .source_info(i)
                    .map(|(_, _, _, _, duration)| duration)
                    .unwrap_or(1.0);
                this.request_waveform(&path, duration);
                this.enqueue_video_analysis(&path);
            }
        }
        for i in 0..this.model.audio_tracks().len() {
            if let Some(path) = this.model.audio_tracks().get(i).map(|t| t.path.clone()) {
                this.request_audio_bed(&path);
                this.enqueue_audio_analysis(&path);
            }
        }
        if let Some(dir) = this.opts.dir.clone() {
            this.scan_folder(dir);
        }
        this.request_preview();
        if this.opts.play {
            this.toggle_play();
        }
        if let Some(out) = this.opts.auto_export.clone() {
            // --auto-export is a non-interactive regression/automation path; the
            // interactive export dialog remains behind the preflight confirmation.
            this.start_export(out);
        }
        this
    }

    fn start_listening(&mut self, rx: async_channel::Receiver<WorkEvent>, cx: &mut Context<Self>) {
        self._tasks.push(cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                if this
                    .update(cx, |v, cx| v.handle_work_event(ev, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn populate_bin_from_model(&mut self) {
        let base = self.model.base_dir();
        for i in 0..self.model.source_count() {
            if let Some((source_path, fps, width, height, duration_seconds)) =
                self.model.source_info(i)
            {
                let path = resolve_path(&base, &source_path);
                self.push_bin_unique(SourceMeta {
                    path,
                    fps,
                    width,
                    height,
                    duration_seconds,
                });
            }
        }
    }

    fn push_bin_unique(&mut self, meta: SourceMeta) -> usize {
        if let Some(i) = self.bin.iter().position(|m| same_path(&m.path, &meta.path)) {
            return i;
        }
        self.bin.push(meta);
        self.bin.len() - 1
    }

    fn scan_folder(&mut self, dir: PathBuf) {
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let generation = self.scan_generation;
        self.scanning = true;
        self.scan_pending.clear();
        self.notice = "素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let (initial, paths) = scan::split_scan_page(media::scan_mp4s(&dir, usize::MAX), 12);
            for path in initial {
                let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
                let _ = tx.send_blocking(WorkEvent::Probe {
                    generation: Some(generation),
                    result,
                });
            }
            let _ = tx.send_blocking(WorkEvent::ScanInventory {
                generation,
                remaining: paths,
            });
        });
    }

    fn load_more_scanned_media(&mut self) {
        if self.scanning || self.scan_pending.is_empty() {
            return;
        }
        let generation = self.scan_generation;
        let (page, rest) = scan::split_scan_page(std::mem::take(&mut self.scan_pending), 12);
        self.scan_pending = rest;
        self.scanning = true;
        self.notice = "追加の素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            for path in page {
                let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
                let _ = tx.send_blocking(WorkEvent::Probe {
                    generation: Some(generation),
                    result,
                });
            }
            let _ = tx.send_blocking(WorkEvent::ScanBatchDone { generation });
        });
    }

    fn select_bin(&mut self, index: usize) {
        self.selected_bin = Some(index);
        if let Some(path) = self.bin.get(index).map(|meta| meta.path.clone()) {
            self.prioritize_analysis_path(&path);
        }
    }

    fn media_token(&self, path: &str) -> String {
        normalized_path_text(&resolve_media_path(&self.model.base_dir(), path))
    }

    fn remember_media_key(&mut self, path: &str) -> String {
        let resolved = resolve_media_path(&self.model.base_dir(), path);
        let token = normalized_path_text(&resolved);
        let key = media_key_for_path(&resolved);
        self.media_keys.insert(token, key.clone());
        key
    }

    fn project_media_key(&self, path: &str) -> String {
        let token = self.media_token(path);
        self.media_keys
            .get(&token)
            .cloned()
            .unwrap_or_else(|| media_key_for_text(&self.model.base_dir(), path))
    }

    fn request_waveform(&mut self, source_path: &str, duration_seconds: f64) {
        let key = self.remember_media_key(source_path);
        self.waveforms
            .entry(key)
            .or_insert_with(|| WaveformPeaks::new(duration_seconds));
    }

    fn request_audio_bed(&mut self, track_path: &str) {
        let path = resolve_media_path(&self.model.base_dir(), track_path);
        let key = self.remember_media_key(track_path);
        if self.audio_beds.contains_key(&key) || self.audio_bed_pending.contains_key(&key) {
            return;
        }
        self.next_audio_bed_job = self.next_audio_bed_job.wrapping_add(1);
        let job_id = self.next_audio_bed_job;
        self.audio_bed_pending.insert(key.clone(), job_id);
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let duration_seconds = media::probe_audio_duration(&path);
            let _ = tx.send_blocking(WorkEvent::AudioBed {
                key,
                job_id,
                duration_seconds,
            });
        });
    }

    fn ensure_visible_waveform_chunks(&mut self, spans: &[(f64, f64)]) {
        let mut requests = Vec::new();
        let margin = self.model.view_len() * 0.25;
        let view_start = self.model.view_start() - margin;
        let view_end = self.model.view_start() + self.model.view_len() + margin;
        for (index, clip) in self.model.video_clips().iter().enumerate() {
            let Some((clip_start, duration)) = spans.get(index).copied() else {
                continue;
            };
            let clip_end = clip_start + duration;
            if clip_end < view_start || clip_start > view_end {
                continue;
            }
            let Some(source) = self.model.source_of(index) else {
                continue;
            };
            let local0 = (view_start - clip_start).clamp(0.0, duration);
            let local1 = (view_end - clip_start).clamp(0.0, duration);
            if local1 <= local0 {
                continue;
            }
            let source_start = clip.source_range.start.seconds();
            let st0 = source_start + clip.time_map.map_output_time(local0);
            let st1 = source_start + clip.time_map.map_output_time(local1);
            let (st0, st1) = if st0 <= st1 { (st0, st1) } else { (st1, st0) };
            let path = resolve_media_path(&self.model.base_dir(), &source.path);
            requests.push((self.project_media_key(&source.path), path, st0, st1));
        }
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let end = start + duration;
            if end < view_start || start > view_end {
                continue;
            }
            let local0 = (view_start - start).clamp(0.0, duration);
            let local1 = (view_end - start).clamp(0.0, duration);
            if local1 <= local0 {
                continue;
            }
            let st0 = track.source_start.seconds() + local0;
            let st1 = track.source_start.seconds() + local1;
            let path = resolve_media_path(&self.model.base_dir(), &track.path);
            requests.push((self.project_media_key(&track.path), path, st0, st1));
        }
        for (key, path, start, end) in requests {
            self.request_waveform_range(&key, path, start, end);
        }
    }

    fn request_waveform_range(
        &mut self,
        key: &str,
        path: PathBuf,
        start_seconds: f64,
        end_seconds: f64,
    ) {
        if end_seconds <= start_seconds {
            return;
        }
        let Some(waveform) = self.waveforms.get(key) else {
            return;
        };
        let first = waveform.chunk_at_time(start_seconds);
        let last = waveform.chunk_at_time((end_seconds - 1e-9).max(start_seconds));
        let priority = waveform.chunk_at_time((start_seconds + end_seconds) * 0.5);
        let missing: Vec<usize> = (first..=last)
            .filter(|chunk| !waveform.chunk_loaded(*chunk))
            .collect();
        if missing.is_empty() {
            return;
        }
        self.waveform_jobs
            .entry(key.to_string())
            .or_default()
            .queue_missing(path, priority, missing);
        self.pump_waveform_jobs(key);
    }

    fn pump_waveform_jobs(&mut self, key: &str) {
        loop {
            if !self.waveforms.contains_key(key) {
                return;
            }
            let Some((chunk, job_id)) = self
                .waveform_jobs
                .get_mut(key)
                .and_then(WaveformJobState::begin_next)
            else {
                return;
            };
            let Some(waveform) = self.waveforms.get(key) else {
                return;
            };
            let (start, end) = waveform.chunk_time_range(chunk);
            let Some(state) = self.waveform_jobs.get(key) else {
                return;
            };
            let path = state.path();
            let key_owned = key.to_string();
            let tx = self.wake_tx.clone();
            std::thread::spawn(move || {
                let peaks = media::decode_waveform_chunk(&path, start, end);
                let _ = tx.send_blocking(WorkEvent::Waveform {
                    key: key_owned,
                    chunk,
                    job_id,
                    peaks,
                });
            });
        }
    }

    fn analysis_key_for_text(&self, path: &str) -> String {
        media_key_for_text(&self.model.base_dir(), path)
    }

    fn analysis_entry_for_text(&self, path: &str) -> Option<&AnalysisEntry> {
        let key = self.analysis_key_for_text(path);
        self.analysis.get(&key)
    }

    fn probe_media_file(&mut self, path: PathBuf) {
        self.notice = "素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
            let _ = tx.send_blocking(WorkEvent::Probe {
                generation: None,
                result,
            });
        });
    }

    fn handle_work_event(&mut self, ev: WorkEvent, cx: &mut Context<Self>) {
        match ev {
            WorkEvent::ScanInventory {
                generation,
                remaining,
            } => {
                if generation != self.scan_generation {
                    return;
                }
                self.scan_pending = remaining;
                self.scanning = false;
                self.notice = if self.bin.is_empty() {
                    "mp4 が見つかりません".into()
                } else if self.scan_pending.is_empty() {
                    "素材を選んでタイムラインへ追加".into()
                } else {
                    format!(
                        "素材を選んでタイムラインへ追加・残り {} 件",
                        self.scan_pending.len()
                    )
                };
            }
            WorkEvent::ScanBatchDone { generation } => {
                if generation == self.scan_generation {
                    self.scanning = false;
                    self.notice = if self.scan_pending.is_empty() {
                        "素材を選んでタイムラインへ追加".into()
                    } else {
                        format!(
                            "素材を選んでタイムラインへ追加・残り {} 件",
                            self.scan_pending.len()
                        )
                    };
                }
            }
            WorkEvent::Probe { generation, result } => {
                if !scan::is_current_scan_event(generation, self.scan_generation) {
                    return;
                }
                match result {
                    Ok(meta) => {
                        let i = self.push_bin_unique(meta);
                        if scan::should_select_probe_result(generation, self.selected_bin.is_some())
                        {
                            self.select_bin(i);
                        }
                    }
                    Err(e) => self.notice = format!("素材を読めません: {e}"),
                }
            }
            WorkEvent::Waveform {
                key,
                chunk,
                job_id,
                peaks,
            } => {
                let current = self
                    .waveform_jobs
                    .get_mut(&key)
                    .is_some_and(|state| state.finish(chunk, job_id));
                if !current {
                    return;
                }
                if let Some(peaks) = peaks {
                    if let Some(existing) = self.waveforms.get(&key) {
                        let updated = existing.with_chunk(chunk, &peaks);
                        let onsets = self
                            .audio_beds
                            .get(&key)
                            .map(|_| media::waveform_onset_candidates(&updated));
                        self.waveforms.insert(key.clone(), updated);
                        if let (Some(info), Some(onsets)) = (self.audio_beds.get_mut(&key), onsets)
                        {
                            info.onsets = onsets;
                        }
                    }
                } else if let Some(state) = self.waveform_jobs.get_mut(&key) {
                    state.mark_failed(chunk);
                }
                self.pump_waveform_jobs(&key);
            }
            WorkEvent::AudioBed {
                key,
                job_id,
                duration_seconds,
            } => {
                if self.audio_bed_pending.get(&key) != Some(&job_id) {
                    return;
                }
                self.audio_bed_pending.remove(&key);
                if let Some(duration_seconds) = duration_seconds {
                    self.waveforms
                        .entry(key.clone())
                        .or_insert_with(|| WaveformPeaks::new(duration_seconds));
                    let onsets = self
                        .waveforms
                        .get(&key)
                        .map(media::waveform_onset_candidates)
                        .unwrap_or_default();
                    self.audio_beds.insert(
                        key,
                        AudioBedInfo {
                            duration_seconds,
                            onsets,
                        },
                    );
                }
            }
            WorkEvent::AnalysisStarted { key } => {
                let status = self.analysis_status.entry(key).or_default();
                status.queued = false;
                status.active = true;
                status.elapsed_seconds = 0.0;
            }
            WorkEvent::AnalysisProgress {
                key,
                elapsed_seconds,
            } => {
                if let Some(status) = self.analysis_status.get_mut(&key) {
                    status.elapsed_seconds = elapsed_seconds;
                }
            }
            WorkEvent::AnalysisDone { key, result } => {
                if self.analysis_active_key.as_deref() == Some(&key) {
                    self.analysis_active_key = None;
                }
                self.analysis_status.remove(&key);
                match result {
                    Ok(success) => {
                        let success = *success;
                        let events = success.document.events.len();
                        let scene_count = success
                            .document
                            .video
                            .as_ref()
                            .map(|v| v.scene_changes.len())
                            .unwrap_or(0);
                        let beat_count = success
                            .document
                            .audio
                            .as_ref()
                            .map(|a| a.beats.len())
                            .unwrap_or(0);
                        let from_cache = success.from_cache;
                        let media_path = success.document.media.path.clone();
                        let cache_path = success.cache_path.clone();
                        self.analysis.insert(
                            key,
                            AnalysisEntry {
                                document: success.document,
                                cache_path: success.cache_path,
                                from_cache: success.from_cache,
                                review_store: success.review_store,
                            },
                        );
                        if !cache_path.as_os_str().is_empty() {
                            let attached = self.model.attach_analysis_ref_for_source_path(
                                &media_path,
                                &analysis::cache_path_text(&cache_path),
                            );
                            if attached > 0 {
                                self.notice =
                                    format!("解析をクリップ {attached} 件へ関連付けました");
                            }
                        }
                        let cache = if from_cache { "・cache" } else { "" };
                        self.notice = format!(
                            "解析完了{cache}・イベント {events} 件・シーン {scene_count} 件・拍 {beat_count} 件"
                        );
                    }
                    Err(error) => {
                        self.analysis_status.insert(
                            key,
                            AnalysisStatus {
                                error: Some(error.clone()),
                                ..Default::default()
                            },
                        );
                        self.notice = format!("解析できません: {error}");
                    }
                }
            }
            WorkEvent::Preview {
                key,
                generation,
                result,
            } => {
                let success = result.is_ok();
                let next = self.preview_queue.finish(key, success);
                if generation == self.preview_generation
                    && key.project_generation == self.project_generation
                {
                    match result {
                        Ok(frame) => {
                            if let Some(buf) =
                                image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
                            {
                                let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                                if let Some(old) = self.preview_img.replace(img) {
                                    self.retired_images.push(old);
                                }
                                // 停止画が用意できたら再生フォールバック用の最終フレームは
                                // もう表示経路に無いので、CPU 側の参照と atlas entry を外す。
                                if let Some(old) = self.player_img.take() {
                                    self.retired_images.push(old);
                                }
                                self.player_img_pts = None;
                                self.preview_key = Some(key);
                                self.preview_error = None;
                            }
                        }
                        Err(e) => self.preview_error = Some(e),
                    }
                }
                if let Some(next) = next {
                    self.start_preview_job(next);
                }
            }
            WorkEvent::PlaybackRingReady { generation } => {
                if generation != self.playback_generation {
                    return;
                }
                self.playback_ring.clear_wake_pending();
                let stats = self.playback_ring.stats();
                if let Some((timeline_frame, output_time, image)) =
                    self.playback_ring.newest_image()
                {
                    if let Some(old) = self.player_img.replace(image) {
                        self.retired_images.push(old);
                    }
                    self.player_img_pts = Some(timeline_frame as f64);
                    let position = stats.selected_output_time.unwrap_or(output_time);
                    if self.playback_audition.is_none() {
                        self.model.seek(position);
                    }
                }
                self.playback_fps = stats.effective_fps;
                self.playback_skipped_frames = stats.skipped_frames;
                self.playback_error = None;
            }
            WorkEvent::PlaybackAudio { generation, result } => {
                if generation == self.playback_generation {
                    self.playback_audio_error = result.err();
                }
            }
            WorkEvent::PlaybackFinished { generation, error } => {
                // 停止操作で playback_generation が先に進んでいても、イベントが今の ring の
                // ものなら遅れて届いた最後の frame までここで外す。試聴ループの停止もこの経路。
                if generation == self.playback_ring_generation {
                    self.release_playback_ring();
                }
                if generation == self.playback_generation {
                    self.playing = false;
                    self.playback_stop = None;
                    self.playback_audition = None;
                    if let Some(error) = error {
                        self.playback_error = Some(error);
                    }
                    self.request_preview();
                }
            }
            WorkEvent::ExportProgress { done, total } => {
                if let Some(export) = &mut self.export {
                    export.done = done;
                    export.total = total;
                }
            }
            WorkEvent::ExportStage { stage } => {
                if let Some(export) = &mut self.export {
                    export.stage = Some(stage);
                }
            }
            WorkEvent::ExportDone { result } => {
                if let Some(export) = &mut self.export {
                    export.running = false;
                    export.status = match result {
                        Ok(report) => export_completion_text(&report),
                        Err(e) => format!("書き出し失敗・{e}"),
                    };
                }
            }
        }
        self.pump_analysis_queue();
        cx.notify();
    }

    fn release_playback_ring(&mut self) {
        // 停止中は先読み済みの合成画像を保持しない。最新の 1 枚だけ停止画面の
        // フォールバックとして残し、残りは次の描画で atlas から外す。
        let keep = self.player_img.clone();
        self.retired_images
            .extend(self.playback_ring.drain_all_except(keep.as_ref()));
    }

    fn start_playback_session(
        &mut self,
        edit_json: String,
        start_time: f64,
        loop_range: Option<(f64, f64)>,
        audition: Option<(String, f64)>,
    ) {
        self.playback_generation += 1;
        let generation = self.playback_generation;
        let base = self.model.base_dir();
        let quality = if self.playback_fast {
            PlaybackPreviewQuality::fast()
        } else {
            PlaybackPreviewQuality::full()
        };
        let prefetch = self.playback_prefetch;
        let stop = Arc::new(AtomicBool::new(false));
        let sync_control = Arc::new(PlaybackSyncControl::new());
        self.playback_sync_control = sync_control.clone();
        self.playback_started_at = Some(Instant::now());
        self.playback_stop = Some(stop.clone());
        self.playing = true;
        self.preview_error = None;
        self.playback_error = None;
        self.playback_audio_error = None;
        self.playback_fps = 0.0;
        self.playback_skipped_frames = 0;
        self.playback_audition = audition;
        self.playback_ring = Arc::new(PlaybackFrameRing::new());
        self.playback_ring_generation = generation;
        reset_present_sync_log();
        let ring = self.playback_ring.clone();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            playback_worker(PlaybackWorkerParams {
                edit_json,
                base,
                start_time,
                loop_range,
                quality,
                prefetch,
                generation,
                stop,
                sync_control,
                ring,
                tx,
                av_sync_log_path: None,
            });
        });
    }

    fn stop_playback(&mut self) {
        self.playing = false;
        self.playback_generation += 1;
        self.playback_started_at = None;
        self.playback_audition = None;
        if let Some(stop) = self.playback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.release_playback_ring();
    }

    fn toggle_play(&mut self) {
        if self.playing {
            self.stop_playback();
            self.request_preview();
            return;
        }
        if self.model.clip_at_time(self.model.playhead()).is_none() {
            return;
        }
        let Ok(edit_json) = self.model.editlist_json() else {
            return;
        };
        let start_time = self.model.playhead();
        self.start_playback_session(edit_json, start_time, None, None);
    }

    fn toggle_playback_quality(&mut self) {
        self.playback_fast = !self.playback_fast;
        self.restart_playback_if_needed();
    }

    fn toggle_playback_prefetch(&mut self) {
        self.playback_prefetch = !self.playback_prefetch;
        self.restart_playback_if_needed();
    }

    fn restart_playback_if_needed(&mut self) {
        let restart = self.playing;
        if restart {
            self.stop_playback();
            self.toggle_play();
        }
    }

    fn add_selected_clip(&mut self) {
        let Some(bin_index) = self.selected_bin else {
            return;
        };
        let Some(meta) = self.bin.get(bin_index).cloned() else {
            return;
        };
        let source = self.model.add_source(meta.clone());
        match self.model.add_clip_from_source(source, 0.0, None) {
            Ok(index) => {
                self.notice = "クリップを追加しました".into();
                self.model.seek(self.model.clip_start_time(index));
                self.request_waveform(&meta.path.to_string_lossy(), meta.duration_seconds);
                self.enqueue_video_analysis(&meta.path.to_string_lossy());
                self.request_preview();
            }
            Err(e) => self.notice = format!("クリップを追加できません: {e}"),
        }
    }

    fn reset_project_preview_generation(&mut self) {
        self.project_generation = self.project_generation.wrapping_add(1);
        self.preview_queue.reset_for_project();
        self.preview_key = None;
    }

    fn open_editlist(&mut self, path: PathBuf) {
        match EditorModel::open(&path) {
            Ok(model) => {
                self.model = model;
                self.media_keys.clear();
                self.populate_bin_from_model();
                for i in 0..self.model.source_count() {
                    if let Some(p) = self.model.source_path(i).map(str::to_owned) {
                        let duration = self
                            .model
                            .source_info(i)
                            .map(|(_, _, _, _, duration)| duration)
                            .unwrap_or(1.0);
                        self.request_waveform(&p, duration);
                        self.enqueue_video_analysis(&p);
                    }
                }
                let beds: Vec<String> = self
                    .model
                    .audio_tracks()
                    .iter()
                    .map(|track| track.path.clone())
                    .collect();
                for path in beds {
                    self.request_audio_bed(&path);
                    self.enqueue_audio_analysis(&path);
                }
                self.reset_project_preview_generation();
                self.stop_playback();
                self.notice = "EditList を開きました".into();
                self.request_preview();
            }
            Err(e) => self.notice = format!("EditList を開けません: {e:#}"),
        }
    }

    fn save_current(&mut self, cx: &mut Context<Self>) {
        if self.model.file_path().is_none() {
            self.save_dialog(cx);
            return;
        }
        match self.model.save() {
            Ok(()) => self.notice = "保存しました".into(),
            Err(e) => self.notice = format!("保存できません: {e:#}"),
        }
    }

    fn open_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("EditList を開く".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.open_editlist(path);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = self.suggested_save_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("editlist.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("json");
            }
            let _ = this.update(cx, |v, cx| {
                match v.model.save_to(&path) {
                    Ok(()) => v.notice = "保存しました".into(),
                    Err(e) => v.notice = format!("保存できません: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = self.model.base_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("highlight.mp4"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("mp4");
            }
            let _ = this.update(cx, |v, cx| {
                v.prepare_export(path);
                cx.notify();
            });
        })
        .detach();
    }

    fn folder_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("素材のフォルダーを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.scan_folder(dir);
                cx.notify();
            });
        })
        .detach();
    }

    fn media_file_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("素材ファイルを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.probe_media_file(path);
                cx.notify();
            });
        })
        .detach();
    }

    fn audio_file_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("音声ファイルを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                let text = path.to_string_lossy().replace('\\', "/");
                let index = v.model.add_audio_track(&text, v.model.playhead());
                v.model.set_selected_audio_track(Some(index));
                v.request_audio_bed(&text);
                v.enqueue_audio_analysis(&text);
                v.notice = "音声トラックを追加しました".into();
                cx.notify();
            });
        })
        .detach();
    }

    fn lut_file_dialog(&mut self, target: LutTarget, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(".cube LUT を選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                let text = path.to_string_lossy().replace('\\', "/");
                if v.model.set_lut_path(target, &text) {
                    v.notice = "LUT を設定しました".into();
                    v.request_preview();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn timeline_time_at(&self, x: f32) -> f64 {
        let b = self.tl_bounds.get();
        let w = f32::from(b.size.width).max(1.0) as f64;
        self.model.view_start() + (x as f64 / w).clamp(0.0, 1.0) * self.model.view_len()
    }

    fn x_of_timeline(&self, t: f64, w: f32) -> f32 {
        ((t - self.model.view_start()) / self.model.view_len() * w as f64) as f32
    }

    fn hit_clip(&self, x: f32, y: f32, w: f32) -> Option<(usize, bool, bool)> {
        if !(CLIP_Y..CLIP_Y + CLIP_H).contains(&y) {
            return None;
        }
        let spans = self.model.clip_spans();
        for (i, (start, duration)) in spans.iter().copied().enumerate() {
            let x0 = self.x_of_timeline(start, w);
            let x1 = self.x_of_timeline(start + duration, w);
            if (x - x0).abs() <= 6.0 {
                return Some((i, true, false));
            }
            if (x - x1).abs() <= 6.0 {
                return Some((i, false, true));
            }
            if x > x0 && x < x1 {
                return Some((i, false, false));
            }
        }
        None
    }

    pub(super) fn audio_effective_duration(&self, track_index: usize) -> f64 {
        let Some(track) = self.model.audio_tracks().get(track_index) else {
            return 0.0;
        };
        let explicit = track.duration.map(|d| d.seconds());
        let key = self.project_media_key(&track.path);
        let file_remaining = self
            .audio_beds
            .get(&key)
            .map(|info| (info.duration_seconds - track.source_start.seconds()).max(0.0));
        match (explicit, file_remaining) {
            (Some(duration), Some(file)) => duration.min(file).max(0.1),
            (Some(duration), None) => duration.max(0.1),
            (None, Some(file)) => file.max(0.1),
            (None, None) => (self.model.timeline_duration() - track.start.seconds()).max(1.0),
        }
    }

    fn hit_audio(&self, x: f32, y: f32, w: f32) -> Option<(usize, bool, bool, f64)> {
        if !(AUDIO_Y..AUDIO_Y + AUDIO_H).contains(&y) {
            return None;
        }
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let x0 = self.x_of_timeline(start, w);
            let x1 = self.x_of_timeline(start + duration, w);
            if (x - x0).abs() <= 6.0 {
                return Some((index, true, false, duration));
            }
            if (x - x1).abs() <= 6.0 {
                return Some((index, false, true, duration));
            }
            if x > x0 && x < x1 {
                return Some((index, false, false, duration));
            }
        }
        None
    }

    fn hit_marker(&self, x: f32, y: f32, w: f32) -> Option<usize> {
        if !(MARKER_Y..MARKER_Y + MARKER_H).contains(&y) {
            return None;
        }
        self.model
            .markers()
            .iter()
            .enumerate()
            .find_map(|(index, marker)| {
                let mx = self.x_of_timeline(marker.at.seconds(), w);
                ((x - mx).abs() <= 7.0).then_some(index)
            })
    }

    fn on_timeline_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let b = self.tl_bounds.get();
        let x = f32::from(ev.position.x - b.origin.x);
        let y = f32::from(ev.position.y - b.origin.y);
        let w = f32::from(b.size.width);
        let t = self.timeline_time_at(x);
        self.focus.focus(window, cx);
        self.drag_undo.begin_drag();
        self.speed_focus = false;
        self.selected_speed_key = None;
        if y >= SCROLL_Y {
            let d = self.model.timeline_duration();
            let abs = (x as f64 / w.max(1.0) as f64) * d;
            let inside = abs >= self.model.view_start()
                && abs <= self.model.view_start() + self.model.view_len();
            let grab = if inside {
                abs - self.model.view_start()
            } else {
                self.model.view_len() / 2.0
            };
            self.drag = Some(Drag::ScrollTimeline { grab_offset: grab });
            self.model.set_view_start(abs - grab);
            self.model.clamp_view();
        } else if let Some(row) = self.hit_analysis_kill(x, y, w) {
            if let Some(output) = row.output_time {
                self.stop_playback_for_seek();
                self.model.seek(output);
                self.request_preview();
            }
            if let Some(clip) = row.clip_index {
                self.model.set_selected_clip(Some(clip));
            }
            self.panel_tab = PanelTab::Analysis;
            self.selected_kill = Some(row);
        } else if let Some(marker) = self.hit_marker(x, y, w) {
            let additive = ev.modifiers.control;
            self.model.select_marker(marker, additive);
            let mut indices = self.model.selected_marker_indices();
            if indices.is_empty() {
                indices.push(marker);
            }
            self.drag = Some(Drag::MoveMarkers { last_t: t });
        } else if let Some((i, left, right, duration)) = self.hit_audio(x, y, w) {
            self.model.set_selected_audio_track(Some(i));
            self.drag = Some(if left || right {
                Drag::TrimAudio {
                    index: i,
                    edge: if left { ClipEdge::Start } else { ClipEdge::End },
                    last_t: t,
                    effective_duration: duration,
                }
            } else {
                Drag::MoveAudio {
                    index: i,
                    grab_offset: t - self.model.audio_tracks()[i].start.seconds(),
                }
            });
        } else if let Some((i, left, right)) = self.hit_clip(x, y, w) {
            self.model.set_selected_clip(Some(i));
            if left || right {
                self.drag = Some(Drag::Trim {
                    index: i,
                    edge: if left { ClipEdge::Start } else { ClipEdge::End },
                    last_t: t,
                });
            } else {
                self.drag = Some(Drag::MoveClip {
                    index: i,
                    moved: false,
                });
            }
        } else {
            self.stop_playback_for_seek();
            self.model.seek(t);
            self.drag = Some(Drag::SeekTimeline);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn stop_playback_for_seek(&mut self) {
        if self.playing {
            self.stop_playback();
        }
    }

    fn on_drag_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.clone() else {
            return;
        };
        match drag {
            Drag::SeekTimeline => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                self.model.seek(t);
            }
            Drag::ScrollTimeline { grab_offset } => {
                let b = self.tl_bounds.get();
                let w = f32::from(b.size.width).max(1.0) as f64;
                let x = f32::from(pos.x - b.origin.x) as f64;
                let abs = x / w * self.model.timeline_duration();
                self.model.set_view_start(abs - grab_offset);
                self.model.clamp_view();
            }
            Drag::Trim {
                index,
                edge,
                last_t,
            } => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                let delta = t - last_t;
                self.drag_undo.record_once(&mut self.model);
                if self
                    .model
                    .trim_clip_output_edge_no_record(index, edge, delta)
                {
                    self.drag = Some(Drag::Trim {
                        index,
                        edge,
                        last_t: t,
                    });
                    self.model.seek(match edge {
                        ClipEdge::Start => self.model.clip_start_time(index),
                        ClipEdge::End => {
                            self.model.clip_start_time(index)
                                + EditorModel::clip_output_duration(
                                    &self.model.video_clips()[index],
                                )
                        }
                    });
                }
            }
            Drag::MoveClip { index, moved } => {
                let b = self.tl_bounds.get();
                let x = f32::from(pos.x - b.origin.x);
                let mut new_index = index;
                if x < -12.0 && index > 0 {
                    new_index = index - 1;
                } else if x > f32::from(b.size.width) + 12.0
                    && index + 1 < self.model.video_clips().len()
                {
                    new_index = index + 1;
                } else {
                    // クリップの中央を越えたら左右へ 1 つ入れ替える。
                    let t = self.timeline_time_at(x);
                    let spans = self.model.clip_spans();
                    for (i, (s, d)) in spans.iter().copied().enumerate() {
                        if i == index {
                            continue;
                        }
                        let center = s + d / 2.0;
                        if i < index && t < center {
                            new_index = i;
                            break;
                        }
                        if i > index && t > center {
                            new_index = i;
                        }
                    }
                }
                if new_index != index {
                    if !moved {
                        self.drag_undo.record_once(&mut self.model);
                    }
                    if self.model.reorder_clip_no_record(index, new_index) {
                        self.drag = Some(Drag::MoveClip {
                            index: new_index,
                            moved: true,
                        });
                    }
                }
            }
            Drag::SpeedKey { clip, key } => {
                let b = self.speed_bounds.get();
                let x = f32::from(pos.x - b.origin.x);
                let y = f32::from(pos.y - b.origin.y);
                let w = f32::from(b.size.width).max(1.0) as f64;
                let h = f32::from(b.size.height);
                if let Some((_, duration)) = self.model.clip_span(clip) {
                    let t = (x as f64 / w).clamp(0.0, 1.0) * duration;
                    let speed = ui::y_to_speed(y, h);
                    self.drag_undo.record_once(&mut self.model);
                    if let Some(new_key) = self.model.move_speed_key_no_record(clip, key, t, speed)
                    {
                        self.drag = Some(Drag::SpeedKey { clip, key: new_key });
                        self.selected_speed_key = Some(new_key);
                    }
                }
            }
            Drag::MoveAudio { index, grab_offset } => {
                let b = self.tl_bounds.get();
                let x = f32::from(pos.x - b.origin.x);
                let t = self.timeline_time_at(x);
                self.drag_undo.record_once(&mut self.model);
                self.model
                    .move_audio_track_no_record(index, t - grab_offset);
            }
            Drag::TrimAudio {
                index,
                edge,
                last_t,
                effective_duration,
            } => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                self.drag_undo.record_once(&mut self.model);
                if self.model.trim_audio_track_edge_no_record(
                    index,
                    edge,
                    t - last_t,
                    effective_duration,
                ) {
                    self.drag = Some(Drag::TrimAudio {
                        index,
                        edge,
                        last_t: t,
                        effective_duration,
                    });
                }
            }
            Drag::MoveMarkers { last_t } => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                let indices = self.model.selected_marker_indices();
                self.drag_undo.record_once(&mut self.model);
                if self.model.move_markers_no_record(&indices, t - last_t) {
                    self.drag = Some(Drag::MoveMarkers { last_t: t });
                }
            }
            Drag::LutIntensity { target } => {
                let cell = match target {
                    LutTarget::Clip(_) => &self.clip_lut_bounds,
                    LutTarget::Project => &self.project_lut_bounds,
                };
                let b = cell.get();
                let x = f32::from(pos.x - b.origin.x);
                let value = (x / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0) as f64;
                self.model.set_lut_intensity_no_record(target, value);
            }
        }
        cx.notify();
    }

    fn on_drag_up(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.drag_undo.finish_drag();
            self.request_preview();
            cx.notify();
        }
    }

    fn speed_hit_key(&self, x: f32, y: f32, w: f32, h: f32) -> Option<usize> {
        let clip_index = self.model.selected_clip()?;
        let clip = self.model.video_clips().get(clip_index)?;
        let duration = EditorModel::clip_output_duration(clip);
        clip.time_map
            .keyframes
            .iter()
            .enumerate()
            .find_map(|(i, k)| {
                let local_t = clip.time_map.output_time_for_curve(k.t.seconds());
                let kx = (local_t / duration) as f32 * w;
                let ky = ui::speed_to_y(k.speed, h);
                ((x - kx).hypot(y - ky) <= 9.0).then_some(i)
            })
    }

    fn on_speed_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clip_index) = self.model.selected_clip() else {
            return;
        };
        let b = self.speed_bounds.get();
        let x = f32::from(ev.position.x - b.origin.x);
        let y = f32::from(ev.position.y - b.origin.y);
        let w = f32::from(b.size.width).max(1.0);
        let h = f32::from(b.size.height).max(1.0);
        self.focus.focus(window, cx);
        self.speed_focus = true;
        if let Some(key) = self.speed_hit_key(x, y, w, h) {
            self.selected_speed_key = Some(key);
            self.drag = Some(Drag::SpeedKey {
                clip: clip_index,
                key,
            });
        } else if let Some((_, duration)) = self.model.clip_span(clip_index) {
            let t = (x as f64 / w as f64).clamp(0.0, 1.0) * duration;
            let speed = ui::y_to_speed(y, h);
            if let Some(key) = self.model.add_speed_key(clip_index, t, speed) {
                self.selected_speed_key = Some(key);
                self.drag = Some(Drag::SpeedKey {
                    clip: clip_index,
                    key,
                });
                self.drag_undo.mark_already_recorded();
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.control {
            match k.key.as_str() {
                "s" => self.save_current(cx),
                "z" if !k.modifiers.shift => {
                    self.model.undo();
                    self.preview_key = None;
                    self.preview_queue.invalidate_completed();
                    self.request_preview();
                }
                "y" | "z" => {
                    self.model.redo();
                    self.preview_key = None;
                    self.preview_queue.invalidate_completed();
                    self.request_preview();
                }
                "o" => self.confirm_unsaved_then(PendingProjectAction::Open, window, cx),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if k.modifiers.alt || k.modifiers.platform {
            return;
        }
        match k.key.as_str() {
            "space" => self.toggle_play(),
            "s" => {
                if let Some(index) = self.model.split_clip_at(self.model.playhead()) {
                    self.notice = format!("クリップ {} に分割しました", index + 1);
                    self.request_preview();
                }
            }
            "delete" => {
                if self.speed_focus {
                    if let (Some(clip), Some(key)) =
                        (self.model.selected_clip(), self.selected_speed_key)
                        && self.model.delete_speed_key(clip, key)
                    {
                        self.selected_speed_key = None;
                        self.request_preview();
                    }
                } else if let Some(index) = self.model.selected_clip()
                    && self.model.delete_clip(index)
                {
                    self.stop_playback();
                    self.request_preview();
                }
            }
            "left" => {
                self.stop_playback_for_seek();
                self.model
                    .seek(self.model.playhead() - 1.0 / self.model.output_fps());
                self.request_preview();
            }
            "right" => {
                self.stop_playback_for_seek();
                self.model
                    .seek(self.model.playhead() + 1.0 / self.model.output_fps());
                self.request_preview();
            }
            "+" | "=" => self.model.zoom_at(0.5, self.model.playhead()),
            "-" => self.model.zoom_at(2.0, self.model.playhead()),
            "0" => {
                self.model.fit_view();
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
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

impl Render for HlAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired_images.drain(..) {
            let _ = window.drop_image(img);
        }
        for img in self.playback_ring.drain_retired() {
            let _ = window.drop_image(img);
        }
        if self.window_hwnd.is_none() {
            self.window_hwnd = raw_hwnd(window);
        }
        if self.playing {
            // 再生中は scanout ごとに完成済みリングから選び直す。映像の合成は
            // ここでは行わず、再描画自体は表示系の垂直同期に合わせる。
            window.request_animation_frame();
        }
        let p = self.pal;
        let startup = self.startup.clone();
        crate::frame::client_frame(p.dark).child(
            div()
                .id("root")
                .relative()
                .size_full()
                .bg(p.bg)
                .text_color(p.label)
                .font_family(theme::FONT)
                .text_size(theme::T13)
                .line_height(px(20.))
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::on_key))
                .child(
                    v_flex().size_full().child(self.render_toolbar(cx)).child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .gap(px(12.))
                            .px(px(12.))
                            .pb(px(12.))
                            .child(
                                div()
                                    .w(px(288.))
                                    .h_full()
                                    .flex_shrink_0()
                                    .child(self.render_bin(cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(self.render_center(cx)),
                            )
                            .child(
                                div()
                                    .w(px(300.))
                                    .h_full()
                                    .flex_shrink_0()
                                    .child(self.render_side_panel(cx)),
                            ),
                    ),
                )
                .child(self.render_export_confirm(cx))
                .child(
                    div()
                        .absolute()
                        .left(px(312.))
                        .bottom(px(4.))
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(self.notice.clone()),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, _, _| startup.borrow_mut().on_paint_end(),
                    )
                    .absolute()
                    .size_0(),
                ),
        )
    }
}

impl Focusable for HlAppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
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
