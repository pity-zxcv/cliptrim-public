//! メイン画面（試作）: 上に映像、下にタイムライン、右にクリップ一覧。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use gpui_kit::assets::IconName;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::cli_bridge::{self, SourceInfo};
use crate::media::{self, MediaAssets};
use crate::mpv::{Cmd, Mpv};
use crate::perf::{self, Perf};
use crate::theme as t;
use crate::video_host::{PhysRect, VideoHost};
use crate::{Options, tools};

const PANEL_W: f32 = 320.;
const TITLE_H: f32 = 40.;
const TRANSPORT_H: f32 = 48.;
const SAVEBAR_H: f32 = 52.;
// タイムライン各段（上から）
const RULER_H: f32 = 24.;
const THUMB_H: f32 = 44.;
const LANE_H: f32 = 32.;
const WAVE_H: f32 = 40.;
const SCROLL_H: f32 = 12.;
const LANE_GAP: f32 = 4.;
const TL_PAD_X: f32 = 16.;
const TL_PAD_Y: f32 = 8.;
const TL_HEADER_H: f32 = 32.;
const TIMELINE_H: f32 = TL_HEADER_H +
    TL_PAD_Y + RULER_H + THUMB_H + LANE_GAP + LANE_H + LANE_GAP + WAVE_H + LANE_GAP + SCROLL_H + TL_PAD_Y;

#[derive(Clone)]
struct Clip {
    name: SharedString,
    start: f64,
    end: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Seek,
    Scroll { grab_offset: f64 },
    EdgeStart(usize),
    EdgeEnd(usize),
}

struct Bench {
    frame: u32,
    frames: u32,
    out: PathBuf,
    exit_after: bool,
}

pub struct Editor {
    focus: FocusHandle,
    opts: Options,
    source: Option<PathBuf>,
    siblings: Vec<PathBuf>,
    info: Option<SourceInfo>,
    info_error: Option<String>,
    assets: Arc<Mutex<MediaAssets>>,
    video: Option<VideoHost>,
    mpv: Option<Mpv>,
    video_error: Option<String>,
    parent_hwnd: isize,

    position: f64,
    duration: f64,
    playing: bool,
    pending_seek: Option<(f64, Instant)>,

    view_start: f64,
    view_len: f64,
    clips: Vec<Clip>,
    selected: Option<usize>,
    drag: Option<Drag>,
    notice: Option<SharedString>,

    name_input: Entity<InputState>,
    syncing_name: bool,

    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    perf: Rc<RefCell<Perf>>,
    bench: Option<Bench>,
    last_scale: f32,
    _poll: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

fn hwnd_of(window: &Window) -> isize {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

pub fn fmt_time(secs: f64, millis: bool) -> String {
    let secs = secs.max(0.0);
    let m = (secs / 60.0).floor() as u64;
    let s = secs - m as f64 * 60.0;
    if millis {
        format!("{m}:{s:06.3}")
    } else {
        format!("{m}:{:02}", s.floor() as u64)
    }
}

fn fmt_size(bytes: f64) -> String {
    if bytes >= 1e9 {
        format!("{:.2} GB", bytes / 1e9)
    } else {
        format!("{:.0} MB", bytes / 1e6)
    }
}

fn fmt_dur(secs: f64) -> String {
    if secs >= 60.0 {
        format!("{}:{:04.1}", (secs / 60.0).floor() as u64, secs % 60.0)
    } else {
        format!("{secs:.1}秒")
    }
}

fn free_space(dir: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// 実機に DPI の違うモニターが無い環境向けの検証: 別スレッドから WM_DPICHANGED を送る。
/// GPUI はこの wParam（新 DPI）と lParam（推奨矩形）で倍率を切り替えるので、
/// モニター間移動と同じ経路（scale_factor 変更 → 再レイアウト → 子 HWND の再配置）を通る。
fn simulate_dpi_change(hwnd: isize, dpi: u32) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, SendMessageW, WM_DPICHANGED};
    std::thread::spawn(move || {
        let send = |to: u32, from: u32| unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(hwnd as _, &mut r);
            let k = to as f64 / from as f64;
            let mut suggested = RECT {
                left: r.left,
                top: r.top,
                right: r.left + ((r.right - r.left) as f64 * k).round() as i32,
                bottom: r.top + ((r.bottom - r.top) as f64 * k).round() as i32,
            };
            let wparam = ((to << 16) | to) as usize;
            SendMessageW(hwnd as _, WM_DPICHANGED, wparam, &mut suggested as *mut RECT as isize);
        };
        std::thread::sleep(Duration::from_secs(8));
        send(dpi, 96);
        std::thread::sleep(Duration::from_secs(8));
        send(96, dpi);
    });
}

fn list_siblings(source: &Path) -> Vec<PathBuf> {
    let Some(dir) = source.parent() else { return vec![] };
    let mut items: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "mp4" | "mkv" | "mov"))
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    items.sort();
    items.into_iter().map(|(_, p)| p).collect()
}

impl Editor {
    pub fn new(opts: Options, perf: Rc<RefCell<Perf>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name_input = cx.new(|cx| InputState::new(window, cx));
        let subs = vec![cx.subscribe_in(&name_input, window, Self::on_name_event)];
        let mut this = Self {
            focus: cx.focus_handle(),
            opts: opts.clone(),
            source: None,
            siblings: vec![],
            info: None,
            info_error: None,
            assets: Arc::new(Mutex::new(MediaAssets::default())),
            video: None,
            mpv: None,
            video_error: None,
            parent_hwnd: hwnd_of(window),
            position: 0.0,
            duration: 0.0,
            playing: false,
            pending_seek: None,
            view_start: 0.0,
            view_len: 1.0,
            clips: vec![],
            selected: None,
            drag: None,
            notice: None,
            name_input,
            syncing_name: false,
            timeline_bounds: Rc::new(Cell::new(Bounds::default())),
            perf,
            bench: opts.bench.clone().map(|out| Bench {
                frame: 0,
                frames: 360,
                out,
                exit_after: opts.exit_after_bench,
            }),
            last_scale: window.scale_factor(),
            _poll: None,
            _subs: subs,
        };
        if !opts.background {
            this.focus.focus(window, cx);
        }
        this.start_player(cx);
        if let Some(path) = opts.file.clone() {
            this.open(path, window, cx);
        }
        this.start_polling(cx);
        if let Some(dpi) = opts.simulate_dpi {
            simulate_dpi_change(this.parent_hwnd, dpi);
        }
        this
    }

    fn start_player(&mut self, _cx: &mut Context<Self>) {
        if self.parent_hwnd == 0 {
            self.video_error = Some("ウィンドウのハンドルを取れません".into());
            return;
        }
        let host = match VideoHost::create(self.parent_hwnd as _) {
            Ok(h) => h,
            Err(e) => {
                self.video_error = Some(e.to_string());
                return;
            }
        };
        match tools::mpv() {
            Some(exe) => match Mpv::spawn(&exe, host.hwnd_value()) {
                Ok(mpv) => self.mpv = Some(mpv),
                Err(e) => self.video_error = Some(format!("mpv を起動できません: {e}")),
            },
            None => self.video_error = Some("mpv が見つかりません".into()),
        }
        self.video = Some(host);
    }

    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.siblings = list_siblings(&path);
        self.source = Some(path.clone());
        self.info = None;
        self.info_error = None;
        self.assets = Arc::new(Mutex::new(MediaAssets::default()));
        self.position = 0.0;
        self.duration = 0.0;
        self.view_start = 0.0;
        self.view_len = 1.0;
        self.clips.clear();
        self.selected = None;
        if let Some(mpv) = &self.mpv {
            mpv.send(Cmd::Load(path.clone()));
            if self.opts.autoplay {
                mpv.send(Cmd::SetPause(false));
            }
        }
        window.set_window_title(&format!(
            "{} — ClipTrim",
            path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
        ));

        // C# の CLI で解析（probe → index）。結果が来たらタイムラインの素材も作り始める。
        let Some(cli) = tools::cliptrim_cli() else {
            self.info_error = Some("cliptrim CLI が見つかりません".into());
            cx.notify();
            return;
        };
        let assets = self.assets.clone();
        cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let cli2 = cli.clone();
            let probe = cx
                .background_executor()
                .spawn(async move { cli_bridge::probe(&cli2, &p) })
                .await;
            let info = match probe {
                Ok(info) => info,
                Err(e) => {
                    let _ = this.update(cx, |v, cx| {
                        v.info_error = Some(e.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let duration = info.duration;
            let _ = this.update_in(cx, |v, window, cx| {
                v.set_duration(duration);
                v.info = Some(info.clone());
                v.select(v.selected, window, cx);
            });

            if let Some(ffmpeg) = tools::ffmpeg() {
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                let tx2 = tx.clone();
                let count = ((duration / 1.5).ceil() as usize).clamp(24, 240);
                media::generate_thumbnails(ffmpeg.clone(), path.clone(), duration, count, assets.clone(), move || {
                    let _ = tx.send(());
                });
                media::generate_waveform(ffmpeg, path.clone(), assets.clone(), move || {
                    let _ = tx2.send(());
                });
                // 進捗を受けて再描画する（まとめて間引く）
                let this2 = this.clone();
                let cx2 = cx.clone();
                cx.background_executor()
                    .spawn(async move { while rx.recv().is_ok() {} })
                    .detach();
                // 受信スレッドとは別に、素材が揃うまで 100ms ごとに再描画を促す
                cx2.spawn(async move |cx| {
                    for _ in 0..600 {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        let done = {
                            let a = assets.lock().unwrap();
                            a.thumbs_ms.is_some() && a.wave_ms.is_some()
                        };
                        if this2.update(cx, |_, cx| cx.notify()).is_err() || done {
                            break;
                        }
                    }
                })
                .detach();
            }

            let p = path.clone();
            let mut info = info;
            let indexed = cx
                .background_executor()
                .spawn(async move {
                    let r = cli_bridge::index_into(&cli, &p, &mut info);
                    r.map(|_| info)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                match indexed {
                    Ok(info) => v.info = Some(info),
                    Err(e) => v.info_error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_duration(&mut self, d: f64) {
        if d <= 0.0 || (self.duration - d).abs() < 1e-6 {
            return;
        }
        self.duration = d;
        self.view_start = 0.0;
        self.view_len = d;
        if self.clips.is_empty() {
            // 日本語表示の確認を兼ねた初期クリップ（長さに比例した位置）
            let at = |f: f64| (d * f * 1000.0).round() / 1000.0;
            self.clips = vec![
                Clip { name: "開幕の撃ち合い".into(), start: at(0.052), end: at(0.116) },
                Clip { name: "中盤のクラッチ".into(), start: at(0.262), end: at(0.343) },
                Clip { name: "ラストの逆転".into(), start: at(0.627), end: at(0.732) },
            ];
            self.selected = Some(1);
        }
        if let Some((start, len)) = self.opts.view {
            self.view_start = start;
            self.view_len = len;
            self.clamp_view();
        }
        if let Some(t) = self.opts.seek {
            self.position = t;
            self.pending_seek = Some((t, Instant::now()));
            if let Some(mpv) = &self.mpv {
                mpv.send(Cmd::SeekAbsolute(t));
            }
        }
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let playing = this.update(cx, |v, _| v.playing).unwrap_or(false);
                cx.background_executor()
                    .timer(Duration::from_millis(if playing { 16 } else { 50 }))
                    .await;
                if this.update(cx, |v, cx| v.poll(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(mpv) = &self.mpv else { return };
        let s = mpv.snapshot();
        let mut changed = false;
        if let Some(err) = s.error.clone() {
            if self.video_error.as_deref() != Some(&err) {
                self.video_error = Some(err);
                changed = true;
            }
        }
        if s.duration > 0.0 && self.duration <= 0.0 {
            self.set_duration(s.duration);
            changed = true;
        }
        if let Some(at) = s.first_frame_at {
            let mut p = self.perf.borrow_mut();
            if p.first_video_frame_ms_since_process.is_none() {
                let main_at = p.main_at.unwrap_or(at);
                p.first_video_frame_ms_since_process =
                    Some(p.main_ms_since_process + (at - main_at).as_secs_f64() * 1000.0);
                changed = true;
            }
        }
        let playing = !s.paused;
        if playing != self.playing {
            self.playing = playing;
            changed = true;
        }
        let settled = match self.pending_seek {
            Some((target, at)) => (s.time_pos - target).abs() < 0.02 || at.elapsed() > Duration::from_millis(800),
            None => true,
        };
        if settled {
            self.pending_seek = None;
            if (s.time_pos - self.position).abs() > 1e-4 {
                self.position = s.time_pos;
                changed = true;
                if self.playing {
                    self.follow_playhead();
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// 再生中は再生位置が表示範囲の外へ出たらページ送りする。
    fn follow_playhead(&mut self) {
        if self.position > self.view_start + self.view_len || self.position < self.view_start {
            self.view_start = (self.position - self.view_len * 0.1).max(0.0);
            self.clamp_view();
        }
    }

    fn seek(&mut self, t: f64, exact: bool, cx: &mut Context<Self>) {
        let t = t.clamp(0.0, self.duration.max(0.0));
        self.position = t;
        self.pending_seek = Some((t, Instant::now()));
        if let Some(mpv) = &self.mpv {
            mpv.send(if exact { Cmd::SeekAbsolute(t) } else { Cmd::SeekAbsolute(t) });
        }
        cx.notify();
    }

    /// 一時停止中は mpv の frame-step / frame-back-step（正確な 1 コマ）。再生中は 1/fps だけシーク。
    fn frame_step(&mut self, dir: i32, step: f64, cx: &mut Context<Self>) {
        match &self.mpv {
            Some(mpv) if !self.playing => {
                mpv.send(Cmd::FrameStep(dir));
                self.pending_seek = None;
            }
            _ => self.seek(self.position + dir as f64 * step, true, cx),
        }
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Some(mpv) = &self.mpv {
            mpv.send(Cmd::TogglePause);
            self.playing = !self.playing;
            cx.notify();
        }
    }

    fn clamp_view(&mut self) {
        let d = self.duration.max(0.001);
        let min_len = (d / 400.0).max(0.25);
        self.view_len = self.view_len.clamp(min_len.min(d), d);
        self.view_start = self.view_start.clamp(0.0, (d - self.view_len).max(0.0));
    }

    fn zoom_at(&mut self, factor: f64, anchor_t: f64) {
        let frac = ((anchor_t - self.view_start) / self.view_len).clamp(0.0, 1.0);
        self.view_len *= factor;
        self.clamp_view();
        self.view_start = anchor_t - frac * self.view_len;
        self.clamp_view();
    }

    fn select(&mut self, idx: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = idx;
        let name = idx.and_then(|i| self.clips.get(i)).map(|c| c.name.clone()).unwrap_or_default();
        self.syncing_name = true;
        self.name_input.update(cx, |s, cx| s.set_value(name, window, cx));
        self.syncing_name = false;
        cx.notify();
    }

    fn on_name_event(
        &mut self,
        state: &Entity<InputState>,
        _ev: &gpui_kit::component::input::InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.syncing_name {
            return;
        }
        let value = state.read(cx).value();
        if let Some(clip) = self.selected.and_then(|i| self.clips.get_mut(i)) {
            if clip.name != value {
                clip.name = value;
                cx.notify();
            }
        }
    }

    // ── I/O（ui-spec §4.1 の簡略版。安全境界への吸着は索引の境界一覧が CLI に無いため未実装）
    fn mark_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.position;
        match self.selected.and_then(|i| self.clips.get(i).map(|c| (i, c.clone()))) {
            Some((i, c)) if t < c.end => self.clips[i].start = t,
            _ => {
                let n = self.clips.len() + 1;
                self.clips.push(Clip {
                    name: format!("クリップ {n:02}").into(),
                    start: t,
                    end: (t + 5.0).min(self.duration),
                });
                self.clips.sort_by(|a, b| a.start.total_cmp(&b.start));
                let idx = self.clips.iter().position(|c| c.start == t);
                self.select(idx, window, cx);
            }
        }
        cx.notify();
    }

    fn mark_out(&mut self, cx: &mut Context<Self>) {
        let t = self.position;
        if let Some(i) = self.selected {
            if t > self.clips[i].start {
                self.clips[i].end = t;
            } else {
                self.notice = Some("開始より前は終了にできません".into());
            }
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_input.read(cx).focus_handle(cx).is_focused(window) {
            if ev.keystroke.key == "escape" {
                self.focus.focus(window, cx);
            }
            return;
        }
        let k = &ev.keystroke;
        let shift = k.modifiers.shift;
        let step = if let Some(info) = &self.info {
            1.0 / info.fps.parse::<f64>().unwrap_or(60.0).max(1.0)
        } else {
            1.0 / 60.0
        };
        match k.key.as_str() {
            "space" => self.toggle_play(cx),
            "left" if shift => self.seek(self.position - 1.0, true, cx),
            "right" if shift => self.seek(self.position + 1.0, true, cx),
            "left" => self.frame_step(-1, step, cx),
            "right" => self.frame_step(1, step, cx),
            "home" => self.seek(0.0, true, cx),
            "end" => self.seek(self.duration, true, cx),
            "i" => self.mark_in(window, cx),
            "o" => self.mark_out(cx),
            "escape" => self.select(None, window, cx),
            "=" | "+" => {
                self.zoom_at(0.5, self.position);
                cx.notify();
            }
            "-" => {
                self.zoom_at(2.0, self.position);
                cx.notify();
            }
            "0" => {
                self.view_start = 0.0;
                self.view_len = self.duration;
                cx.notify();
            }
            "delete" => {
                if let Some(i) = self.selected {
                    self.clips.remove(i);
                    self.select(None, window, cx);
                }
            }
            "enter" if k.modifiers.control => {
                self.notice = Some("試作のため保存は行いません".into());
                cx.notify();
            }
            _ => {}
        }
    }

    fn time_at_x(&self, x: Pixels) -> f64 {
        let b = self.timeline_bounds.get();
        let w = f32::from(b.size.width).max(1.0) as f64;
        let frac = (f32::from(x - b.origin.x) as f64 / w).clamp(0.0, 1.0);
        self.view_start + frac * self.view_len
    }

    /// 表示範囲内の位置（0..1）。レイアウト幅に依らないので、リサイズ直後の 1 フレームもずれない
    fn frac_of(&self, t: f64) -> f32 {
        ((t - self.view_start) / self.view_len) as f32
    }

    fn x_of(&self, t: f64, width: f32) -> f32 {
        ((t - self.view_start) / self.view_len * width as f64) as f32
    }

    fn go_sibling(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(src) = &self.source else { return };
        let Some(i) = self.siblings.iter().position(|p| p == src) else { return };
        let j = i as isize + delta;
        if j < 0 || j as usize >= self.siblings.len() {
            return;
        }
        let next = self.siblings[j as usize].clone();
        self.open(next, window, cx);
    }
}

// ───────────────────────────── 描画 ─────────────────────────────

fn label(text: impl Into<SharedString>) -> Div {
    div().text_size(t::T12).text_color(t::text_3()).child(text.into())
}

/// キーの表示（I / O / Ctrl+Enter）。gpui-component の Kbd より一段大きく、等幅で揃える
fn key(text: &'static str, mono: SharedString) -> Div {
    div()
        .h(px(20.))
        .min_w(px(20.))
        .px(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(t::R4)
        .border_1()
        .border_color(t::line_strong())
        .font_family(mono)
        .text_size(t::T12)
        .text_color(t::text_2())
        .child(text)
}

fn stat(name: &'static str, value: impl Into<SharedString>) -> Div {
    h_flex()
        .gap(px(8.))
        .child(label(name))
        .child(div().text_size(t::T12).text_color(t::text_2()).child(value.into()))
}

fn chip(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(8.))
        .h(px(20.))
        .flex()
        .items_center()
        .rounded(t::R4)
        .bg(t::bg_raised())
        .border_1()
        .border_color(t::line())
        .text_size(t::T12)
        .text_color(t::text_2())
        .child(text.into())
}

impl Editor {
    fn render_title(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self
            .source
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let meta = self.info.as_ref().map(|i| {
            format!("{}×{}  {}fps  {}  {}", i.width, i.height, i.fps, i.video_codec, fmt_size(i.size_bytes as f64))
        });
        let pos = self
            .source
            .as_ref()
            .and_then(|s| self.siblings.iter().position(|p| p == s))
            .map(|i| format!("{} / {}", i + 1, self.siblings.len()))
            .unwrap_or_default();
        let _ = window;
        TitleBar::new().h(px(TITLE_H)).bg(t::bg_app()).border_color(t::line()).child(
            h_flex()
                .flex_1()
                .h_full()
                .pl(px(4.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .child(
                    h_flex()
                        .gap(px(12.))
                        .min_w_0()
                        .child(div().text_size(t::T13).font_weight(t::W500).text_color(t::text_1()).child("ClipTrim"))
                        .child(div().w(px(1.)).h(px(16.)).bg(t::line_strong()))
                        .child(
                            div()
                                .text_size(t::T13)
                                .text_color(t::text_1())
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(name),
                        )
                        .children(meta.map(|m| div().text_size(t::T12).text_color(t::text_3()).whitespace_nowrap().child(m))),
                )
                .child(
                    h_flex()
                        .gap(px(4.))
                        .child(
                            Button::new("prev")
                                .ghost()
                                .small()
                                .icon(IconName::ChevronLeft)
                                .tooltip("前の録画")
                                .on_click(cx.listener(|this, _, window, cx| this.go_sibling(-1, window, cx))),
                        )
                        .child(div().w(px(48.)).flex().justify_center().text_size(t::T12).text_color(t::text_2()).child(pos))
                        .child(
                            Button::new("next")
                                .ghost()
                                .small()
                                .icon(IconName::ChevronRight)
                                .tooltip("次の録画")
                                .on_click(cx.listener(|this, _, window, cx| this.go_sibling(1, window, cx))),
                        ),
                ),
        )
    }

    fn render_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let aspect = self
            .info
            .as_ref()
            .filter(|i| i.width > 0 && i.height > 0)
            .map(|i| i.width as f32 / i.height as f32)
            .unwrap_or(16.0 / 9.0);
        let entity = cx.entity();
        let airspace_test = self.opts.airspace_test;
        let message = self.video_error.clone().or_else(|| {
            if self.source.is_none() {
                Some("動画を開く: コマンドラインにファイルを指定".into())
            } else {
                None
            }
        });
        div()
            .id("stage")
            .relative()
            .flex_1()
            .min_h(px(120.))
            .bg(t::bg_stage())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)))
            .child(
                // 子 HWND の位置合わせ。prepaint でレイアウト結果（論理 px）を物理 px にして SetWindowPos
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                        let (mut w, mut h) = (bw, bw / aspect);
                        if h > bh {
                            h = bh;
                            w = bh * aspect;
                        }
                        let x = f32::from(bounds.origin.x) + (bw - w) / 2.0;
                        let y = f32::from(bounds.origin.y) + (bh - h) / 2.0;
                        // 端数は内側へ丸める（GPUI 側の 1px 線を踏まない）
                        let rect = PhysRect {
                            x: (x * scale).ceil() as i32,
                            y: (y * scale).ceil() as i32,
                            w: ((x + w) * scale).floor() as i32 - (x * scale).ceil() as i32,
                            h: ((y + h) * scale).floor() as i32 - (y * scale).ceil() as i32,
                        };
                        entity.update(cx, |this, _| {
                            if let Some(host) = this.video.as_mut() {
                                host.place(rect);
                                host.set_visible(this.source.is_some());
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(message.map(|m| {
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(t::T13)
                    .text_color(t::text_2())
                    .child(m)
            }))
            .when(airspace_test, |d| {
                // 空域問題の確認: 映像に重なる GPUI 要素（赤）。子 HWND の下に隠れるはず
                d.child(
                    div()
                        .absolute()
                        .top(px(40.))
                        .left(px(40.))
                        .w(px(360.))
                        .h(px(120.))
                        .rounded(t::R8)
                        .bg(rgb(0xD23C3C))
                        .text_color(rgb(0xFFFFFF))
                        .text_size(t::T16)
                        .p(px(16.))
                        .child("GPUI の要素（映像と重なる位置）"),
                )
            })
    }

    fn render_transport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.info.as_ref().and_then(|i| i.fps.parse::<f64>().ok()).unwrap_or(0.0);
        let frame = if fps > 0.0 { format!("#{}", (self.position * fps).floor() as u64) } else { String::new() };
        let target = self
            .selected
            .and_then(|i| self.clips.get(i))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "新しいクリップ".into());
        let mono = cx.theme_mono_family();
        h_flex()
            .h(px(TRANSPORT_H))
            .flex_shrink_0()
            .px(px(12.))
            .gap(px(4.))
            .bg(t::bg_app())
            .border_t_1()
            .border_color(t::line())
            .child(
                Button::new("play")
                    .ghost()
                    .icon(if self.playing { IconName::Pause } else { IconName::Play })
                    .tooltip(if self.playing { "一時停止  Space" } else { "再生  Space" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
            )
            .child(
                Button::new("back")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .tooltip("1コマ戻る  ←")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let step = 1.0 / this.info.as_ref().and_then(|i| i.fps.parse::<f64>().ok()).unwrap_or(60.0);
                        this.frame_step(-1, step, cx)
                    })),
            )
            .child(
                Button::new("fwd")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronRight)
                    .tooltip("1コマ進む  →")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let step = 1.0 / this.info.as_ref().and_then(|i| i.fps.parse::<f64>().ok()).unwrap_or(60.0);
                        this.frame_step(1, step, cx)
                    })),
            )
            .child(
                h_flex()
                    .ml(px(8.))
                    .gap(px(8.))
                    .items_baseline()
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(t::T16)
                            .text_color(t::text_1())
                            .child(fmt_time(self.position, true)),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(t::T12)
                            .text_color(t::text_3())
                            .child(format!("/ {}", fmt_time(self.duration, true))),
                    )
                    .child(div().font_family(mono.clone()).text_size(t::T12).text_color(t::text_3()).child(frame)),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(label("I/O の対象"))
                    .child(
                        div()
                            .px(px(8.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded(t::R4)
                            .bg(t::bg_raised())
                            .border_1()
                            .border_color(t::line_strong())
                            .text_size(t::T12)
                            .text_color(t::text_1())
                            .child(target),
                    )
                    .child(key("I", mono.clone()))
                    .child(key("O", mono.clone())),
            )
    }

    fn render_timeline(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let bounds_cell = self.timeline_bounds.clone();
        let width = f32::from(self.timeline_bounds.get().size.width).max(1.0);
        let (vs, vl, d) = (self.view_start, self.view_len, self.duration.max(0.001));
        let mono = cx.theme_mono_family();
        let _ = window;

        // 目盛り
        let target_px = 96.0;
        let steps = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0];
        let step = steps
            .iter()
            .copied()
            .find(|s| (*s / vl) * width as f64 >= target_px)
            .unwrap_or(600.0);
        let first = (vs / step).floor() as i64;
        let last = ((vs + vl) / step).ceil() as i64;
        let with_ms = step < 1.0;
        let mut ruler_labels = Vec::new();
        for k in first..=last {
            let tt = k as f64 * step;
            let x = self.x_of(tt, width);
            let fx = self.frac_of(tt);
            if x < -40.0 || x > width {
                continue;
            }
            let text = if with_ms { format!("{}:{:04.1}", (tt / 60.0).floor() as u64, tt % 60.0) } else { fmt_time(tt, false) };
            ruler_labels.push(
                div()
                    .absolute()
                    .left(relative(fx)).ml(px(4.))
                    .top(px(4.))
                    .font_family(mono.clone())
                    .text_size(t::T12)
                    .text_color(t::text_3())
                    .child(text),
            );
        }

        // サムネイル（時間軸に揃えたスロット）
        let slot_w = THUMB_H * 16.0 / 9.0;
        let slot_dur = vl * slot_w as f64 / width as f64;
        let mut thumbs = Vec::new();
        {
            let a = self.assets.lock().unwrap();
            if !a.thumbs.is_empty() && slot_dur > 0.0 {
                let k0 = (vs / slot_dur).floor() as i64;
                let k1 = ((vs + vl) / slot_dur).ceil() as i64;
                for k in k0..=k1 {
                    let t0 = k as f64 * slot_dur;
                    if t0 > d {
                        break;
                    }
                    let center = t0 + slot_dur / 2.0;
                    let idx = a.thumbs.partition_point(|(tt, _)| *tt < center);
                    let pick = match (idx.checked_sub(1).and_then(|i| a.thumbs.get(i)), a.thumbs.get(idx)) {
                        (Some(l), Some(r)) => if center - l.0 < r.0 - center { l } else { r },
                        (Some(l), None) => l,
                        (None, Some(r)) => r,
                        _ => continue,
                    };
                    
                    thumbs.push(
                        img(pick.1.clone())
                            .absolute()
                            .left(relative(self.frac_of(t0)))
                            .top(px(0.))
                            .w(relative((slot_dur / vl) as f32))
                            .h(px(THUMB_H))
                            .object_fit(ObjectFit::Cover),
                    );
                }
            }
        }

        // クリップ
        let lane_top = RULER_H + THUMB_H + LANE_GAP;
        let clips: Vec<_> = self
            .clips
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let x0 = self.x_of(c.start, width);
                let x1 = self.x_of(c.end, width);
                let selected = self.selected == Some(i);
                let w = (x1 - x0).max(2.0);
                div()
                    .absolute()
                    .left(relative(self.frac_of(c.start)))
                    .top(px(lane_top))
                    .w(relative(self.frac_of(c.end) - self.frac_of(c.start))).min_w(px(w.min(2.0)))
                    .h(px(LANE_H))
                    .rounded(t::R4)
                    .border_1()
                    .overflow_hidden()
                    .when(selected, |d| d.bg(t::accent_soft()).border_color(t::accent()))
                    .when(!selected, |d| d.bg(t::clip_fill()).border_color(t::clip_border()))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .child(
                        div()
                            .text_size(t::T12)
                            .font_weight(if selected { t::W500 } else { t::W400 })
                            .text_color(if selected { t::text_1() } else { t::text_2() })
                            .whitespace_nowrap()
                            .child(c.name.clone()),
                    )
            })
            .collect();

        // 選択中クリップの帯（全段）
        let band = self.selected.and_then(|i| self.clips.get(i)).map(|c| {
            let x0 = self.x_of(c.start, width);
            let x1 = self.x_of(c.end, width);
            div()
                .absolute()
                .left(relative(self.frac_of(c.start)))
                .top(px(RULER_H))
                .w(relative(self.frac_of(c.end) - self.frac_of(c.start))).min_w(px((x1 - x0).min(1.0)))
                .h(px(THUMB_H + LANE_GAP + LANE_H + LANE_GAP + WAVE_H))
                .bg(t::accent_band())
        });

        // 再生位置
        
        let content_h = RULER_H + THUMB_H + LANE_GAP + LANE_H + LANE_GAP + WAVE_H;
        let playhead = div()
            .absolute()
            .left(relative(self.frac_of(self.position))).ml(px(-1.))
            .top(px(0.))
            .w(px(2.))
            .h(px(content_h))
            .bg(t::accent())
            .child(div().absolute().left(px(-4.)).top(px(0.)).w(px(10.)).h(px(8.)).rounded(px(2.)).bg(t::accent()));

        // スクロールバー
        let sb_left = (vs / d) as f32 * width;
        let sb_w = ((vl / d) as f32 * width).max(24.0);
        let full_view = vl >= d - 1e-6;

        // 波形とスクロールバーは canvas で描く
        let peaks_assets = self.assets.clone();
        let clip_ranges: Vec<(f64, f64)> = self.clips.iter().map(|c| (c.start, c.end)).collect();
        let wave_top = lane_top + LANE_H + LANE_GAP;
        let perf = self.perf.clone();

        let ent_down = entity.clone();
        let header = self.render_timeline_header(cx);
        v_flex()
            .id("timeline")
            .flex_shrink_0()
            .h(px(TIMELINE_H))
            .bg(t::bg_panel())
            .border_t_1()
            .border_color(t::line())
            .child(header)
            .child(
                div().flex_1().min_h_0().px(px(TL_PAD_X)).py(px(TL_PAD_Y)).child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        let delta = ev.delta.pixel_delta(px(16.));
                        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                        if ev.modifiers.shift || dx.abs() > dy.abs() {
                            let w = f32::from(this.timeline_bounds.get().size.width).max(1.0) as f64;
                            let amount = if dx.abs() > dy.abs() { dx } else { dy } as f64;
                            this.view_start -= amount / w * this.view_len;
                            this.clamp_view();
                        } else {
                            let anchor = this.time_at_x(ev.position.x);
                            let factor = (1.0015f64).powf(-dy as f64);
                            this.zoom_at(factor, anchor);
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            let b = this.timeline_bounds.get();
                            let y = f32::from(ev.position.y - b.origin.y);
                            let x = f32::from(ev.position.x - b.origin.x);
                            let w = f32::from(b.size.width);
                            let t = this.time_at_x(ev.position.x);
                            let lane_top = RULER_H + THUMB_H + LANE_GAP;
                            let scroll_top = lane_top + LANE_H + LANE_GAP + WAVE_H + LANE_GAP;
                            this.focus.focus(window, cx);
                            if y >= scroll_top {
                                let d = this.duration.max(0.001);
                                let t_abs = (x / w) as f64 * d;
                                let inside = t_abs >= this.view_start && t_abs <= this.view_start + this.view_len;
                                let grab = if inside { t_abs - this.view_start } else { this.view_len / 2.0 };
                                this.drag = Some(Drag::Scroll { grab_offset: grab });
                                this.view_start = t_abs - grab;
                                this.clamp_view();
                                cx.notify();
                                return;
                            }
                            if (lane_top..lane_top + LANE_H).contains(&y) {
                                // 端（±6px）はハンドル、内側は選択
                                let hit = this.clips.iter().enumerate().find_map(|(i, c)| {
                                    let x0 = this.x_of(c.start, w);
                                    let x1 = this.x_of(c.end, w);
                                    if (x - x0).abs() <= 6.0 {
                                        Some((i, Some(Drag::EdgeStart(i))))
                                    } else if (x - x1).abs() <= 6.0 {
                                        Some((i, Some(Drag::EdgeEnd(i))))
                                    } else if x > x0 && x < x1 {
                                        Some((i, None))
                                    } else {
                                        None
                                    }
                                });
                                match hit {
                                    Some((i, drag)) => {
                                        this.select(Some(i), window, cx);
                                        this.drag = drag;
                                        return;
                                    }
                                    // 空き部分: 対象を「新しいクリップ」に戻してシーク
                                    None => this.select(None, window, cx),
                                }
                            }
                            this.drag = Some(Drag::Seek);
                            this.seek(t, false, cx);
                        }),
                    )
                    .child(
                        // 背景の canvas: 境界の記録、目盛り線、波形、スクロールバー、ドラッグの追跡
                        canvas(
                            move |bounds, window, _| {
                                // 目盛り・サムネイル・クリップは前フレームの幅で並べているので、
                                // 幅が変わったら次のフレームを描き直す（リサイズ・最大化・DPI 変更）
                                let old = bounds_cell.replace(bounds);
                                if old.size != bounds.size {
                                    window.refresh();
                                }
                                bounds
                            },
                            move |_, bounds, window, _cx| {
                                let w = f32::from(bounds.size.width);
                                let o = bounds.origin;
                                let x_of = |tt: f64| ((tt - vs) / vl * w as f64) as f32;
                                // 目盛り
                                for k in first..=last {
                                    let x = x_of(k as f64 * step);
                                    if x < 0.0 || x > w {
                                        continue;
                                    }
                                    window.paint_quad(fill(
                                        Bounds::new(point(o.x + px(x), o.y), size(px(1.), px(RULER_H))),
                                        t::tick(),
                                    ));
                                    for m in 1..5 {
                                        let xm = x_of((k as f64 + m as f64 / 5.0) * step);
                                        if xm > 0.0 && xm < w {
                                            window.paint_quad(fill(
                                                Bounds::new(point(o.x + px(xm), o.y + px(RULER_H - 6.)), size(px(1.), px(6.))),
                                                t::line(),
                                            ));
                                        }
                                    }
                                }
                                // サムネイル帯の下地
                                window.paint_quad(fill(
                                    Bounds::new(point(o.x, o.y + px(RULER_H)), size(bounds.size.width, px(THUMB_H))),
                                    t::bg_raised(),
                                ));
                                // 波形（2px 列ごとの最大値）
                                let a = peaks_assets.lock().unwrap();
                                let mid = o.y + px(wave_top + WAVE_H / 2.0);
                                window.paint_quad(fill(
                                    Bounds::new(point(o.x, mid), size(bounds.size.width, px(1.))),
                                    t::line(),
                                ));
                                if !a.peaks.is_empty() {
                                    let col = 2.0f32;
                                    let n = (w / col).ceil() as usize;
                                    for c in 0..n {
                                        let t0 = vs + (c as f64 * col as f64) / w as f64 * vl;
                                        let t1 = vs + ((c + 1) as f64 * col as f64) / w as f64 * vl;
                                        let i0 = (t0 * media::PEAKS_PER_SEC) as usize;
                                        let i1 = ((t1 * media::PEAKS_PER_SEC).ceil() as usize).max(i0 + 1);
                                        if i0 >= a.peaks.len() {
                                            break;
                                        }
                                        let p = a.peaks[i0..i1.min(a.peaks.len())].iter().cloned().fold(0.0f32, f32::max);
                                        let hh = (p * (WAVE_H - 4.0)).max(1.0);
                                        let tc = (t0 + t1) / 2.0;
                                        let inside = clip_ranges.iter().any(|(s, e)| tc >= *s && tc <= *e);
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(o.x + px(c as f32 * col), mid - px(hh / 2.0)),
                                                size(px(col - 1.0), px(hh)),
                                            ),
                                            if inside { t::wave_in_clip() } else { t::wave() },
                                        ));
                                    }
                                }
                                drop(a);
                                // スクロールバー
                                let sb_y = o.y + px(wave_top + WAVE_H + LANE_GAP + 2.0);
                                window.paint_quad(
                                    fill(Bounds::new(point(o.x, sb_y), size(bounds.size.width, px(8.))), t::bg_raised())
                                        .corner_radii(px(4.)),
                                );
                                if !full_view {
                                    window.paint_quad(
                                        fill(Bounds::new(point(o.x + px(sb_left), sb_y), size(px(sb_w), px(8.))), t::line_strong())
                                            .corner_radii(px(4.)),
                                    );
                                }

                                // ドラッグはウィンドウ全体で追う
                                let ent = ent_down.clone();
                                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _window, cx| {
                                    if phase != DispatchPhase::Bubble || ev.pressed_button != Some(MouseButton::Left) {
                                        return;
                                    }
                                    ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                                });
                                let ent = ent_down.clone();
                                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                                    if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                                        return;
                                    }
                                    ent.update(cx, |this, cx| {
                                        if let Some(drag) = this.drag.take() {
                                            if drag == Drag::Seek {
                                                let p = this.position;
                                                this.seek(p, true, cx);
                                            }
                                            cx.notify();
                                        }
                                    });
                                });
                                let _ = &perf;
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(div().absolute().left_0().top(px(RULER_H)).w_full().h(px(THUMB_H)).overflow_hidden().children(thumbs))
                    .children(band)
                    .children(ruler_labels)
                    .children(clips)
                    .child(playhead),
                ),
            )
    }

    /// タイムライン上部の 1 行: 左に通知（ui-spec §2 の通知帯）、右に表示範囲と拡大・縮小
    fn render_timeline_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme_mono_family();
        let hint: SharedString = self
            .notice
            .clone()
            .unwrap_or_else(|| "ホイールで拡大・縮小  Shift+ホイールで移動".into());
        let has_notice = self.notice.is_some();
        h_flex()
            .h(px(TL_HEADER_H))
            .flex_shrink_0()
            .px(px(TL_PAD_X))
            .gap(px(8.))
            .border_b_1()
            .border_color(t::line())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(t::T12)
                    .text_color(if has_notice { t::text_1() } else { t::text_3() })
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(hint),
            )
            .child(
                div()
                    .font_family(mono)
                    .text_size(t::T12)
                    .text_color(t::text_3())
                    .child(format!("{} / {}", fmt_time(self.view_len, false), fmt_time(self.duration, false))),
            )
            .child(
                Button::new("zoom-out")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Minus)
                    .tooltip("縮小  -")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let p = this.position;
                        this.zoom_at(2.0, p);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("zoom-in")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .tooltip("拡大  +")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let p = this.position;
                        this.zoom_at(0.5, p);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("zoom-fit")
                    .ghost()
                    .xsmall()
                    .label("全体")
                    .tooltip("全体を表示  0")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view_start = 0.0;
                        this.view_len = this.duration;
                        cx.notify();
                    })),
            )
    }

    fn on_drag_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        let t = self.time_at_x(pos.x);
        match drag {
            Drag::Seek => self.seek(t, false, cx),
            Drag::Scroll { grab_offset } => {
                let b = self.timeline_bounds.get();
                let w = f32::from(b.size.width).max(1.0) as f64;
                let t_abs = (f32::from(pos.x - b.origin.x) as f64 / w) * self.duration;
                self.view_start = t_abs - grab_offset;
                self.clamp_view();
                cx.notify();
            }
            Drag::EdgeStart(i) => {
                if let Some(c) = self.clips.get_mut(i) {
                    c.start = t.min(c.end - 0.1).max(0.0);
                    let s = c.start;
                    self.seek(s, false, cx);
                }
            }
            Drag::EdgeEnd(i) => {
                if let Some(c) = self.clips.get_mut(i) {
                    c.end = t.max(c.start + 0.1).min(self.duration);
                    let e = c.end;
                    self.seek(e, false, cx);
                }
            }
        }
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let total: f64 = self.clips.iter().map(|c| c.end - c.start).sum();
        let bytes_per_sec = self
            .info
            .as_ref()
            .filter(|i| i.duration > 0.0)
            .map(|i| i.size_bytes as f64 / i.duration)
            .unwrap_or(0.0);
        let mono = cx.theme_mono_family();

        let cards = self.clips.iter().enumerate().map(|(i, c)| {
            let selected = self.selected == Some(i);
            let len = c.end - c.start;
            div()
                .id(("clip", i))
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(12.))
                .py(px(8.))
                .rounded(t::R8)
                .border_1()
                .cursor_pointer()
                .when(selected, |d| d.bg(t::bg_raised()).border_color(t::accent()))
                .when(!selected, |d| d.border_color(t::transparent()).hover(|s| s.bg(t::bg_raised())))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    this.select(Some(i), window, cx);
                    let start = this.clips[i].start;
                    this.seek(start, true, cx);
                    if ev.click_count() >= 2 {
                        if let Some(mpv) = &this.mpv {
                            mpv.send(Cmd::SetPause(false));
                        }
                    }
                }))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(t::T12)
                                .text_color(t::text_3())
                                .child(format!("{:02}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(t::T13)
                                .font_weight(t::W500)
                                .text_color(t::text_1())
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(c.name.clone()),
                        )
                        .child(div().text_size(t::T12).text_color(t::text_2()).child(fmt_dur(len))),
                )
                .child(
                    h_flex()
                        .pl(px(24.))
                        .gap(px(8.))
                        .justify_between()
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(t::T12)
                                .text_color(t::text_2())
                                .child(format!("{} – {}", fmt_time(c.start, true), fmt_time(c.end, true))),
                        )
                        .child(div().text_size(t::T12).text_color(t::text_3()).child(fmt_size(bytes_per_sec * len))),
                )
        });

        let source_rows: Vec<(SharedString, SharedString)> = match (&self.info, &self.info_error) {
            (Some(i), _) => {
                let mut rows: Vec<(SharedString, SharedString)> = vec![
                    ("映像".into(), format!("{} {}×{} {}fps", i.video_codec, i.width, i.height, i.fps).into()),
                    ("音声".into(), i.audio.clone().into()),
                    ("長さ".into(), fmt_time(i.duration, true).into()),
                    ("容量".into(), fmt_size(i.size_bytes as f64).into()),
                ];
                rows.push((
                    "安全境界".into(),
                    i.safe_boundary_count.map(|n| format!("{n} か所")).unwrap_or_else(|| "計算中".into()).into(),
                ));
                for issue in &i.issues {
                    rows.push(("注意".into(), issue.clone().into()));
                }
                rows.push((
                    "解析".into(),
                    format!(
                        "probe {} ms / index {}",
                        i.probe_ms,
                        i.index_ms.map(|m| format!("{m} ms")).unwrap_or_else(|| "…".into())
                    )
                    .into(),
                ));
                rows
            }
            (None, Some(e)) => vec![("解析".into(), e.clone().into())],
            _ => vec![("解析".into(), "解析中".into())],
        };
        let supported = self.info.as_ref().map(|i| i.supported);

        v_flex()
            .id("panel")
            .w(px(PANEL_W))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(t::bg_panel())
            .border_l_1()
            .border_color(t::line())
            .child(
                v_flex()
                    .px(px(16.))
                    .pt(px(16.))
                    .pb(px(12.))
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(div().text_size(t::T14).font_weight(t::W500).text_color(t::text_1()).child("クリップ"))
                            .child(chip(format!("{}件", self.clips.len()))),
                    )
                    .child(
                        div()
                            .text_size(t::T12)
                            .text_color(t::text_2())
                            .child(format!("合計 {}  ·  {}", fmt_dur(total), fmt_size(bytes_per_sec * total))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex_shrink_0()
                    .px(px(8.))
                    .pb(px(12.))
                    .child(v_flex().gap(px(4.)).children(cards)),
            )
            .child(
                v_flex()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(t::line())
                    .child(label("名前"))
                    .child(Input::new(&self.name_input).small()),
            )
            .child(
                v_flex()
                    .px(px(16.))
                    .pt(px(12.))
                    .pb(px(16.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(t::line())
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_size(t::T13).font_weight(t::W500).text_color(t::text_1()).child("元動画"))
                            .children(supported.map(|ok| chip(if ok { "対応" } else { "未対応" }))),
                    )
                    .children(source_rows.into_iter().map(|(k, v)| {
                        h_flex()
                            .gap(px(12.))
                            .child(div().w(px(64.)).flex_shrink_0().text_size(t::T12).text_color(t::text_3()).child(k))
                            .child(div().flex_1().min_w_0().text_size(t::T12).text_color(t::text_2()).child(v))
                    })),
            )
    }

    fn render_savebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let total: f64 = self.clips.iter().map(|c| c.end - c.start).sum();
        let bytes = self
            .info
            .as_ref()
            .filter(|i| i.duration > 0.0)
            .map(|i| i.size_bytes as f64 / i.duration * total)
            .unwrap_or(0.0);
        let out_dir = self.source.as_ref().and_then(|s| s.parent()).map(|p| p.join("Clips"));
        let free = out_dir.as_ref().and_then(|d| free_space(d.parent().unwrap_or(d)));
        h_flex()
            .h(px(SAVEBAR_H))
            .flex_shrink_0()
            .px(px(16.))
            .gap(px(16.))
            .bg(t::bg_app())
            .border_t_1()
            .border_color(t::line())
            .child(
                h_flex()
                    .gap(px(8.))
                    .min_w_0()
                    .child(label("保存先"))
                    .child(
                        div()
                            .text_size(t::T12)
                            .text_color(t::text_2())
                            .whitespace_nowrap()
                            .child(out_dir.map(|d| d.to_string_lossy().to_string()).unwrap_or_default()),
                    ),
            )
            .children(free.map(|f| stat("空き", fmt_size(f as f64))))
            .child(stat("保存後", format!("+{}", fmt_size(bytes))))
            .child(div().flex_1())
            .child(key("Ctrl+Enter", cx.theme_mono_family()))
            .child(
                Button::new("save")
                    .primary()
                    .label(format!("{}件を保存", self.clips.len()))
                    .disabled(self.clips.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notice = Some("試作のため保存は行いません".into());
                        cx.notify();
                    })),
            )
    }

    fn drive_bench(&mut self, window: &mut Window) {
        let ready = self.duration > 0.0 && {
            let a = self.assets.lock().unwrap();
            a.thumbs_ms.is_some() && a.wave_ms.is_some()
        };
        let Some(bench) = self.bench.as_mut() else { return };
        if !ready {
            window.request_animation_frame();
            return;
        }
        let d = self.duration;
        if bench.frame == 0 {
            let mut p = self.perf.borrow_mut();
            p.recording = true;
            p.work_ms.clear();
            p.interval_ms.clear();
        }
        // 0..180: 全体 → 1/60 までズームイン（再生位置付近）、180..360: パンしながらズームアウト
        let f = bench.frame as f64;
        let half = bench.frames as f64 / 2.0;
        let (len, center) = if f < half {
            let k = f / half;
            (d * (1.0 / 60.0f64).powf(k), d * 0.4)
        } else {
            let k = (f - half) / half;
            (d * (1.0 / 60.0f64).powf(1.0 - k), d * (0.4 + 0.3 * (k * std::f64::consts::PI).sin()))
        };
        bench.frame += 1;
        let finished = bench.frame > bench.frames;
        self.view_len = len;
        self.view_start = center - len / 2.0;
        self.clamp_view();
        if finished {
            let bench = self.bench.as_ref().unwrap();
            let mut p = self.perf.borrow_mut();
            p.recording = false;
            let mut work = p.work_ms.clone();
            let mut interval = p.interval_ms.clone();
            work.sort_by(f64::total_cmp);
            interval.sort_by(f64::total_cmp);
            let a = self.assets.lock().unwrap();
            let report = serde_json::json!({
                "frames": work.len(),
                "scale_factor": window.scale_factor(),
                "viewport": [f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)],
                "work_ms": { "p50": perf::percentile(&work, 0.5), "p95": perf::percentile(&work, 0.95), "max": work.last().copied().unwrap_or(0.0) },
                "interval_ms": { "p50": perf::percentile(&interval, 0.5), "p95": perf::percentile(&interval, 0.95), "max": interval.last().copied().unwrap_or(0.0) },
                "main_ms_since_process": p.main_ms_since_process,
                "first_paint_ms_since_process": p.first_paint_ms_since_process,
                "first_video_frame_ms_since_process": p.first_video_frame_ms_since_process,
                "thumbs": a.thumbs.len(),
                "thumbs_ms": a.thumbs_ms,
                "wave_ms": a.wave_ms,
                "probe_ms": self.info.as_ref().map(|i| i.probe_ms),
                "index_ms": self.info.as_ref().and_then(|i| i.index_ms),
                "index_inner_ms": self.info.as_ref().and_then(|i| i.index_inner_ms),
                "video_host_moves": self.video.as_ref().map(|v| v.moves),
                "video_host_rect": self.video.as_ref().map(|v| { let r = v.current(); [r.x, r.y, r.w, r.h] }),
                "video_host_screen_rect": self.video.as_ref().map(|v| { let r = v.screen_rect(); [r.x, r.y, r.w, r.h] }),
                "mpv_pid": self.mpv.as_ref().map(|m| m.pid),
                "mpv_ipc_rtt_ms": self.mpv.as_ref().map(|m| m.snapshot().last_rtt_ms),
            });
            let _ = std::fs::write(&bench.out, serde_json::to_string_pretty(&report).unwrap());
            let exit = bench.exit_after;
            drop(a);
            drop(p);
            self.bench = None;
            self.view_start = 0.0;
            self.view_len = d;
            if exit {
                std::process::exit(0);
            }
        } else {
            window.request_animation_frame();
        }
    }
}

trait MonoFamily {
    fn theme_mono_family(&self) -> SharedString;
}

impl<T> MonoFamily for Context<'_, T> {
    fn theme_mono_family(&self) -> SharedString {
        gpui_kit::component::Theme::global(self).mono_font_family.clone()
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.perf.borrow_mut().on_render_start();
        if self.bench.is_some() {
            self.drive_bench(window);
        }
        let scale = window.scale_factor();
        if (scale - self.last_scale).abs() > f32::EPSILON {
            self.last_scale = scale;
        }
        let perf = self.perf.clone();
        let ent = cx.entity();
        v_flex()
            .id("editor")
            .size_full()
            .bg(t::bg_app())
            .text_color(t::text_1())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(self.render_title(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(self.render_stage(cx))
                            .child(self.render_transport(cx)),
                    )
                    .child(self.render_panel(cx)),
            )
            .child(self.render_timeline(window, cx))
            .child(self.render_savebar(cx))
            .child(
                // 最後に描かれる要素: ここでフレームの作業時間を締める
                canvas(|_, _, _| {}, move |_, _, _, _| perf.borrow_mut().on_paint_end())
                    .absolute()
                    .size_0(),
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                ent.update(cx, |this, _| this.notice = None);
            })
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
