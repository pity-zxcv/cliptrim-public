//! GPUI の画面（design/mock/index.html v3）。状態は [`Model`]、Backend との受け渡しは
//! [`Controller`] が持ち、ここは描画と入力だけを扱う。
//!
//! 構成: ツールバー（自前キャプション）/ サイドバー（`side`）/ 中央（`review` か `tidy`、
//! 空の状態）/ 浮く部品（通知・ポップオーバー。この file）。

mod background;
mod fx;
mod glass;
mod paint;
mod perf;
mod review;
mod side;
mod tidy;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::frame::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::backend::Backend;
use crate::controller::{Controller, PlayerCmd};
use crate::model::{Key, Model, Pop, Screen, Toast};
use crate::player::{PhysRect, Player};
use crate::theme::{self, Palette};
use fx::HoverFx;
use paint::{Icon, ImageCache};
use perf::Bench;
pub use perf::Perf;

pub use perf::ms_since_process_start;
pub use perf::set_startup_report;

/// 画面が使う Backend（本物の `RealBackend` か、場面づくり用の `FakeBackend`）。
pub type AppBackend = Box<dyn Backend>;

/// 起動時の場面（スクリーンショット・計測用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scene {
    /// 提案を確かめる（確認再生が自動で始まる）。
    #[default]
    Review,
    /// 確認済み。
    Ready,
    /// 範囲 2 つ（確認済み）。
    Multi,
    /// 片付け。
    Tidy,
    /// フォルダー未選択。
    Empty,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Some(true) でダーク、Some(false) でライトに固定。None はシステムに従う。
    pub dark: Option<bool>,
    pub scene: Scene,
    pub background: bool,
    /// 最大化で開く（GPU 計測用。restore サイズは `size`）。
    pub maximized: bool,
    pub size: (f32, f32),
    pub pos: Option<(f32, f32)>,
    pub bench: Option<PathBuf>,
    pub exit_after_bench: bool,
    /// 最初の paint が終わった時点のプロセス生成からの ms を書く（配布物計測用）。
    pub startup_report: Option<PathBuf>,
    /// 確認再生の進みを止める（スクリーンショット用）。
    pub preview_at: Option<f64>,
    /// 録画を開いたあと、この割合の位置へシークして止める（GPU 計測用）。
    pub pause_at: Option<f64>,
    /// 録画を開いたあと、この割合の位置から通常再生する（GPU 計測用）。
    pub play_at: Option<f64>,
    /// mpv を使わず合成の映像だけにする。
    pub no_mpv: bool,
    /// Some(true/false) でガラスのオン/オフを固定。None は設定。
    pub glass: Option<bool>,
    /// タイムラインのこの割合の位置にポインタがあるものとする（ホバーの確認用）。
    pub hover: Option<f32>,
    pub pop: Option<Pop>,
    /// 起動後にこの番号の録画を開く（mpv の確認用）。
    pub open: Option<usize>,
    /// 実機確認の自動操作: 確認再生が済むたびに「保存して次へ」を押す（N 本まで）。
    /// 画面と同じゲート（`can_save`）を通る。
    pub auto_save: Option<u32>,
    /// 実機確認の自動操作: 保存し終えたら片付けを開き、照合が済んだら盛り上がりを「不要」にして
    /// 「N 本を削除」を押す（画面と同じゲート）。
    pub auto_delete: bool,
}

pub(crate) const SIDEBAR_W: f32 = 288.0;
pub(crate) const TOOLBAR_H: f32 = 48.0;

fn hwnd_of(window: &Window) -> isize {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// 浮く部品の出入り（opacity と 8px の移動）。
#[derive(Default)]
struct PopAnim {
    shown: Option<Pop>,
    since: f64,
    closing: bool,
}

pub struct AppView {
    pub(crate) ctl: Controller,
    pub(crate) m: Model,
    pub(crate) pal: Palette,
    focus: FocusHandle,
    pub(crate) player: Player,
    pub(crate) images: ImageCache,
    /// alhazen の描画: 最後に描いたフレームの画像とその pts（同じ pts では作り直さない）。
    pub(crate) video_img: Option<Arc<RenderImage>>,
    pub(crate) video_img_pts: Option<f64>,
    retired_video_imgs: Vec<Arc<RenderImage>>,
    pub(crate) ambient: background::Ambient,
    pub(crate) glass: bool,
    pub(crate) preanalysis: bool,
    pub(crate) fx: HoverFx,
    /// タイムライン（`.tl`）の位置と大きさ（前のフレーム）。
    pub(crate) tl_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// 映像に重なりうる部品の位置（空域の穴あけに使う。前のフレーム）。
    pub(crate) tip_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) pop_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 音量スライダー。
    pub(crate) vol_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) vol_drag: bool,
    /// ホバーのサムネイル（秒の 1/2 刻み）。
    pub(crate) hover_thumbs: fx::HoverThumbs,
    /// リプレイ一覧のスクロール（見えている行だけを組み立てる）。
    pub(crate) side_scroll: ScrollHandle,
    pop_anim: PopAnim,
    toast_last: Option<Toast>,
    toast_gone_at: Option<f64>,
    perf: Rc<std::cell::RefCell<Perf>>,
    bench: Option<Bench>,
    opts: Options,
    /// 画面を起こす（Backend の通知・時刻の予約）。受け手は前景のタスク 1 つ。
    wake_tx: async_channel::Sender<()>,
    /// 予約してある起こしの時刻（ms）。それより早い予約が要るときだけ足す。
    wake_at: Option<f64>,
    /// `CLIPTRIM_DEBUG_REVIEW=1`: 確認再生の段の移り変わりを標準エラーへ（実機確認用）。
    review_log: Option<ReviewLog>,
    _tasks: Vec<Task<()>>,
    _subs: Vec<Subscription>,
}

impl AppView {
    pub fn new(
        backend: AppBackend,
        opts: Options,
        perf: Rc<std::cell::RefCell<Perf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let theme_dark = opts.dark.or(backend.settings().theme_dark);
        let pal = match theme_dark {
            Some(true) => Palette::dark(),
            Some(false) => Palette::light(),
            None => Palette::for_appearance(window.appearance()),
        };
        let settings = backend.settings();
        let glass0 = opts.glass.unwrap_or(settings.glass);
        let preanalysis0 = settings.highlight_preanalysis_enabled;
        let mut ctl = Controller::boxed(backend);
        // 通知が積まれたら起こす（溜まった合図は 1 つにまとまる）。
        let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
        let tx = wake_tx.clone();
        ctl.backend.set_waker(Arc::new(move || {
            let _ = tx.try_send(());
        }));
        let mut m = Model::new();
        m.preview_frozen_at = opts.preview_at;
        let mut player = Player::new(hwnd_of(window), opts.no_mpv);
        for c in ctl.init(&mut m) {
            player.handle(c);
        }
        let mut this = Self {
            ctl,
            m,
            pal,
            focus: cx.focus_handle(),
            player,
            images: ImageCache::default(),
            video_img: None,
            video_img_pts: None,
            retired_video_imgs: Vec::new(),
            ambient: background::Ambient::default(),
            glass: glass0,
            preanalysis: preanalysis0,
            fx: HoverFx::default(),
            tl_bounds: Rc::new(Cell::new(Bounds::default())),
            tip_bounds: Rc::new(Cell::new(None)),
            pop_bounds: Rc::new(Cell::new(None)),
            vol_bounds: Rc::new(Cell::new(Bounds::default())),
            vol_drag: false,
            hover_thumbs: fx::HoverThumbs::default(),
            side_scroll: ScrollHandle::new(),
            pop_anim: PopAnim::default(),
            toast_last: None,
            toast_gone_at: None,
            bench: opts
                .bench
                .clone()
                .map(|out| Bench::new(out, opts.exit_after_bench)),
            perf,
            opts: opts.clone(),
            wake_tx,
            wake_at: None,
            review_log: std::env::var("CLIPTRIM_DEBUG_REVIEW")
                .ok()
                .map(|v| ReviewLog {
                    all: v == "all",
                    ..ReviewLog::default()
                }),
            _tasks: Vec::new(),
            _subs: Vec::new(),
        };
        this.m.now_ms = this.ctl.now_ms();
        this.apply_scene();
        if !opts.background {
            this.focus.focus(window, cx);
        }
        if opts.dark.is_none() {
            this._subs
                .push(cx.observe_window_appearance(window, |this, window, cx| {
                    if this.opts.dark.is_none() {
                        this.pal = Palette::for_appearance(window.appearance());
                        cx.notify();
                    }
                }));
        }
        this.start_listening(wake_rx, cx);
        this.schedule_wake(cx);
        this
    }

    /// 起動時の場面を作る（`--scene`）。
    fn apply_scene(&mut self) {
        self.m.pop = self.opts.pop;
        match self.opts.scene {
            Scene::Review | Scene::Empty => {}
            Scene::Ready => self.m.finish_preview_now(),
            Scene::Multi => {
                self.m.seek(40.0);
                self.m.add_range();
                self.m.finish_preview_now();
                self.m.toast = None;
            }
            Scene::Tidy => self.m.enter_tidy(),
        }
        if let Some(i) = self.opts.open {
            self.m.open(i);
        }
        if let Some(f) = self.opts.pause_at {
            // 自動の確認再生を抑え、停止中の映像だけを出す。
            self.m.freeze_frame_at_fraction(f);
        }
        if let Some(f) = self.opts.play_at {
            // 確認再生は終わらないうちに止まってしまうので、計測は通常再生にする。
            self.m.finish_preview_now();
            let t = self.m.dur() * f.clamp(0.0, 1.0);
            self.m.seek(t);
            self.m.toggle_play();
        }
        self.flush();
    }

    pub(crate) fn now(&self) -> f64 {
        self.ctl.now_ms()
    }

    /// 起こされたときだけ Backend の通知を拾う（U1・U2 の 100ms ごとの見回りをやめた）。
    /// 起こすのは Backend の起こし口（裏のスレッドが通知を積んだ）と、[`Self::schedule_wake`] が
    /// 予約した時刻（通知の期限・時間で進む FakeBackend のジョブ）。再生中・確認再生中は
    /// 毎フレーム描くので、mpv の位置はそこで読む。
    fn start_listening(&mut self, rx: async_channel::Receiver<()>, cx: &mut Context<Self>) {
        self._tasks.push(cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this.update(cx, |v, cx| v.poll(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// 次に起きる必要がある時刻を予約する（予約済みより早いときだけ）。
    pub(crate) fn schedule_wake(&mut self, cx: &mut Context<Self>) {
        let now = self.now();
        let mut due: Option<f64> = None;
        let mut want = |t: f64| due = Some(due.map_or(t, |d: f64| d.min(t)));
        if !self.m.is_animating()
            && let Some(t) = self.m.next_deadline_ms()
        {
            want(t);
        }
        if let Some(d) = self.ctl.backend.next_poll() {
            want(now + d.as_secs_f64() * 1000.0);
        }
        if self.opts.auto_save.is_some_and(|n| n > 0) || self.opts.auto_delete {
            // 実機確認の自動操作だけは見回る。
            want(now + 100.0);
        }
        let Some(due) = due else { return };
        if self.wake_at.is_some_and(|w| w <= due + 1.0) {
            return;
        }
        self.wake_at = Some(due);
        let delay = Duration::from_secs_f64(((due - now).max(0.0) + 1.0) / 1000.0);
        let tx = self.wake_tx.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(delay).await;
            let _ = tx.try_send(());
        })
        .detach();
    }

    /// `--auto-save` / `--auto-delete`（実機確認用。押すボタンは利用者と同じ）。
    fn drive_auto(&mut self) -> bool {
        let mut acted = false;
        if let Some(n) = self.opts.auto_save
            && n > 0
            && self.m.screen == Screen::Review
            && self.m.can_save()
        {
            self.m.save_next();
            self.opts.auto_save = Some(n - 1);
            acted = true;
        }
        if self.opts.auto_delete && self.opts.auto_save == Some(0) {
            if self.m.screen != Screen::Tidy {
                self.m.enter_tidy();
                return true;
            }
            let rows = self.m.tidy_rows();
            if !rows.is_empty() && self.m.tidy_ready().len() == rows.len() {
                for i in rows {
                    while self.m.recs[i].blocking_attention().is_some() {
                        self.m.tidy_dismiss(i);
                    }
                }
                if self.m.tidy_delete() {
                    self.opts.auto_delete = false;
                }
                acted = true;
            }
        }
        acted
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.wake_at.is_some_and(|w| self.now() >= w) {
            self.wake_at = None;
        }
        let auto = self.drive_auto();
        let changed = self.ctl.pump(&mut self.m) || auto;
        let had_toast = self.m.toast.is_some();
        let now = self.now();
        if had_toast && !self.m.is_animating() {
            self.m.tick(now, self.player.time());
        }
        self.flush();
        if changed || had_toast != self.m.toast.is_some() {
            cx.notify();
        }
        self.schedule_wake(cx);
    }

    /// Model の作用を Backend・プレーヤーへ流す。
    pub(crate) fn flush(&mut self) {
        for _ in 0..4 {
            let fx = self.m.take_effects();
            if fx.is_empty() {
                break;
            }
            for c in self.ctl.apply(&mut self.m, fx) {
                if matches!(&c, PlayerCmd::Unload) {
                    if let Some(img) = self.video_img.take() {
                        self.retired_video_imgs.push(img);
                    }
                    self.video_img_pts = None;
                }
                self.player.handle(c);
            }
        }
    }

    /// 入力で Model を変えたあと。
    pub(crate) fn after(&mut self, cx: &mut Context<Self>) {
        self.flush();
        cx.notify();
        self.schedule_wake(cx);
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.control && !k.modifiers.alt {
            // Ctrl+Z / Ctrl+Y（Ctrl+Shift+Z）: 範囲の編集を戻す・やり直す（ui-spec v4 §13.1-8）。
            let key = match (k.key.as_str(), k.modifiers.shift) {
                ("z", false) => Key::Undo,
                ("z", true) | ("y", _) => Key::Redo,
                _ => return,
            };
            self.m.key(key);
            cx.stop_propagation();
            self.after(cx);
            return;
        }
        if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
            return;
        }
        let shift = k.modifiers.shift;
        let ch = k.key_char.as_deref();
        let key = match (k.key.as_str(), ch) {
            ("space", _) => Key::Space,
            ("enter", _) => Key::Enter,
            ("i", _) => Key::I,
            ("o", _) => Key::O,
            ("left", _) => Key::Left { shift },
            ("right", _) => Key::Right { shift },
            ("n", _) => Key::N,
            ("+", _) | ("insert", _) | (_, Some("+")) => Key::Plus,
            ("delete", _) => Key::Delete,
            ("tab", _) => Key::Tab { shift },
            ("m", _) => Key::M,
            ("up", _) => Key::Up,
            ("down", _) => Key::Down,
            ("?", _) | (_, Some("?")) => Key::Question,
            ("escape", _) => Key::Escape,
            _ => return,
        };
        self.m.key(key);
        cx.stop_propagation();
        self.after(cx);
    }

    pub(crate) fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("フォルダーを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                for c in v.ctl.pick_folder(&mut v.m, dir) {
                    v.player.handle(c);
                }
                v.after(cx);
            });
        })
        .detach();
    }

    /// 保存先を選び直す（ui-spec v4 §13.1-7）。
    pub(crate) fn pick_output_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("保存先を選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.ctl.pick_output_dir(&mut v.m, Some(dir));
                v.after(cx);
            });
        })
        .detach();
    }

    /// 映像に重なる部品の矩形（物理 px）。mpv の子 HWND から抜く。
    pub(crate) fn overlay_cutouts(&self, scale: f32) -> Vec<PhysRect> {
        let to_phys = |b: Bounds<Pixels>| PhysRect {
            x: (f32::from(b.origin.x) * scale).floor() as i32,
            y: (f32::from(b.origin.y) * scale).floor() as i32,
            w: (f32::from(b.size.width) * scale).ceil() as i32 + 1,
            h: (f32::from(b.size.height) * scale).ceil() as i32 + 1,
        };
        let mut v = Vec::new();
        if self.m.hover.is_some()
            && let Some(b) = self.tip_bounds.get()
        {
            v.push(to_phys(b));
        }
        if self.pop_anim.shown.is_some()
            && let Some(b) = self.pop_bounds.get()
        {
            v.push(to_phys(b));
        }
        v
    }
}

// ───────────────────────── 共通の部品 ─────────────────────────

/// ボタンの種類（`.btn` / `.primary` / `.danger` / `.plain`）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Btn {
    Normal,
    Primary,
    Danger,
    Plain,
}

/// ボタンの大きさ（`.btn` 32 / `.lg` 44 / 片付けの行の 28）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BtnSize {
    Sm,
    Md,
    Lg,
}

impl AppView {
    /// `.btn`。ホバーの色は 150ms で移る。無効は不透明度 .4 で押せない。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn button(
        &self,
        id: &'static str,
        kind: Btn,
        size: BtnSize,
        label: impl Into<SharedString>,
        hint: Option<&'static str>,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = &self.pal;
        let k = if enabled { self.fx.k(id) } else { 0.0 };
        let (bg, bg_h, fg, fg_h, weight) = match kind {
            Btn::Normal => (p.fill_2, p.fill_3, p.label, p.label, theme::W500),
            Btn::Primary => (
                p.primary_bg,
                p.primary_hover,
                p.primary_fg,
                p.primary_fg,
                theme::W500,
            ),
            Btn::Danger => (
                p.red,
                theme::mix(p.red, theme::hex(0x000000), 0.06),
                p.on_color,
                p.on_color,
                theme::W500,
            ),
            Btn::Plain => (
                theme::alpha(p.fill_2, 0.0),
                p.fill_2,
                p.label_2,
                p.label,
                theme::W400,
            ),
        };
        let (h, r, pad, ts) = match size {
            BtnSize::Sm => (28.0, theme::R8, 12.0, theme::T12),
            BtnSize::Md => (32.0, theme::R8, 16.0, theme::T13),
            BtnSize::Lg => (44.0, theme::R10, 20.0, theme::T14),
        };
        let fg_now = theme::mix(fg, fg_h, k);
        let mut el = div()
            .id(id)
            .h(px(h))
            .px(px(pad))
            .rounded(r)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .flex_shrink_0()
            .bg(theme::mix(bg, bg_h, k))
            .text_color(fg_now)
            .text_size(ts)
            .font_weight(weight)
            .whitespace_nowrap()
            .child(label.into())
            .when_some(hint, |d, hint| {
                d.child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(theme::T12)
                        .font_weight(theme::W400)
                        .text_color(theme::alpha(fg_now, 0.6))
                        .child(hint),
                )
            });
        if enabled {
            el = el
                .cursor_pointer()
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    this.fx.set(id, *h);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    /// ツールバーの小さな丸ボタン（`.pill`）。押してもポップオーバーを閉じない。
    fn pill(
        &self,
        id: &'static str,
        content: impl IntoElement,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = &self.pal;
        let k = self.fx.k(id);
        div()
            .id(id)
            .h(px(28.))
            .px(px(8.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(theme::T12)
            .text_color(theme::mix(p.label_2, p.label, k))
            .bg(theme::mix(theme::alpha(p.fill_2, 0.0), p.fill_2, k))
            .cursor_pointer()
            .child(content)
            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                this.fx.set(id, *h);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
    }

    /// 点（6px の丸）。
    pub(crate) fn dot(color: Hsla) -> Div {
        div()
            .w(px(6.))
            .h(px(6.))
            .rounded(px(3.))
            .bg(color)
            .flex_shrink_0()
    }

    // ───────────────────────── ツールバー ─────────────────────────

    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let title = match (self.m.screen, self.m.rec()) {
            (Screen::Review, Some(r)) => Some((
                r.title(),
                format!(
                    "{}・{}{}",
                    crate::model::fmt_time(r.dur, false),
                    crate::model::fmt_bytes(r.size as f64),
                    self.m
                        .video_label
                        .as_ref()
                        .map(|v| format!("・{v}"))
                        .unwrap_or_default()
                ),
            )),
            _ => None,
        };
        // 学習のピル: 無効なら出さない、収集中は灰色の点（ui-spec v4 §13.1-13）。
        let learning = self
            .ctl
            .assets
            .learning
            .as_ref()
            .filter(|l| l.enabled)
            .map(|l| (l.status.example_count, l.is_collecting()));
        let caption = |id: &'static str, icon: Icon, area: WindowControlArea, close: bool| {
            div()
                .id(id)
                .w(px(46.))
                .h(px(TOOLBAR_H))
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| {
                    if close {
                        s.bg(p.close_hover)
                    } else {
                        s.bg(p.fill_2)
                    }
                })
                .child(paint::icon(icon, 10.0, p.label_2))
        };
        h_flex()
            .h(px(TOOLBAR_H))
            .flex_shrink_0()
            .child(
                div()
                    .w(px(SIDEBAR_W))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .pl(px(24.))
                    .window_control_area(WindowControlArea::Drag)
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(16.))
                            .h(px(16.))
                            .rounded(theme::R4)
                            .border_2()
                            .border_color(p.trim),
                    )
                    .child(
                        div()
                            .font_family(theme::FONT_DISPLAY)
                            .text_size(theme::T14)
                            .line_height(px(20.))
                            .font_weight(theme::W500)
                            .child("ClipTrim"),
                    ),
            )
            .child(
                h_flex()
                    .id("tb-mid")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(32.))
                    .gap(px(12.))
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .when_some(title, |d, (name, meta)| {
                        d.child(
                            div()
                                .min_w_0()
                                .font_weight(theme::W500)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(theme::T12)
                                .text_color(p.label_3)
                                .whitespace_nowrap()
                                .child(meta),
                        )
                    }),
            )
            .child(
                h_flex()
                    .h_full()
                    .gap(px(4.))
                    .flex_shrink_0()
                    .when_some(learning, |d, (count, collecting)| {
                        d.child(
                            self.pill(
                                "pill-learn",
                                h_flex()
                                    .gap(px(8.))
                                    .child(Self::dot(if collecting { p.label_3 } else { p.green }))
                                    .child(format!("学習 {count} 本")),
                                cx,
                                |this, _, cx| {
                                    this.m.toggle_pop(Pop::Learn);
                                    cx.notify();
                                },
                            ),
                        )
                    })
                    .child(self.pill("pill-keys", div().child("?"), cx, |this, _, cx| {
                        this.m.toggle_pop(Pop::Keys);
                        cx.notify();
                    }))
                    .child(self.theme_switch(cx))
                    .child(
                        h_flex()
                            .ml(px(4.))
                            .h_full()
                            .child(caption(
                                "cap-min",
                                Icon::Minimize,
                                WindowControlArea::Min,
                                false,
                            ))
                            .child(caption(
                                "cap-max",
                                Icon::Maximize,
                                WindowControlArea::Max,
                                false,
                            ))
                            .child(caption(
                                "cap-close",
                                Icon::Close,
                                WindowControlArea::Close,
                                true,
                            )),
                    ),
            )
    }

    // ───────────────────────── 空の状態 ─────────────────────────

    fn render_empty(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        v_flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(
                div()
                    .w(px(64.))
                    .h(px(64.))
                    .mb(px(8.))
                    .rounded(px(16.))
                    .bg(p.fill)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(paint::icon(Icon::Film, 28.0, p.label_2)),
            )
            .child(
                div()
                    .font_family(theme::FONT_DISPLAY)
                    .text_size(theme::T20)
                    .line_height(px(28.))
                    .font_weight(theme::W500)
                    .child("リプレイのフォルダーを選ぶ"),
            )
            .child(
                div()
                    .max_w(px(400.))
                    .text_color(p.label_2)
                    .child("いつもの切り方を覚えて、最後の見どころだけを無劣化で残します"),
            )
            .child(div().mt(px(12.)).child(self.button(
                "empty-pick",
                Btn::Primary,
                BtnSize::Lg,
                "フォルダーを選ぶ",
                None,
                true,
                cx,
                |this, _, cx| this.pick_folder(cx),
            )))
    }

    // ───────────────────────── 浮く部品 ─────────────────────────

    /// 出入りの進み（0..1、ease 済み）。
    fn pop_progress(&mut self, now: f64) -> Option<(Pop, f32)> {
        let want = self.m.pop;
        let a = &mut self.pop_anim;
        if want != a.shown && !(a.closing && want.is_none()) {
            match want {
                Some(p) => {
                    a.shown = Some(p);
                    a.since = now;
                    a.closing = false;
                }
                None => {
                    a.closing = true;
                    a.since = now;
                }
            }
        }
        let shown = a.shown?;
        let k = ((now - a.since) / theme::T_POP_MS).clamp(0.0, 1.0);
        let e = theme::ease(k) as f32;
        if a.closing {
            if k >= 1.0 {
                a.shown = None;
                a.closing = false;
                return None;
            }
            Some((shown, 1.0 - e))
        } else {
            Some((shown, e))
        }
    }

    fn render_pop(
        &mut self,
        now: f64,
        window_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (pop, e) = self.pop_progress(now)?;
        let p = self.pal;
        let (right, width) = match pop {
            Pop::Learn => (160.0, 320.0),
            Pop::Keys => (120.0, 280.0),
        };
        let bounds_cell = self.pop_bounds.clone();
        let content = match pop {
            Pop::Learn => self.learn_content().into_any_element(),
            Pop::Keys => self.keys_content(cx).into_any_element(),
        };
        let mut el = div()
            .id("pop")
            .absolute()
            .left(px(window_w - right - width))
            .top(px(TOOLBAR_H - 8.0 * (1.0 - e)))
            .w(px(width))
            .p(px(16.))
            .relative()
            .overflow_hidden()
            .rounded(theme::R20)
            .opacity(e)
            .child(glass::surface(p, theme::R20, self.glass))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(content)
            .child(
                canvas(move |b, _, _| bounds_cell.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        el = el.shadow(vec![BoxShadow {
            color: p.float_shadow,
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }]);
        Some(el.into_any_element())
    }

    fn learn_content(&self) -> impl IntoElement + use<> {
        let p = self.pal;
        let info = self.ctl.assets.learning.clone();
        let count = info.as_ref().map(|l| l.status.example_count).unwrap_or(0);
        let hist = info
            .as_ref()
            .map(|l| l.keep_length_histogram.clone())
            .unwrap_or_default();
        let max = hist.iter().copied().max().unwrap_or(0).max(1);
        let band = info.as_ref().and_then(|l| l.typical_keep_seconds);
        let bounds = info.as_ref().and_then(|l| l.histogram_bounds_seconds);
        let typical = band
            .map(|(a, b)| format!("。残す長さはたいてい {a}〜{b} 秒です"))
            .unwrap_or_default();
        let collecting = info.as_ref().is_some_and(|l| l.is_collecting());
        // 棒 i が「たいてい」の帯に入るか（棒の区間と帯が重なる）。境界が分からなければ
        // 最頻の 6 割以上で代用する（モックの見た目）。
        let n = hist.len().max(1);
        let in_band = move |i: usize, v: u32| -> bool {
            match (bounds, band) {
                (Some((lo, hi)), Some((a, b))) if hi > lo => {
                    let w = (hi - lo) / n as f64;
                    let (s, e) = (lo + w * i as f64, lo + w * (i + 1) as f64);
                    s <= b as f64 + 0.5 && e >= a as f64 - 0.5
                }
                _ => v as f32 >= max as f32 * 0.6,
            }
        };
        let axis = |secs: f64| -> String {
            let secs = secs.max(0.0).round() as i64;
            if secs >= 60 && secs % 60 == 0 {
                format!("{} 分", secs / 60)
            } else if secs >= 60 {
                format!("{}:{:02}", secs / 60, secs % 60)
            } else {
                format!("{secs} 秒")
            }
        };
        let (axis_lo, axis_hi) = bounds
            .map(|(a, b)| (axis(a), axis(b)))
            .unwrap_or_else(|| ("10 秒".to_string(), "2 分".to_string()));
        let effectiveness = info.as_ref().and_then(|l| l.effectiveness.clone());
        let small = |text: String| {
            div()
                .text_size(theme::T12)
                .line_height(px(16.))
                .text_color(p.label_2)
                .child(text)
        };
        v_flex()
            .child(
                div()
                    .font_family(theme::FONT_DISPLAY)
                    .text_size(theme::T14)
                    .line_height(px(20.))
                    .font_weight(theme::W500)
                    .child("あなたの切り方"),
            )
            .child(
                small(if collecting && count < 3 {
                    format!("保存した {count} 本から、どこを残すかを覚え始めています")
                } else {
                    format!("保存した {count} 本から、どこを残すかを覚えています{typical}")
                })
                .mt(px(4.)),
            )
            .child(
                h_flex()
                    .mt(px(12.))
                    .h(px(48.))
                    .items_end()
                    .gap(px(2.))
                    .children(hist.iter().enumerate().map(|(i, &v)| {
                        // 「たいてい」の帯に入る棒を黄色にする。
                        let on = v > 0 && in_band(i, v);
                        div()
                            .flex_1()
                            .h(px(8.0 + v as f32 * 4.0))
                            .rounded_tl(theme::R2)
                            .rounded_tr(theme::R2)
                            .bg(if on { p.trim } else { p.fill_3 })
                    })),
            )
            .child(
                h_flex()
                    .mt(px(4.))
                    .justify_between()
                    .text_size(theme::T12)
                    .line_height(px(16.))
                    .text_color(p.label_3)
                    .child(axis_lo)
                    .child("残す長さ")
                    .child(axis_hi),
            )
            .when_some(effectiveness, |d, effectiveness| {
                let mut section = v_flex().mt(px(12.));
                if let Some(rate) = effectiveness.adoption_rate {
                    section = section.child(small(format!(
                        "直近 {} 本の採用率 {}%",
                        effectiveness.proposal_count,
                        (rate * 100.0).round() as i64
                    )));
                }
                if let Some(median) = effectiveness.correction_median_seconds {
                    section = section.child(small(format!("修正量の中央値 {median:.1} 秒")));
                }
                const SCALE_SECONDS: f64 = 5.0;
                d.child(
                    section
                        .child(
                            h_flex()
                                .mt(px(8.))
                                .h(px(28.))
                                .items_end()
                                .gap(px(2.))
                                .children(effectiveness.series.iter().map(|point| {
                                    // 5 秒を上限に固定する。0 秒でも薄い棒を残し、採用を黄色で示す。
                                    let seconds = point
                                        .correction_seconds
                                        .unwrap_or(0.0)
                                        .clamp(0.0, SCALE_SECONDS);
                                    let height = 4.0 + (seconds / SCALE_SECONDS * 24.0) as f32;
                                    div()
                                        .flex_1()
                                        .h(px(height))
                                        .rounded_tl(theme::R2)
                                        .rounded_tr(theme::R2)
                                        .bg(if point.excluded {
                                            theme::alpha(p.fill_3, 0.35)
                                        } else if point.accepted {
                                            p.trim
                                        } else {
                                            p.fill_3
                                        })
                                })),
                        )
                        .child(
                            h_flex()
                                .mt(px(4.))
                                .justify_between()
                                .text_size(theme::T12)
                                .line_height(px(16.))
                                .text_color(p.label_3)
                                .child("0 秒")
                                .child("修正量の推移")
                                .child("5 秒以上"),
                        ),
                )
            })
            .child(
                small("2 か所以上を残した録画は、ふだんと切り方が違うので学習に使いません".into())
                    .mt(px(8.)),
            )
    }

    fn keys_content(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        const KEYS: [(&[&str], &str); 10] = [
            (&["Enter"], "保存して次へ"),
            (&["Space"], "再生 / 停止"),
            (&["I", "O"], "始まり / 終わりをここに"),
            (&["←", "→"], "1 コマ"),
            (&["N"], "スキップ"),
            (&["M"], "消音"),
            (&["↑", "↓"], "音量"),
            (&["+"], "範囲を足す"),
            (&["Delete"], "範囲を外す"),
            (&["Tab"], "次の範囲"),
        ];
        let glass_on = self.glass;
        let glass_toggle = h_flex()
            .mt(px(8.))
            .pt(px(8.))
            .border_t_1()
            .border_color(p.separator)
            .justify_between()
            .items_center()
            .child(div().text_color(p.label_2).child("すりガラスを使う"))
            .child(
                div()
                    .id("glass-toggle")
                    .h(px(24.))
                    .px(px(10.))
                    .rounded(theme::R12)
                    .flex()
                    .items_center()
                    .bg(if glass_on { p.inv } else { p.fill_2 })
                    .text_color(if glass_on { p.inv_fg } else { p.label_2 })
                    .text_size(theme::T12)
                    .cursor_pointer()
                    .child(if glass_on { "オン" } else { "オフ" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = !this.glass;
                        this.set_glass(next, cx);
                    })),
            );
        let preanalysis_on = self.preanalysis;
        let preanalysis_toggle = h_flex()
            .mt(px(8.))
            .pt(px(8.))
            .border_t_1()
            .border_color(p.separator)
            .justify_between()
            .items_center()
            .child(div().text_color(p.label_2).child("クリップを先に解析する"))
            .child(
                div()
                    .id("preanalysis-toggle")
                    .h(px(24.))
                    .px(px(10.))
                    .rounded(theme::R12)
                    .flex()
                    .items_center()
                    .bg(if preanalysis_on { p.inv } else { p.fill_2 })
                    .text_color(if preanalysis_on { p.inv_fg } else { p.label_2 })
                    .text_size(theme::T12)
                    .cursor_pointer()
                    .child(if preanalysis_on { "オン" } else { "オフ" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = !this.preanalysis;
                        this.set_preanalysis(next, cx);
                    })),
            );
        v_flex()
            .gap(px(8.))
            .children(KEYS.iter().map(|(ks, d)| {
                h_flex()
                    .gap(px(16.))
                    .child(
                        h_flex()
                            .w(px(56.))
                            .flex_shrink_0()
                            .children(ks.iter().map(|k| {
                                div()
                                    .min_w(px(24.))
                                    .h(px(24.))
                                    .px(px(4.))
                                    .mr(px(4.))
                                    .rounded(theme::R4)
                                    .bg(p.fill_2)
                                    .border_b_1()
                                    .border_color(p.separator)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(theme::MONO)
                                    .text_size(theme::T12)
                                    .font_weight(theme::W500)
                                    .child(*k)
                            })),
                    )
                    .child(div().text_color(p.label_2).child(*d))
            }))
            .child(glass_toggle)
            .child(preanalysis_toggle)
    }

    fn set_theme_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.opts.dark = Some(dark);
        self.pal = if dark {
            Palette::dark()
        } else {
            Palette::light()
        };
        self.ctl.backend.set_theme_dark(Some(dark));
        cx.notify();
    }

    fn set_glass(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.glass = enabled;
        self.opts.glass = Some(enabled);
        self.ctl.backend.set_glass(enabled);
        cx.notify();
    }

    fn set_preanalysis(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.preanalysis = enabled;
        self.ctl.backend.set_highlight_preanalysis_enabled(enabled);
        cx.notify();
    }

    fn theme_switch(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let dark = p.dark;
        let btn =
            |id: &'static str, icon: Icon, on: bool, dark_mode: bool, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .w(px(28.))
                    .h(px(24.))
                    .rounded(theme::R12)
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if on { p.inv } else { theme::alpha(p.inv, 0.0) })
                    .cursor_pointer()
                    .child(paint::icon(
                        icon,
                        13.0,
                        if on { p.inv_fg } else { p.label_3 },
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_theme_dark(dark_mode, cx)))
            };
        h_flex()
            .h(px(26.))
            .p(px(1.))
            .rounded(theme::R12)
            .bg(p.fill)
            .flex_shrink_0()
            .child(btn("theme-light", Icon::Sun, !dark, false, cx))
            .child(btn("theme-dark", Icon::Moon, dark, true, cx))
    }

    fn render_toast(&mut self, now: f64) -> Option<AnyElement> {
        let p = self.pal;
        // 出るときは 8px 上がって現れ、消えるときは逆。
        let (toast, e) = match (&self.m.toast, &self.toast_last) {
            (Some(t), _) => {
                self.toast_last = Some(t.clone());
                self.toast_gone_at = None;
                let k = ((now - t.shown_ms) / theme::T_POP_MS).clamp(0.0, 1.0);
                (t.clone(), theme::ease(k) as f32)
            }
            (None, Some(t)) => {
                let gone = *self.toast_gone_at.get_or_insert(now);
                let k = ((now - gone) / theme::T_POP_MS).clamp(0.0, 1.0);
                if k >= 1.0 {
                    self.toast_last = None;
                    self.toast_gone_at = None;
                    return None;
                }
                (t.clone(), 1.0 - theme::ease(k) as f32)
            }
            (None, None) => return None,
        };
        let mut card = h_flex()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(16.))
            .py(px(8.))
            .rounded(theme::R12)
            .bg(p.elevated)
            .border_1()
            .border_color(p.float_line)
            .opacity(e)
            .mb(px(-8.0 * (1.0 - e)))
            // チェックは保存・削除などの完了だけ（ui-spec v4 §13.1-16）。
            .when(toast.done, |d| {
                d.child(
                    div()
                        .w(px(20.))
                        .h(px(20.))
                        .rounded(px(10.))
                        .bg(p.green)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(paint::icon(Icon::Check, 12.0, p.on_color)),
                )
            })
            .when(!toast.done, |d| d.pl(px(16.)))
            .child(div().whitespace_nowrap().child(toast.text));
        card = card.shadow(vec![BoxShadow {
            color: p.float_shadow,
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }]);
        // 録画を開いている画面では操作行（高さ 44 + ドックの下 24）の上に出し、
        // 状態の文言を隠さない（ui-spec v4 §13.1-17）。
        let bottom = if self.m.screen == Screen::Review && self.m.rec().is_some() {
            24.0 + 44.0 + 16.0
        } else {
            24.0
        };
        Some(
            h_flex()
                .absolute()
                .left(px(SIDEBAR_W))
                .right_0()
                .bottom(px(bottom))
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    fn anim_running(&self, now: f64) -> bool {
        let pop = self.pop_anim.shown.is_some() && now - self.pop_anim.since < theme::T_POP_MS;
        let toast_in = self
            .m
            .toast
            .as_ref()
            .is_some_and(|t| now - t.shown_ms < theme::T_POP_MS);
        let toast_out =
            self.toast_gone_at.is_some() || (self.m.toast.is_none() && self.toast_last.is_some());
        pop || toast_in || toast_out || self.fx.animating()
    }
}

/// 確認再生の段の移り変わりの記録（`CLIPTRIM_DEBUG_REVIEW=1`）。段が変わるたびに 1 行:
/// 経過 ms・文言・再生位置（プレーヤーの報告）・範囲。実機で 3 段の長さと速度を数値で確かめる。
#[derive(Default)]
struct ReviewLog {
    last: Option<(String, Option<(u64, usize)>)>,
    started: Option<f64>,
    /// `=all`: 確認再生中は毎フレームの位置も出す。
    all: bool,
}

impl ReviewLog {
    fn observe(&mut self, m: &Model, now: f64) {
        let run = m.preview.as_ref();
        let key = (
            m.status_text().to_string(),
            run.map(|r| (r.plan.range.s.to_bits(), r.span)),
        );
        if self.last.as_ref() == Some(&key) && !(self.all && run.is_some()) {
            return;
        }
        if run.is_some() && self.started.is_none() {
            self.started = Some(now);
        }
        let since = self.started.map(|s| now - s).unwrap_or(0.0);
        let range = run
            .map(|r| {
                format!(
                    "{:.3}-{:.3} speed={}",
                    r.plan.range.s,
                    r.plan.range.e,
                    r.current().speed
                )
            })
            .unwrap_or_default();
        eprintln!(
            "[review] +{since:>7.0} ms  {:<12} t={:.3}  {range}",
            key.0, m.t
        );
        if run.is_none() {
            self.started = None;
        }
        self.last = Some(key);
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.perf.borrow_mut().on_render_start();
        let now = self.now();
        self.images.flush(window);
        self.ambient.flush(window);
        if !self.retired_video_imgs.is_empty() {
            for img in self.retired_video_imgs.drain(..) {
                let _ = window.drop_image(img);
            }
        }
        // 確認再生も通常再生も、プレーヤー（mpv の time-pos の通知・無ければ模擬の再生）の位置で進む。
        // 停止中も time だけは読み、シーク完了を待って遅らせた出力サイズの変更を確定させる。
        let player_time = self.player.time();
        let pt = if self.m.playing || self.m.preview.is_some() {
            player_time
        } else {
            None
        };
        self.m.tick(now, pt);
        if let Some(log) = self.review_log.as_mut() {
            log.observe(&self.m, now);
        }
        if self.bench.is_some() {
            self.drive_bench(window);
        }
        if let Some(h) = self.opts.hover.take() {
            let w = f32::from(self.tl_bounds.get().size.width);
            if w > 0.0 {
                self.m.set_hover(Some(w * h), w);
            } else {
                self.opts.hover = Some(h);
            }
        }
        self.flush();
        if self.m.is_animating() || self.anim_running(now) || self.vol_drag {
            window.request_animation_frame();
        }
        self.schedule_wake(cx);

        let p = self.pal;
        let window_w = f32::from(window.viewport_size().width);
        let window_h = f32::from(window.viewport_size().height);
        let main: AnyElement = match self.m.screen {
            Screen::Empty => self.render_empty(cx).into_any_element(),
            Screen::Tidy => self.render_tidy(cx).into_any_element(),
            Screen::Review => self.render_review(window, cx).into_any_element(),
        };
        if self.m.screen != Screen::Review {
            self.player.place(None);
        }
        let pop = self.render_pop(now, window_w, cx);
        let toast = self.render_toast(now);
        let perf = self.perf.clone();
        let seed = self.m.rec().map(|r| r.seed).unwrap_or(1);
        let real = self.player.frame().map(|f| (f.width, f.height, f.bgra));
        let ambient_img = self.ambient.get(self.m.t, seed, real, &p, self.glass);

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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.focus.focus(window, cx);
                        if this.m.pop.is_some() {
                            this.m.pop = None;
                            cx.notify();
                        }
                    }),
                )
                .child(background::layer(ambient_img))
                .child(
                    v_flex().size_full().child(self.render_toolbar(cx)).child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .items_start()
                            .gap(px(12.))
                            .px(px(12.))
                            .pb(px(12.))
                            .child(self.render_sidebar(cx, window_h))
                            .child(div().flex_1().min_w_0().h_full().child(main)),
                    ),
                )
                .children(toast)
                .children(pop)
                .child(
                    // 最後に描かれる要素: ここでフレームの作業時間を締める。
                    canvas(
                        |_, _, _| {},
                        move |_, _, _, _| perf.borrow_mut().on_paint_end(),
                    )
                    .absolute()
                    .size_0(),
                ),
        )
    }
}

impl Focusable for AppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
