//! GPUI の画面と入力。編集操作はすべて [`crate::model::EditorModel`] へ送り、
//! ここは描画・ファイル dialog・裏仕事（probe/波形/preview/render）の接着だけを持つ。

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use hl_analysis::{AnalysisDocument, AnalyzeOptions};
use hl_editlist::{AudioPolicy, Ease, EncoderKind, MarkerKind, PunchKind};
use hl_render::preview_playback::{
    PlaybackPreviewFrame, PlaybackPreviewQuality, TimelinePreviewRenderer,
    build_preview_audio_timeline,
};
use hl_render::render::{RenderOptions, render_editlist_with_progress, render_preview_frame};

use crate::analysis::{self, CachedAnalysis};
use crate::media;
use crate::model::{
    ClipEdge, EditorModel, LutTarget, SourceMeta, format_time, marker_deviation_level,
    marker_deviation_ms, onset_candidates,
};
use crate::preview_audio::PreviewAudioPlayer;
use crate::theme::{self, Palette};
use crate::ui::{
    self, ANALYSIS_H, ANALYSIS_Y, AUDIO_H, AUDIO_Y, AnalysisPointKind, AnalysisPointPaint,
    AudioTrackPaint, CLIP_H, CLIP_Y, ImpactPaint, MARKER_H, MARKER_Y, MarkerPaint, SCROLL_Y,
    SPEED_H, SpeedKeyPaint, SpeedPaint, TIMELINE_H, TimelineClipPaint, TimelinePaint,
};

mod analysis_ops;
mod panels;
mod view;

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
}

type PreviewKey = (usize, u64, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelTab {
    Analysis,
    Audio,
    Markers,
    Effects,
    Settings,
}

struct AudioBedInfo {
    peaks: Arc<[f32]>,
    duration_seconds: f64,
    onsets: Vec<f64>,
}

#[derive(Clone, Debug)]
struct AnalysisEntry {
    document: AnalysisDocument,
    cache_path: PathBuf,
    from_cache: bool,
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
}

enum WorkEvent {
    ScanDone,
    Probe {
        result: Result<SourceMeta, String>,
    },
    Waveform {
        key: String,
        peaks: Option<Arc<[f32]>>,
    },
    AudioBed {
        key: String,
        info: Option<(Arc<[f32]>, f64)>,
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
    PlaybackFrame {
        generation: u64,
        result: Result<PlaybackFramePayload, String>,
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
    ExportDone {
        result: Result<String, String>,
    },
}

static ANALYSIS_JOB_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

struct PlaybackFramePayload {
    timeline_frame: usize,
    output_time: f64,
    frame: hl_render::render::PreviewFrame,
    effective_fps: f64,
    skipped_frames: usize,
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
}

pub struct HlAppView {
    model: EditorModel,
    pal: Palette,
    focus: FocusHandle,
    opts: Options,
    bin: Vec<SourceMeta>,
    selected_bin: Option<usize>,
    scanning: bool,
    notice: String,
    waveforms: HashMap<String, Arc<[f32]>>,
    waveform_pending: HashSet<String>,
    audio_beds: HashMap<String, AudioBedInfo>,
    audio_bed_pending: HashSet<String>,
    analysis: HashMap<String, AnalysisEntry>,
    analysis_status: HashMap<String, AnalysisStatus>,
    selected_kill: Option<KillCandidateRow>,
    kill_pad_before: f64,
    kill_pad_after: f64,
    preview_img: Option<Arc<RenderImage>>,
    preview_key: Option<PreviewKey>,
    preview_pending: HashSet<PreviewKey>,
    preview_error: Option<String>,
    player_img: Option<Arc<RenderImage>>,
    player_img_pts: Option<f64>,
    retired_images: Vec<Arc<RenderImage>>,
    playing: bool,
    playback_stop: Option<Arc<AtomicBool>>,
    playback_generation: u64,
    playback_fast: bool,
    playback_prefetch: bool,
    playback_fps: f64,
    playback_skipped_frames: usize,
    playback_error: Option<String>,
    playback_audio_error: Option<String>,
    export: Option<ExportState>,
    drag: Option<Drag>,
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
    _tasks: Vec<Task<()>>,
}

impl HlAppView {
    pub fn new(opts: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pal = match opts.dark {
            Some(true) => Palette::dark(),
            Some(false) => Palette::light(),
            None => Palette::for_appearance(window.appearance()),
        };
        theme::apply(&pal, cx);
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
        let mut this = Self {
            model,
            pal,
            focus: cx.focus_handle(),
            opts,
            bin: Vec::new(),
            selected_bin: None,
            scanning: false,
            notice: "素材を足すとここに表示します".into(),
            waveforms: HashMap::new(),
            waveform_pending: HashSet::new(),
            audio_beds: HashMap::new(),
            audio_bed_pending: HashSet::new(),
            analysis: HashMap::new(),
            analysis_status: HashMap::new(),
            selected_kill: None,
            kill_pad_before: 3.0,
            kill_pad_after: 2.0,
            preview_img: None,
            preview_key: None,
            preview_pending: HashSet::new(),
            preview_error: None,
            player_img: None,
            player_img_pts: None,
            retired_images: Vec::new(),
            playing: false,
            playback_stop: None,
            playback_generation: 0,
            playback_fast: true,
            playback_prefetch: true,
            playback_fps: 0.0,
            playback_skipped_frames: 0,
            playback_error: None,
            playback_audio_error: None,
            export: None,
            drag: None,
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
            _tasks: Vec::new(),
        };
        this.populate_bin_from_model();
        if !this.opts.background {
            this.focus.focus(window, cx);
        }
        this.start_listening(wake_rx, cx);
        for i in 0..this.model.source_count() {
            if let Some(path) = this.model.source_path(i).map(str::to_owned) {
                this.request_waveform(&path);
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
        self.scanning = true;
        self.notice = "素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            for path in media::scan_mp4s(&dir, 12) {
                let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
                let _ = tx.send_blocking(WorkEvent::Probe { result });
            }
            let _ = tx.send_blocking(WorkEvent::ScanDone);
        });
    }

    fn request_waveform(&mut self, source_path: &str) {
        let key = source_key(source_path);
        if self.waveforms.contains_key(&key) || !self.waveform_pending.insert(key.clone()) {
            return;
        }
        let path = resolve_path(&self.model.base_dir(), source_path);
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let peaks = media::waveform_peaks(&path);
            let _ = tx.send_blocking(WorkEvent::Waveform { key, peaks });
        });
    }

    fn request_audio_bed(&mut self, track_path: &str) {
        let key = source_key(track_path);
        if self.audio_beds.contains_key(&key) || !self.audio_bed_pending.insert(key.clone()) {
            return;
        }
        let path = resolve_path(&self.model.base_dir(), track_path);
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let info = media::audio_peaks_and_duration(&path);
            let _ = tx.send_blocking(WorkEvent::AudioBed { key, info });
        });
    }

    fn analysis_key_for_text(&self, path: &str) -> String {
        let resolved = resolve_path(&self.model.base_dir(), path);
        analysis::normalized_path(&resolved)
    }

    fn analysis_entry_for_text(&self, path: &str) -> Option<&AnalysisEntry> {
        let key = self.analysis_key_for_text(path);
        self.analysis.get(&key)
    }

    /// 映像素材または音声床の解析を裏へ投げる。重い解析はプロセス内の mutex で
    /// 1 件ずつに絞り、GPU/デコードエンジンを同時に占有しない。mutex poison は
    /// 前の解析失敗で編集を止めないよう無視して継続する。
    fn enqueue_analysis(&mut self, path: PathBuf, video: bool) {
        let key = analysis::normalized_path(&path);
        if self.analysis.contains_key(&key) {
            return;
        }
        let status = self.analysis_status.entry(key.clone()).or_default();
        if status.queued || status.active {
            return;
        }
        status.queued = true;
        status.active = false;
        status.elapsed_seconds = 0.0;
        status.error = None;
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let options = AnalyzeOptions {
                sample_fps: 2.0,
                max_duration_seconds: None,
                sample_width: 480,
                evidence_dir: None,
                source_type: video.then(|| "replayPov".to_string()),
            };
            let cache_dir = analysis::default_cache_dir();
            let mutex = ANALYSIS_JOB_LOCK.get_or_init(|| Mutex::new(()));
            let _guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
            let _ = tx.send_blocking(WorkEvent::AnalysisStarted { key: key.clone() });
            let ticker_stop = Arc::new(AtomicBool::new(false));
            let ticker_tx = tx.clone();
            let ticker_key = key.clone();
            let ticker_stop_thread = ticker_stop.clone();
            let started = Instant::now();
            let ticker = std::thread::spawn(move || {
                while !ticker_stop_thread.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(2));
                    if ticker_stop_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = ticker_tx.send_blocking(WorkEvent::AnalysisProgress {
                        key: ticker_key.clone(),
                        elapsed_seconds: started.elapsed().as_secs_f64(),
                    });
                }
            });
            let result = analysis::analyze_cached(&path, &options, &cache_dir)
                .map(|cached: CachedAnalysis| {
                    Box::new(AnalysisSuccess {
                        document: cached.document,
                        cache_path: cached.cache_path,
                        from_cache: cached.from_cache,
                    })
                })
                .map_err(|e| format!("{e:#}"));
            ticker_stop.store(true, Ordering::Relaxed);
            let _ = ticker.join();
            let _ = tx.send_blocking(WorkEvent::AnalysisDone { key, result });
        });
    }

    fn enqueue_video_analysis(&mut self, source_path: &str) {
        let path = resolve_path(&self.model.base_dir(), source_path);
        self.enqueue_analysis(path, true);
    }

    fn enqueue_audio_analysis(&mut self, track_path: &str) {
        let path = resolve_path(&self.model.base_dir(), track_path);
        self.enqueue_analysis(path, false);
    }

    fn probe_media_file(&mut self, path: PathBuf) {
        self.notice = "素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
            let _ = tx.send_blocking(WorkEvent::Probe { result });
        });
    }

    fn handle_work_event(&mut self, ev: WorkEvent, cx: &mut Context<Self>) {
        match ev {
            WorkEvent::ScanDone => {
                self.scanning = false;
                self.notice = if self.bin.is_empty() {
                    "mp4 が見つかりません".into()
                } else {
                    "素材を選んでタイムラインへ追加".into()
                };
            }
            WorkEvent::Probe { result } => match result {
                Ok(meta) => {
                    let i = self.push_bin_unique(meta);
                    self.selected_bin = Some(i);
                }
                Err(e) => self.notice = format!("素材を読めません: {e}"),
            },
            WorkEvent::Waveform { key, peaks } => {
                self.waveform_pending.remove(&key);
                if let Some(peaks) = peaks {
                    self.waveforms.insert(key, peaks);
                }
            }
            WorkEvent::AudioBed { key, info } => {
                self.audio_bed_pending.remove(&key);
                if let Some((peaks, duration_seconds)) = info {
                    let onsets = onset_candidates(&peaks, duration_seconds);
                    self.audio_beds.insert(
                        key,
                        AudioBedInfo {
                            peaks,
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
                self.preview_pending.remove(&key);
                if generation != self.preview_generation {
                    return;
                }
                match result {
                    Ok(frame) => {
                        if let Some(buf) =
                            image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
                        {
                            let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                            if let Some(old) = self.preview_img.replace(img) {
                                self.retired_images.push(old);
                            }
                            self.preview_key = Some(key);
                            self.preview_error = None;
                        }
                    }
                    Err(e) => self.preview_error = Some(e),
                }
            }
            WorkEvent::PlaybackFrame { generation, result } => {
                if generation != self.playback_generation {
                    return;
                }
                match result {
                    Ok(payload) => {
                        record_playback_stats(&payload);
                        if let Some(img) = preview_render_image(payload.frame) {
                            if let Some(old) = self.player_img.replace(img) {
                                self.retired_images.push(old);
                            }
                            self.player_img_pts = Some(payload.timeline_frame as f64);
                        }
                        self.model.seek(payload.output_time);
                        self.playback_fps = payload.effective_fps;
                        self.playback_skipped_frames = payload.skipped_frames;
                        self.playback_error = None;
                    }
                    Err(e) => self.playback_error = Some(e),
                }
            }
            WorkEvent::PlaybackAudio { generation, result } => {
                if generation == self.playback_generation {
                    self.playback_audio_error = result.err();
                }
            }
            WorkEvent::PlaybackFinished { generation, error } => {
                if generation == self.playback_generation {
                    self.playing = false;
                    self.playback_stop = None;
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
            WorkEvent::ExportDone { result } => {
                if let Some(export) = &mut self.export {
                    export.running = false;
                    export.status = match result {
                        Ok(s) => format!("書き出し完了・{s}"),
                        Err(e) => format!("書き出し失敗・{e}"),
                    };
                }
            }
        }
        cx.notify();
    }

    fn preview_request_key(&self) -> Option<PreviewKey> {
        let (clip, _, local, _) = self.model.clip_at_time(self.model.playhead())?;
        let frame = (local * self.model.output_fps()).round().max(0.0) as u64;
        Some((clip, frame, self.model.revision()))
    }

    fn request_preview(&mut self) {
        if self.playing || self.drag.is_some() {
            return;
        }
        let Some(key) = self.preview_request_key() else {
            return;
        };
        if self.preview_key == Some(key) || !self.preview_pending.insert(key) {
            return;
        }
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let Ok(edit_json) = self.model.editlist_json() else {
            return;
        };
        let base = self.model.base_dir();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let result = serde_json::from_str::<hl_editlist::EditList>(&edit_json)
                .map_err(|e| format!("EditList を解釈できません: {e}"))
                .and_then(|edit| {
                    render_preview_frame(
                        &edit,
                        &base,
                        key.0,
                        key.1 as f64 / edit.project.output.fps.fps(),
                    )
                    .map_err(|e| format!("{e:#}"))
                });
            let _ = tx.send_blocking(WorkEvent::Preview {
                key,
                generation,
                result,
            });
        });
    }

    fn stop_playback(&mut self) {
        self.playing = false;
        self.playback_generation += 1;
        if let Some(stop) = self.playback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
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
        self.playback_generation += 1;
        let generation = self.playback_generation;
        let Ok(edit_json) = self.model.editlist_json() else {
            return;
        };
        let base = self.model.base_dir();
        let start_time = self.model.playhead();
        let quality = if self.playback_fast {
            PlaybackPreviewQuality::fast()
        } else {
            PlaybackPreviewQuality::full()
        };
        let prefetch = self.playback_prefetch;
        let stop = Arc::new(AtomicBool::new(false));
        self.playback_stop = Some(stop.clone());
        self.playing = true;
        self.preview_error = None;
        self.playback_error = None;
        self.playback_audio_error = None;
        self.playback_fps = 0.0;
        self.playback_skipped_frames = 0;
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            playback_worker(PlaybackWorkerParams {
                edit_json,
                base,
                start_time,
                quality,
                prefetch,
                generation,
                stop,
                tx,
            });
        });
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

    fn start_export(&mut self, output: PathBuf) {
        if self.export.as_ref().is_some_and(|e| e.running) {
            return;
        }
        let total = self
            .model
            .video_clips()
            .iter()
            .map(|c| {
                (EditorModel::clip_output_duration(c) * self.model.output_fps())
                    .round()
                    .max(1.0) as usize
            })
            .sum();
        self.export = Some(ExportState {
            done: 0,
            total,
            status: "書き出しを準備しています".into(),
            running: true,
        });
        let dir = std::env::temp_dir().join("hl-app-render");
        let _ = std::fs::create_dir_all(&dir);
        let input = dir.join(format!("editlist-{}.json", std::process::id()));
        let json = match self.model.editlist_json() {
            Ok(j) => j,
            Err(e) => {
                if let Some(export) = &mut self.export {
                    export.running = false;
                    export.status = format!("EditList を保存できません: {e}");
                }
                return;
            }
        };
        if let Err(e) = std::fs::write(&input, json) {
            if let Some(export) = &mut self.export {
                export.running = false;
                export.status = format!("EditList を保存できません: {e}");
            }
            return;
        }
        let tx = self.wake_tx.clone();
        let progress_tx = tx.clone();
        std::thread::spawn(move || {
            let progress = Arc::new(move |done: usize, total: usize| {
                let _ = progress_tx.send_blocking(WorkEvent::ExportProgress { done, total });
            });
            let result = render_editlist_with_progress(
                &input,
                &output,
                &RenderOptions::default(),
                Some(progress),
            )
            .map(|r| {
                format!(
                    "{} フレーム・{:.1} 秒・{:.2}x",
                    r.frames, r.output_duration_seconds, r.realtime_multiplier
                )
            })
            .map_err(|e| format!("{e:#}"));
            let _ = std::fs::remove_file(&input);
            let _ = tx.send_blocking(WorkEvent::ExportDone { result });
        });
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
                self.request_waveform(&meta.path.to_string_lossy());
                self.enqueue_video_analysis(&meta.path.to_string_lossy());
                self.request_preview();
            }
            Err(e) => self.notice = format!("クリップを追加できません: {e}"),
        }
    }

    fn open_editlist(&mut self, path: PathBuf) {
        match EditorModel::open(&path) {
            Ok(model) => {
                self.model = model;
                self.populate_bin_from_model();
                for i in 0..self.model.source_count() {
                    if let Some(p) = self.model.source_path(i).map(str::to_owned) {
                        self.request_waveform(&p);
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
                self.preview_key = None;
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
        let dir = self
            .model
            .file_path()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(std::env::temp_dir);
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
                v.start_export(path);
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
        for i in 0..self.model.video_clips().len() {
            let (start, duration) = self.model.clip_span(i)?;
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
        let key = source_key(&track.path);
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
            self.model.record_undo();
            self.drag = Some(Drag::MoveMarkers { last_t: t });
        } else if let Some((i, left, right, duration)) = self.hit_audio(x, y, w) {
            self.model.set_selected_audio_track(Some(i));
            self.model.record_undo();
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
                self.model.record_undo();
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
                    for i in 0..self.model.video_clips().len() {
                        if i == index {
                            continue;
                        }
                        let Some((s, d)) = self.model.clip_span(i) else {
                            continue;
                        };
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
                        self.model.record_undo();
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
                let kx = (k.t.seconds() / duration) as f32 * w;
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
            self.model.record_undo();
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
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.control {
            match k.key.as_str() {
                "s" => self.save_current(cx),
                "z" if !k.modifiers.shift => {
                    self.model.undo();
                    self.preview_key = None;
                    self.request_preview();
                }
                "y" | "z" => {
                    self.model.redo();
                    self.preview_key = None;
                    self.request_preview();
                }
                "o" => self.open_dialog(cx),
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

fn record_playback_stats(payload: &PlaybackFramePayload) {
    if !payload.timeline_frame.is_multiple_of(30) {
        return;
    }
    let Ok(path) = std::env::var("HL_PLAYBACK_STATS") else {
        return;
    };
    let line = format!(
        "frame={},time={:.3},fps={:.3},skipped={}
",
        payload.timeline_frame, payload.output_time, payload.effective_fps, payload.skipped_frames
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = file.write_all(line.as_bytes());
    }
}

fn preview_render_image(frame: hl_render::render::PreviewFrame) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

struct PlaybackWorkerParams {
    edit_json: String,
    base: PathBuf,
    start_time: f64,
    quality: PlaybackPreviewQuality,
    prefetch: bool,
    generation: u64,
    stop: Arc<AtomicBool>,
    tx: async_channel::Sender<WorkEvent>,
}

fn playback_worker(params: PlaybackWorkerParams) {
    let result = run_playback_worker(&params);
    let error = result.err().map(|e| format!("{e:#}"));
    let _ = params.tx.send_blocking(WorkEvent::PlaybackFinished {
        generation: params.generation,
        error,
    });
}

fn deliver_playback_frame(
    frame: PlaybackPreviewFrame,
    fps: f64,
    skipped_frames: usize,
    produced_times: &mut std::collections::VecDeque<Instant>,
    generation: u64,
    tx: &async_channel::Sender<WorkEvent>,
) -> bool {
    let now = Instant::now();
    produced_times.push_back(now);
    while produced_times
        .front()
        .is_some_and(|time| now.duration_since(*time) > Duration::from_secs(2))
    {
        produced_times.pop_front();
    }
    let effective_fps = if produced_times.len() > 1 {
        let span = now
            .duration_since(*produced_times.front().unwrap())
            .as_secs_f64();
        if span > 0.0 {
            (produced_times.len() - 1) as f64 / span
        } else {
            0.0
        }
    } else {
        fps
    };
    let payload = PlaybackFramePayload {
        timeline_frame: frame.timeline_frame,
        output_time: frame.timeline_frame as f64 / fps,
        frame: frame.frame,
        effective_fps,
        skipped_frames,
    };
    tx.send_blocking(WorkEvent::PlaybackFrame {
        generation,
        result: Ok(payload),
    })
    .is_ok()
}

fn run_playback_worker(params: &PlaybackWorkerParams) -> anyhow::Result<()> {
    let PlaybackWorkerParams {
        edit_json,
        base,
        start_time,
        quality,
        prefetch,
        generation,
        stop,
        tx,
    } = params;
    let start_time = *start_time;
    let quality = *quality;
    let prefetch = *prefetch;
    let generation = *generation;
    let edit = serde_json::from_str::<hl_editlist::EditList>(edit_json)
        .map_err(|e| anyhow::anyhow!("EditList を解釈できません: {e}"))?;
    let mut renderer = TimelinePreviewRenderer::new(&edit, base, quality)?;
    let fps = renderer.output_fps();
    let total_frames = renderer.total_frames();
    if total_frames == 0 {
        return Ok(());
    }
    let start_frame = ((start_time * fps).round() as usize).min(total_frames - 1);
    renderer.seek_output_frame(start_frame);

    // Decode and mix audio off the video playback thread. Source videos can be
    // several minutes long, so doing this synchronously delayed the first
    // composited frame far beyond one output-frame interval. When the mix is
    // ready, its stream starts at the playback clock's current output time.
    let (audio_tx, audio_rx) = std::sync::mpsc::channel();
    let audio_edit = edit.clone();
    let audio_base = base.to_path_buf();
    std::thread::spawn(move || {
        let result =
            build_preview_audio_timeline(&audio_edit, &audio_base).map_err(|e| format!("{e:#}"));
        let _ = audio_tx.send(result);
    });
    let mut audio_player = None;
    let mut audio_launch_attempted = false;

    let mut skipped_frames = 0usize;
    let mut produced_times = std::collections::VecDeque::new();
    let mut cache = std::collections::BTreeMap::new();
    // Keep the lookahead small. A deep queue is counterproductive here: when
    // rendering is close to realtime, frames near the front of a deep queue go
    // stale before the clock reaches them and the renderer wastes most of its
    // throughput replacing them. A few frames absorb jitter without wasting work.
    let lookahead = if quality.resolution_denominator > 1 {
        4usize
    } else {
        3usize
    };
    // Decoder creation, shader compilation, and the first compressed-frame
    // walk are pipeline startup costs rather than playback latency. Prime the
    // first frame and the small lookahead before starting the output clock so
    // they do not appear as spurious dropped frames.
    let Some(first_frame) = renderer.render_next()? else {
        return Ok(());
    };
    if prefetch {
        for _ in 1..lookahead {
            let Some(frame) = renderer.render_next()? else {
                break;
            };
            cache.insert(frame.timeline_frame, frame);
        }
    }
    let started = Instant::now();
    if !deliver_playback_frame(
        first_frame,
        fps,
        skipped_frames,
        &mut produced_times,
        generation,
        tx,
    ) {
        return Ok(());
    }
    while !stop.load(Ordering::Relaxed) {
        if !audio_launch_attempted {
            match audio_rx.try_recv() {
                Ok(result) => {
                    audio_launch_attempted = true;
                    match result {
                        Ok(Some(timeline)) => {
                            let position = start_time + started.elapsed().as_secs_f64();
                            match PreviewAudioPlayer::start(Arc::new(timeline), position) {
                                Ok(player) => {
                                    audio_player = Some(player);
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Ok(()),
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Err(e),
                                    });
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                generation,
                                result: Err(e),
                            });
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    audio_launch_attempted = true;
                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                        generation,
                        result: Err("音声ミックス処理が途中で終了しました".into()),
                    });
                }
            }
        }
        let elapsed = started.elapsed().as_secs_f64();
        let target = start_frame + (elapsed * fps).floor() as usize;
        if target >= total_frames {
            break;
        }

        // Frames that were pre-rendered but are already behind the output
        // clock are dropped without touching the GPU again.
        loop {
            let oldest = cache.first_key_value().map(|(frame, _)| *frame);
            if oldest.is_some_and(|frame| frame < target) {
                cache.pop_first();
                skipped_frames += 1;
            } else {
                break;
            }
        }
        if let Some(frame) = cache.remove(&target) {
            if !deliver_playback_frame(
                frame,
                fps,
                skipped_frames,
                &mut produced_times,
                generation,
                tx,
            ) {
                break;
            }
            continue;
        }

        if renderer.next_output_frame() < target {
            match renderer.skip_next()? {
                Some(_) => skipped_frames += 1,
                None => return Ok(()),
            }
            continue;
        }
        if renderer.next_output_frame() == target {
            let Some(frame) = renderer.render_next()? else {
                return Ok(());
            };
            if !deliver_playback_frame(
                frame,
                fps,
                skipped_frames,
                &mut produced_times,
                generation,
                tx,
            ) {
                break;
            }
            continue;
        }

        let can_prefetch = prefetch
            && renderer.next_output_frame() < target + lookahead
            && cache.len() < lookahead;
        if can_prefetch {
            let Some(frame) = renderer.render_next()? else {
                return Ok(());
            };
            cache.insert(frame.timeline_frame, frame);
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    drop(audio_player);
    Ok(())
}

impl Render for HlAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired_images.drain(..) {
            let _ = window.drop_image(img);
        }
        if !self.preview_pending.is_empty() {
            // 裏仕事の完了通知で再描画する。ここでは毎フレーム回さない。
        }
        let p = self.pal;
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
            .child(
                div()
                    .absolute()
                    .left(px(312.))
                    .bottom(px(4.))
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(self.notice.clone()),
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

fn source_key(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}
