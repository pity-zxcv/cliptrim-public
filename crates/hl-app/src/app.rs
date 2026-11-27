//! GPUI の画面と入力。編集操作はすべて [`crate::model::EditorModel`] へ送り、
//! ここは描画・ファイル dialog・裏仕事（probe/波形/preview/render）の接着だけを持つ。

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use hl_editlist::Ease;
use hl_render::render::{RenderOptions, render_editlist_with_progress, render_preview_frame};

use crate::media;
use crate::model::{ClipEdge, EditorModel, SourceMeta, format_time};
use crate::player::Alhazen;
use crate::theme::{self, Palette};
use crate::ui::{
    self, CLIP_H, CLIP_Y, MARKER_Y, SCROLL_Y, SPEED_H, SpeedKeyPaint, SpeedPaint, TIMELINE_H,
    TimelineClipPaint, TimelinePaint,
};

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
    pub select_clip: Option<usize>,
    pub auto_export: Option<PathBuf>,
}

type PreviewKey = (usize, u64);

enum WorkEvent {
    ScanDone,
    Probe {
        result: Result<SourceMeta, String>,
    },
    Waveform {
        key: String,
        peaks: Option<Arc<[f32]>>,
    },
    Preview {
        key: PreviewKey,
        generation: u64,
        result: Result<hl_render::render::PreviewFrame, String>,
    },
    ExportProgress {
        done: usize,
        total: usize,
    },
    ExportDone {
        result: Result<String, String>,
    },
}

#[derive(Clone, Copy, Debug)]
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
    preview_img: Option<Arc<RenderImage>>,
    preview_key: Option<PreviewKey>,
    preview_pending: HashSet<PreviewKey>,
    preview_error: Option<String>,
    player_img: Option<Arc<RenderImage>>,
    player_img_pts: Option<f64>,
    retired_images: Vec<Arc<RenderImage>>,
    player: Alhazen,
    playing: bool,
    player_clip: Option<usize>,
    export: Option<ExportState>,
    drag: Option<Drag>,
    speed_focus: bool,
    selected_speed_key: Option<usize>,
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
            preview_img: None,
            preview_key: None,
            preview_pending: HashSet::new(),
            preview_error: None,
            player_img: None,
            player_img_pts: None,
            retired_images: Vec::new(),
            player: Alhazen::new(),
            playing: false,
            player_clip: None,
            export: None,
            drag: None,
            speed_focus: false,
            selected_speed_key: None,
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
            }
        }
        if let Some(dir) = this.opts.dir.clone() {
            this.scan_folder(dir);
        }
        this.request_preview();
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
        Some((clip, frame))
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

    fn resolve_clip_source(&self, clip_index: usize) -> Option<PathBuf> {
        let clip = self.model.video_clips().get(clip_index)?;
        let path = self.model.source_path_by_id(&clip.source_id)?;
        Some(resolve_path(&self.model.base_dir(), path))
    }

    fn load_player_clip(&mut self, index: usize, local_output: f64) {
        let Some(path) = self.resolve_clip_source(index) else {
            return;
        };
        let Some(clip) = self.model.video_clips().get(index).cloned() else {
            return;
        };
        if self.player_clip != Some(index) {
            self.player.load(&path);
            self.player_clip = Some(index);
        }
        let source_t =
            clip.source_range.start.seconds() + clip.time_map.map_output_time(local_output);
        self.player.seek(source_t);
        self.player.set_speed(clip.time_map.speed_at(local_output));
    }

    fn toggle_play(&mut self) {
        if self.playing {
            self.playing = false;
            self.player.play(false);
            self.request_preview();
            return;
        }
        let Some((index, _, local, _)) = self.model.clip_at_time(self.model.playhead()) else {
            return;
        };
        self.load_player_clip(index, local);
        self.player.play(true);
        self.playing = true;
        self.preview_error = None;
    }

    fn advance_playback(&mut self) {
        if !self.playing {
            return;
        }
        let Some(index) = self.player_clip else {
            return;
        };
        let Some(clip) = self.model.video_clips().get(index).cloned() else {
            self.playing = false;
            return;
        };
        let Some(source_t) = self.player.time() else {
            return;
        };
        let consumed = source_t - clip.source_range.start.seconds();
        let local = clip.time_map.invert(consumed.max(0.0));
        let duration = EditorModel::clip_output_duration(&clip);
        let start = self.model.clip_start_time(index);
        if local >= duration - 0.004 {
            if index + 1 < self.model.video_clips().len() {
                self.load_player_clip(index + 1, 0.0);
                self.player.play(true);
                self.model.seek(self.model.clip_start_time(index + 1));
            } else {
                self.playing = false;
                self.player.play(false);
                self.model.seek(start + duration);
                self.request_preview();
            }
            return;
        }
        self.model.seek(start + local);
        self.player.set_speed(clip.time_map.speed_at(local));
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
                    }
                }
                self.preview_key = None;
                self.player.unload();
                self.player_clip = None;
                self.playing = false;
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
            self.playing = false;
            self.player.play(false);
        }
    }

    fn on_drag_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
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
                    self.player.unload();
                    self.player_clip = None;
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

    fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        primary: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let mut el = div()
            .id(id)
            .h(px(32.))
            .px(px(12.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(theme::T12)
            .font_weight(theme::W500)
            .whitespace_nowrap()
            .bg(if primary { p.primary_bg } else { p.fill_2 })
            .text_color(if primary { p.primary_fg } else { p.label })
            .child(label.into());
        if enabled {
            el = el
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let file = self
            .model
            .file_path()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "新規 EditList".into());
        let dirty = if self.model.dirty() {
            "・未保存"
        } else {
            ""
        };
        let export_text = self.export.as_ref().map(|e| {
            if e.running {
                let pct = if e.total > 0 {
                    e.done as f64 / e.total as f64 * 100.0
                } else {
                    0.0
                };
                format!("書き出し中 {:.0}%", pct)
            } else {
                e.status.clone()
            }
        });
        h_flex()
            .h(px(48.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .text_size(theme::T14)
                    .font_weight(theme::W500)
                    .child("Highlight"),
            )
            .child(self.button("new", "新規", false, true, cx, |this, _, cx| {
                this.model = EditorModel::new();
                this.player.unload();
                this.player_clip = None;
                this.preview_img = None;
                this.preview_key = None;
                this.notice = "新規 EditList".into();
                cx.notify();
            }))
            .child(self.button("open", "開く", false, true, cx, |this, _, cx| {
                this.open_dialog(cx)
            }))
            .child(self.button("save", "保存", false, true, cx, |this, _, cx| {
                this.save_current(cx)
            }))
            .child(
                div()
                    .ml(px(8.))
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .text_ellipsis()
                    .child(format!("{file}{dirty}")),
            )
            .child(div().flex_1())
            .children(export_text.map(|text| {
                let export = self.export.as_ref().unwrap();
                let frac = if export.total > 0 {
                    export.done as f32 / export.total as f32
                } else {
                    0.0
                };
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(120.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(p.fill_2)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac.clamp(0.0, 1.0)))
                                    .rounded(px(2.))
                                    .bg(p.trim),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_2)
                            .child(text),
                    )
                    .into_any_element()
            }))
            .child(self.button(
                "export",
                "書き出し",
                true,
                !self.model.video_clips().is_empty(),
                cx,
                |this, _, cx| this.export_dialog(cx),
            ))
    }

    fn render_bin(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let rows: Vec<AnyElement> = self
            .bin
            .iter()
            .enumerate()
            .map(|(i, meta)| {
                let selected = self.selected_bin == Some(i);
                let name = meta
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| meta.path.display().to_string());
                div()
                    .id(("source", i))
                    .mx(px(8.))
                    .mb(px(4.))
                    .p(px(8.))
                    .rounded(theme::R12)
                    .bg(if selected { p.inv } else { p.fill })
                    .text_color(if selected { p.inv_fg } else { p.label })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_bin = Some(i);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(theme::T13)
                            .font_weight(theme::W500)
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .font_family(theme::MONO)
                            .text_size(theme::T12)
                            .text_color(if selected { p.inv_fg } else { p.label_2 })
                            .child(format!(
                                "{}x{}・{:.0}fps・{}",
                                meta.width,
                                meta.height,
                                meta.fps,
                                format_time(meta.duration_seconds, false)
                            )),
                    )
                    .into_any_element()
            })
            .collect();
        self.panel(
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(48.))
                        .px(px(12.))
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(theme::T14)
                                .font_weight(theme::W500)
                                .child("素材"),
                        )
                        .child(
                            div()
                                .text_size(theme::T12)
                                .text_color(p.label_3)
                                .child(if self.scanning { "読み込み中" } else { "" }),
                        ),
                )
                .child(div().px(px(12.)).pb(px(8.)).child(self.button(
                    "pick-folder",
                    "フォルダー",
                    false,
                    true,
                    cx,
                    |this, _, cx| this.folder_dialog(cx),
                )))
                .child(v_flex().flex_1().min_h_0().children(rows))
                .child(div().p(px(12.)).child(self.button(
                    "add-clip",
                    "タイムラインに追加",
                    true,
                    self.selected_bin.is_some(),
                    cx,
                    |this, _, cx| {
                        this.add_selected_clip();
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }

    fn panel(&self, content: AnyElement) -> Div {
        div()
            .relative()
            .size_full()
            .rounded(theme::R20)
            .overflow_hidden()
            .child(ui::glass_surface(self.pal, theme::R20, true))
            .child(content)
    }

    fn current_player_image(&mut self) -> Option<Arc<RenderImage>> {
        let frame = self.player.frame()?;
        if self.player_img_pts == Some(frame.pts) {
            return self.player_img.clone();
        }
        let buf = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra.to_vec())?;
        let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
        if let Some(old) = self.player_img.replace(img.clone()) {
            self.retired_images.push(old);
        }
        self.player_img_pts = Some(frame.pts);
        Some(img)
    }

    fn render_preview(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let img = if self.playing {
            self.current_player_image()
        } else {
            self.preview_img
                .clone()
                .or_else(|| self.current_player_image())
        };
        let status = if self.playing {
            "簡易再生・素材を等速で流しています".to_string()
        } else if let Some(e) = &self.preview_error {
            format!("合成プレビュー: {e}")
        } else if self.preview_pending.is_empty() {
            "停止フレームは hl-render の合成です".to_string()
        } else {
            "合成プレビューを作っています".to_string()
        };
        let time = format_time(self.model.playhead(), true);
        let total = format_time(self.model.timeline_duration(), true);
        let canvas_img = img.clone();
        let video = div()
            .relative()
            .flex_1()
            .min_h_0()
            .m(px(12.))
            .rounded(theme::R16)
            .overflow_hidden()
            .bg(p.video_bg)
            .child(
                canvas(
                    move |_, _, _| {},
                    move |b, _, window, _| {
                        window.paint_quad(fill(b, theme::hex(0x000000)));
                        if let Some(img) = &canvas_img {
                            let size0 = img.size(0);
                            let iw = i32::from(size0.width).max(1) as f32;
                            let ih = i32::from(size0.height).max(1) as f32;
                            let bw = f32::from(b.size.width);
                            let bh = f32::from(b.size.height);
                            let scale = (bw / iw).min(bh / ih);
                            let tw = iw * scale;
                            let th = ih * scale;
                            let x = f32::from(b.origin.x) + (bw - tw) / 2.0;
                            let y = f32::from(b.origin.y) + (bh - th) / 2.0;
                            let target = Bounds::new(point(px(x), px(y)), size(px(tw), px(th)));
                            let _ = window.paint_image(
                                target,
                                target,
                                Corners::all(theme::R16),
                                img.clone(),
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(12.))
                    .bottom(px(12.))
                    .px(px(8.))
                    .h(px(24.))
                    .rounded(theme::R8)
                    .bg(theme::alpha(p.glass_2, 0.85))
                    .flex()
                    .items_center()
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .text_color(p.label)
                    .child(format!("{time} / {total}")),
            );
        let play_label = if self.playing { "停止" } else { "再生" };
        self.panel(
            v_flex()
                .size_full()
                .child(video.into_any_element())
                .child(
                    h_flex()
                        .h(px(52.))
                        .px(px(12.))
                        .pb(px(12.))
                        .gap(px(8.))
                        .items_center()
                        .child(self.button(
                            "play",
                            play_label,
                            false,
                            !self.model.video_clips().is_empty(),
                            cx,
                            |this, _, cx| {
                                this.toggle_play();
                                cx.notify();
                            },
                        ))
                        .child(
                            div()
                                .text_size(theme::T12)
                                .text_color(p.label_2)
                                .text_ellipsis()
                                .child(status),
                        )
                        .child(div().flex_1())
                        .child(self.effective_fps_label().into_any_element()),
                )
                .into_any_element(),
        )
    }

    fn effective_fps_label(&self) -> Div {
        let p = self.pal;
        let text = if let Some((clip, _, local, _)) = self.model.clip_at_time(self.model.playhead())
        {
            match self.model.effective_fps_at(clip, local) {
                Some(fps) => {
                    let warn = self.model.low_fps_at(clip, local);
                    format!("実効 {:.1} fps{}", fps, if warn { "・低い" } else { "" })
                }
                None => "実効 fps なし".into(),
            }
        } else {
            "実効 fps なし".into()
        };
        div()
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .bg(p.fill)
            .flex()
            .items_center()
            .font_family(theme::MONO)
            .text_size(theme::T12)
            .text_color(p.label_2)
            .child(text)
    }

    fn timeline_paint_data(&self) -> TimelinePaint {
        let mut clips = Vec::new();
        for (index, clip) in self.model.video_clips().iter().enumerate() {
            let Some((start, duration)) = self.model.clip_span(index) else {
                continue;
            };
            let Some(source) = self.model.source_of(index) else {
                continue;
            };
            let peaks = self.waveforms.get(&source_key(&source.path)).cloned();
            clips.push(TimelineClipPaint {
                index,
                start,
                duration,
                source_start: clip.source_range.start.seconds(),
                source_end: clip.source_range.end_seconds(),
                source_duration: source.duration.seconds(),
                selected: self.model.selected_clip() == Some(index),
                label: clip.id.clone(),
                peaks,
                time_map: clip.time_map.clone(),
            });
        }
        TimelinePaint {
            duration: self.model.timeline_duration(),
            view_start: self.model.view_start(),
            view_len: self.model.view_len(),
            playhead: self.model.playhead(),
            clips,
        }
    }

    fn render_timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let data = self.timeline_paint_data();
        let label_data = data.clips.clone();
        let view_start = self.model.view_start();
        let view_len = self.model.view_len();
        let entity = cx.entity();
        let tl_cell = self.tl_bounds.clone();
        let ent_move = entity.clone();
        let canvas_el = canvas(
            move |b, window, _| {
                let old = tl_cell.replace(b);
                if old.size != b.size {
                    window.refresh();
                }
                b
            },
            move |_, bounds, window, _| {
                ui::paint_timeline(window, bounds, &data, &p);
                let ent = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble
                        || ev.pressed_button != Some(MouseButton::Left)
                    {
                        return;
                    }
                    ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                });
                let ent = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                        return;
                    }
                    ent.update(cx, |this, cx| this.on_drag_up(cx));
                });
            },
        )
        .absolute()
        .size_full();

        let labels: Vec<AnyElement> = label_data
            .iter()
            .filter_map(|clip| {
                let f0 = ((clip.start - view_start) / view_len) as f32;
                let f1 = ((clip.start + clip.duration - view_start) / view_len) as f32;
                if f1 < 0.0 || f0 > 1.0 {
                    return None;
                }
                Some(
                    div()
                        .absolute()
                        .left(relative(f0.max(0.0)))
                        .top(px(CLIP_Y + 12.0))
                        .ml(px(12.))
                        .text_size(theme::T12)
                        .font_family(theme::MONO)
                        .text_color(p.label)
                        .child(clip.label.clone())
                        .into_any_element(),
                )
            })
            .collect();

        let marker_label = div()
            .absolute()
            .left(px(12.))
            .top(px(MARKER_Y + 5.0))
            .text_size(theme::T12)
            .text_color(p.label_3)
            .child("オンセット / マーカー（表示枠）")
            .into_any_element();
        let header = h_flex()
            .h(px(32.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .text_size(theme::T14)
                    .font_weight(theme::W500)
                    .child("タイムライン"),
            )
            .child(div().flex_1())
            .child(self.mini_button(
                "clip-left",
                "←",
                self.model.selected_clip().is_some_and(|i| i > 0),
                cx,
                |this, _, cx| {
                    if let Some(i) = this.model.selected_clip() {
                        this.model.reorder_clip(i, i - 1);
                    }
                    cx.notify();
                },
            ))
            .child(
                self.mini_button(
                    "clip-right",
                    "→",
                    self.model
                        .selected_clip()
                        .is_some_and(|i| i + 1 < self.model.video_clips().len()),
                    cx,
                    |this, _, cx| {
                        if let Some(i) = this.model.selected_clip() {
                            this.model.reorder_clip(i, i + 1);
                        }
                        cx.notify();
                    },
                ),
            )
            .child(self.mini_button(
                "split",
                "分割",
                self.model.clip_at_time(self.model.playhead()).is_some(),
                cx,
                |this, _, cx| {
                    this.model.split_clip_at(this.model.playhead());
                    this.request_preview();
                    cx.notify();
                },
            ))
            .child(self.mini_button("zoom-out", "−", true, cx, |this, _, cx| {
                this.model.zoom_at(2.0, this.model.playhead());
                cx.notify();
            }))
            .child(self.mini_button("zoom-in", "+", true, cx, |this, _, cx| {
                this.model.zoom_at(0.5, this.model.playhead());
                cx.notify();
            }))
            .into_any_element();

        self.panel(
            v_flex()
                .size_full()
                .child(header)
                .child(
                    div().flex_1().min_h_0().px(px(12.)).pb(px(12.)).child(
                        div()
                            .id("timeline-body")
                            .relative()
                            .size_full()
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                let delta = ev.delta.pixel_delta(px(16.));
                                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                                if ev.modifiers.shift || dx.abs() > dy.abs() {
                                    let w =
                                        f32::from(this.tl_bounds.get().size.width).max(1.0) as f64;
                                    let amount = if dx.abs() > dy.abs() { dx } else { dy } as f64;
                                    this.model
                                        .pan_view_seconds(-amount / w * this.model.view_len());
                                    this.model.clamp_view();
                                } else {
                                    let b = this.tl_bounds.get();
                                    let x = f32::from(ev.position.x - b.origin.x);
                                    let t = this.timeline_time_at(x);
                                    this.model.zoom_at((1.0015f64).powf(-dy as f64), t);
                                }
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev, window, cx| {
                                    this.on_timeline_down(ev, window, cx)
                                }),
                            )
                            .child(canvas_el)
                            .children(labels)
                            .child(marker_label)
                            .into_any_element(),
                    ),
                )
                .into_any_element(),
        )
    }

    fn mini_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let mut el = div()
            .id(id)
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme::T12)
            .text_color(p.label)
            .bg(p.fill)
            .child(label.into());
        if enabled {
            el = el
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    fn speed_paint_data(&self) -> Option<SpeedPaint> {
        let clip_index = self.model.selected_clip()?;
        let clip = self.model.video_clips().get(clip_index)?;
        let duration = EditorModel::clip_output_duration(clip);
        let mut samples = Vec::new();
        for i in 0..=120 {
            let t = duration * i as f64 / 120.0;
            samples.push((t, clip.time_map.speed_at(t)));
        }
        let keys = clip
            .time_map
            .keyframes
            .iter()
            .enumerate()
            .map(|(i, k)| SpeedKeyPaint {
                t: k.t.seconds(),
                speed: k.speed,
                selected: self.selected_speed_key == Some(i),
            })
            .collect();
        let local = self
            .model
            .clip_at_time(self.model.playhead())
            .and_then(|(i, _, local, _)| (i == clip_index).then_some(local));
        Some(SpeedPaint {
            duration,
            samples,
            keys,
            source_fps: self.model.source_of(clip_index)?.fps,
            output_fps: self.model.output_fps(),
            playhead_local: local,
        })
    }

    fn render_speed(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let data = self.speed_paint_data();
        let entity = cx.entity();
        let speed_cell = self.speed_bounds.clone();
        let content: AnyElement = if let Some(data) = data {
            let duration = data.duration;
            let canvas_el = canvas(
                move |b, window, _| {
                    let old = speed_cell.replace(b);
                    if old.size != b.size {
                        window.refresh();
                    }
                    b
                },
                move |_, bounds, window, _| {
                    ui::paint_speed_graph(window, bounds, &data, &p);
                    let ent = entity.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble
                            || ev.pressed_button != Some(MouseButton::Left)
                        {
                            return;
                        }
                        ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                    });
                    let ent = entity.clone();
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                            return;
                        }
                        ent.update(cx, |this, cx| this.on_drag_up(cx));
                    });
                },
            )
            .absolute()
            .size_full();
            let key_count = self
                .model
                .selected_clip()
                .and_then(|i| self.model.video_clips().get(i))
                .map(|c| c.time_map.keyframes.len())
                .unwrap_or(0);
            let can_delete = self
                .selected_speed_key
                .is_some_and(|i| i > 0 && i < key_count);
            let ease_row = h_flex()
                .h(px(32.))
                .px(px(12.))
                .gap(px(4.))
                .items_center()
                .child(self.mini_button(
                    "key-add",
                    "再生位置にキー",
                    true,
                    cx,
                    |this, _, cx| {
                        if let Some(clip_index) = this.model.selected_clip()
                            && let Some((i, _, local, _)) =
                                this.model.clip_at_time(this.model.playhead())
                            && i == clip_index
                        {
                            let speed = this.model.video_clips()[i].time_map.speed_at(local);
                            this.selected_speed_key = this.model.add_speed_key(i, local, speed);
                        }
                        cx.notify();
                    },
                ))
                .child(self.mini_button(
                    "key-del",
                    "キーを削除",
                    can_delete,
                    cx,
                    |this, _, cx| {
                        if let (Some(c), Some(k)) =
                            (this.model.selected_clip(), this.selected_speed_key)
                        {
                            this.model.delete_speed_key(c, k);
                            this.selected_speed_key = None;
                            this.request_preview();
                        }
                        cx.notify();
                    },
                ))
                .child(div().w(px(8.)))
                .children(self.ease_buttons(cx))
                .child(div().flex_1())
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(format!("クリップ {:.2} 秒", duration)),
                )
                .into_any_element();
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(32.))
                        .px(px(12.))
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(theme::T14)
                                .font_weight(theme::W500)
                                .child("速度"),
                        )
                        .child(self.effective_fps_label()),
                )
                .child(ease_row)
                .child(
                    div().flex_1().min_h_0().px(px(12.)).pb(px(12.)).child(
                        div()
                            .id("speed-body")
                            .relative()
                            .size_full()
                            .rounded(theme::R12)
                            .overflow_hidden()
                            .bg(p.fill)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev, window, cx| {
                                    this.on_speed_down(ev, window, cx)
                                }),
                            )
                            .child(canvas_el)
                            .into_any_element(),
                    ),
                )
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_color(p.label_3)
                        .child("クリップを選ぶと速度グラフを表示します"),
                )
                .into_any_element()
        };
        self.panel(content)
    }

    fn ease_buttons(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        const ITEMS: [(&str, &str, Ease); 5] = [
            ("ease-hold", "hold", Ease::Hold),
            ("ease-linear", "linear", Ease::Linear),
            ("ease-smooth", "smooth", Ease::Smooth),
            ("ease-in", "easeIn", Ease::EaseIn),
            ("ease-out", "easeOut", Ease::EaseOut),
        ];
        ITEMS
            .into_iter()
            .map(|(id, label, ease)| {
                self.mini_button(
                    id,
                    label,
                    self.selected_speed_key.is_some(),
                    cx,
                    move |this, _, cx| {
                        if let (Some(c), Some(k)) =
                            (this.model.selected_clip(), this.selected_speed_key)
                        {
                            this.model.set_speed_key_ease(c, k, ease);
                            this.request_preview();
                        }
                        cx.notify();
                    },
                )
            })
            .collect()
    }

    fn render_center(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap(px(12.))
            .child(div().flex_1().min_h_0().child(self.render_preview(cx)))
            .child(
                div()
                    .h(px(SPEED_H))
                    .flex_shrink_0()
                    .child(self.render_speed(cx)),
            )
            .child(
                div()
                    .h(px(TIMELINE_H))
                    .flex_shrink_0()
                    .child(self.render_timeline(cx)),
            )
    }
}

impl Render for HlAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired_images.drain(..) {
            let _ = window.drop_image(img);
        }
        self.advance_playback();
        if self.playing {
            window.request_animation_frame();
        } else if !self.preview_pending.is_empty() {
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
