//! ガラスの画面（design/mock/clear.html）。`--look clear` で使う。
//!
//! 窓はデスクトップを、映像の上に浮く操作パネルは映像を透かす。操作はパネル 1 枚に集め、
//! 再生中に手を止めると小さな粒へ縮む。状態と保存の条件は [`Model`] のものをそのまま使う。

use std::sync::Arc;

use crate::frame::{h_flex, v_flex};
use gpui_kit::base::motion::spring;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::glass::{self, GLIDE, MORPH, lerp};
use super::paint::{self, Icon};
use super::{AppView, TOOLBAR_H};
use crate::model::{Drag, Key, Pop, Range, RecStatus, Screen, fmt_bytes, tl};
use crate::theme::{self, Palette};
use crate::ui_prefs;

/// 映像と窓の縁の間。
const PAD: f32 = 14.0;
const VIDEO_RADIUS: f32 = 12.0;
/// 操作パネル（広がった形 / 粒）。
const DOCK_H: f32 = 120.0;
const DOCK_MAX_W: f32 = 880.0;
const DOCK_RADIUS: f32 = 32.0;
const MINI: (f32, f32) = (224.0, 30.0);
/// 帯の高さ。
const STRIP_H: f32 = 46.0;
/// 手を止めてから粒に縮むまでと、録画を開いた直後の余分。
const QUIET_MS: f64 = 1800.0;
const OPENED_EXTRA_MS: f64 = 1500.0;

/// この見た目だけが持つ表示の状態。
#[derive(Default)]
pub(crate) struct Look {
    /// 最後に操作した時刻（ms）。
    moved_ms: f64,
    over_dock: bool,
    /// H を押している間、パネルを隠す。
    hidden: bool,
    opened: Option<std::path::PathBuf>,
    /// Windows の「透明効果」が切られている。窓の後ろが見えないので白で塗る。
    opaque: bool,
}

/// パネルのボタンの種類。黄は残す範囲と保存だけに使う。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cap {
    Plain,
    Keep,
}

/// 帯の描画に要るもの。
struct Strip {
    dur: f64,
    ranges: Vec<Range>,
    /// 動いている途中の端（px）。
    edges: Vec<(f32, f32)>,
    sel: usize,
    editable: bool,
    t: f64,
    thumbs: Vec<(f64, Arc<RenderImage>)>,
}

/// 16:9 の映像が収まる大きさ。
fn video_size(avail_w: f32, avail_h: f32) -> (f32, f32) {
    let w = avail_w.min(avail_h * 16.0 / 9.0).max(1.0);
    (w, w * 9.0 / 16.0)
}

impl AppView {
    /// 操作があった。粒に縮んでいれば広げる。
    pub(crate) fn touch_look(&mut self) {
        let now = self.now();
        if let Some(look) = self.look.as_mut() {
            look.moved_ms = look.moved_ms.max(now);
        }
    }

    /// 窓が前面でなくなった。離したことが届かないので、押し続けの状態を戻す。
    pub(crate) fn release_look(&mut self) {
        if let Some(look) = self.look.as_mut() {
            look.hidden = false;
            look.opaque = !ui_prefs::windows_are_translucent();
        }
    }

    pub(crate) fn on_key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "h" {
            self.release_look();
            cx.notify();
        }
    }

    /// この見た目だけのキー。扱ったら true。
    pub(crate) fn look_key(&mut self, key: &str, shift: bool, held: bool) -> bool {
        self.touch_look();
        if self.look.is_none() || self.m.screen != Screen::Review || self.m.has_popup() {
            return false;
        }
        match key {
            "h" => {
                if let Some(look) = self.look.as_mut() {
                    look.hidden = true;
                }
            }
            "up" => self.m.key(Key::Lengthen(5)),
            "down" => self.m.key(Key::Lengthen(-5)),
            "delete" if !held => self.m.key(Key::Discard),
            "n" if !held => self.m.key(Key::Hold),
            // 1 秒ずつ。Shift で 1 コマ。
            "left" => self.m.key(Key::Left { shift: !shift }),
            "right" => self.m.key(Key::Right { shift: !shift }),
            "enter"
                if !held
                    && self.kbd_focus.is_none_or(|f| f == "tl")
                    && self.m.save_state().open =>
            {
                self.m.key(Key::Save);
            }
            _ => return false,
        }
        true
    }

    fn is_quiet(&self, now: f64) -> bool {
        self.look.as_ref().is_some_and(|look| {
            (self.m.playing || self.m.confirmation_playback_active())
                && !self.m.save_state().booked
                && !self.m.dragging()
                && self.kbd_focus.is_none()
                && !look.over_dock
                && now - look.moved_ms > QUIET_MS
        })
    }

    /// 窓の中身。背景・上の帯・映像と操作パネル。
    pub(crate) fn render_look(
        &mut self,
        now: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.pal;
        let path = self.m.rec().map(|r| r.path.clone());
        if let Some(look) = self.look.as_mut()
            && look.opened != path
        {
            look.opened = path;
            look.moved_ms = now + OPENED_EXTRA_MS;
            look.over_dock = false;
            self.note_seen();
        }
        let video = self.m.screen == Screen::Review && self.m.rec().is_some();
        if !video {
            self.fading_frame(now, 0.0, false, window);
        }
        let main = match self.m.screen {
            Screen::Empty => self.look_first(cx),
            Screen::Tidy => self.look_ending(cx),
            Screen::Review if video => self.look_stage(now, window, cx),
            Screen::Review => self.look_notice(),
        };
        let see_through = self.glass && self.look.as_ref().is_some_and(|l| !l.opaque);
        div()
            .size_full()
            .child(window_glass(&p, see_through, video))
            .child(
                v_flex()
                    .size_full()
                    .child(self.look_top(cx))
                    .child(div().flex_1().min_h_0().w_full().child(main)),
            )
            .into_any_element()
    }

    /// 上の帯: 容量を空ける / 録画の一覧 / 設定と窓のボタン。
    fn look_top(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let review = self.m.screen == Screen::Review;
        let bytes = self.m.clear_bytes();
        let free = review && !self.m.tidy_rows().is_empty();
        let listed = self.m.screen != Screen::Empty && self.m.has_recordings();
        // 一覧が開いている間は、広がった一覧の見出しが代わりに見える。
        let covered = self.m.pop == Some(Pop::List);
        // WindowControlArea::Drag を親に付けると GPUI の先頭優先ヒットテストで
        // 子の最小化・最大化・閉じる（Min/Max/Close）を覆ってしまうため、
        // ドラッグ領域は空きスペースの兄弟要素として配置する。
        let drag_gap = || {
            div()
                .flex_1()
                .h_full()
                .min_w_0()
                .window_control_area(WindowControlArea::Drag)
        };
        let side = || h_flex().flex_1().h_full().min_w_0().items_center();
        h_flex()
            .h(px(TOOLBAR_H))
            .flex_shrink_0()
            .items_center()
            .text_size(theme::T14)
            .child(
                side()
                    .when(free, |d| {
                        d.child(
                            div().ml(px(6.)).child(
                                self.pill(
                                    "look-free",
                                    "容量を空ける",
                                    h_flex()
                                        .gap(px(8.))
                                        .text_size(theme::T14)
                                        .text_color(p.label)
                                        .child("容量を空ける")
                                        .when(bytes > 0, |d| {
                                            d.child(
                                                div()
                                                    .text_color(p.label_2)
                                                    .child(fmt_bytes(bytes as f64)),
                                            )
                                        }),
                                    cx,
                                    |this, _, cx| {
                                        this.open_sheet(Pop::Tidy);
                                        this.after(cx);
                                    },
                                ),
                            ),
                        )
                    })
                    .child(drag_gap()),
            )
            .when(listed, |d| {
                d.child(
                    div()
                        .when(covered, |d| d.opacity(0.0))
                        .child(self.look_pick(cx)),
                )
            })
            .child(
                side()
                    .child(drag_gap())
                    .when(self.m.screen != Screen::Empty, |d| {
                        d.child(self.pill(
                            "look-set",
                            "設定",
                            paint::icon(Icon::Sliders, 18.0, p.label),
                            cx,
                            |this, _, cx| {
                                this.open_sheet(Pop::Keys);
                                this.after(cx);
                            },
                        ))
                    })
                    .child(self.captions()),
            )
    }

    /// 映像と、その上に浮く操作パネル。
    fn look_stage(&mut self, now: f64, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let view = window.viewport_size();
        let (vw, vh) = video_size(
            f32::from(view.width) - PAD * 2.0,
            f32::from(view.height) - TOOLBAR_H - PAD,
        );
        let quiet = self.is_quiet(now);
        let hidden = self.look.as_ref().is_some_and(|l| l.hidden);
        let q = spring(
            "look-quiet",
            if quiet { 1.0 } else { 0.0 },
            MORPH,
            window,
            cx,
        );
        let away = spring(
            "look-away",
            if hidden { 1.0 } else { 0.0 },
            GLIDE,
            window,
            cx,
        );
        let full_w = (vw - 28.0).clamp(MINI.0, DOCK_MAX_W);
        let (w, h) = (lerp(full_w, MINI.0, q), lerp(DOCK_H, MINI.1, q));
        let left = (vw - w) / 2.0;
        let radius = lerp(DOCK_RADIUS, MINI.1 / 2.0, q).clamp(0.0, h / 2.0);
        let video = self.video_layer(VIDEO_RADIUS, window, cx);
        let before = self.fading_frame(now, VIDEO_RADIUS, true, window);

        // 広がった中身は早めに消え、粒の中身は縮み終わるころに現れる。
        let full_k = (1.0 - q / 0.45).clamp(0.0, 1.0);
        let mini_k = ((q - 0.6) / 0.4).clamp(0.0, 1.0);
        let full = (full_k > 0.0).then(|| self.look_controls(full_w, window, cx));
        let mini = (mini_k > 0.0).then(|| self.look_mini());
        let bubble = (!quiet)
            .then(|| self.look_bubble((vw, vh), window, cx))
            .flatten();

        let dock = div()
            .id("dock")
            .absolute()
            .left(px(left))
            .bottom(px(PAD - 170.0 * away))
            .w(px(w))
            .h(px(h))
            .rounded(px(radius))
            .shadow(glass::float_shadows(&self.pal))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if let Some(look) = this.look.as_mut() {
                    look.over_dock = *over;
                }
                this.touch_look();
                cx.notify();
            }))
            .child(glass::lens(self.pal, px(radius), self.glass))
            .children(full.map(|el| {
                div()
                    .absolute()
                    .left(px((w - full_w) / 2.0))
                    .bottom_0()
                    .w(px(full_w))
                    .h(px(DOCK_H))
                    .opacity(full_k)
                    .child(el)
            }))
            .children(mini.map(|el| div().absolute().size_full().opacity(mini_k).child(el)));
        h_flex()
            .size_full()
            .justify_center()
            .items_center()
            .pb(px(PAD))
            .child(
                div()
                    .relative()
                    .w(px(vw))
                    .h(px(vh))
                    .overflow_hidden()
                    .child(video)
                    .children(before)
                    .child(dock)
                    .children(bubble),
            )
            .into_any_element()
    }

    /// 粒の中身: 残す範囲と再生位置だけ。
    fn look_mini(&self) -> impl IntoElement + use<> {
        let p = self.pal;
        let dur = self.m.dur().max(0.001);
        let ranges = self.m.rec().map(|r| r.ranges.clone()).unwrap_or_default();
        let t = self.m.t;
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let w = f32::from(b.size.width) - 28.0;
                let mid = b.origin.y + b.size.height / 2.0;
                let mut bar = |x0: f64, x1: f64, h: f32, color: Hsla| {
                    let x = |t: f64| px(14.0 + (t / dur).clamp(0.0, 1.0) as f32 * w);
                    let at = Bounds::new(
                        point(b.origin.x + x(x0), mid - px(h / 2.0)),
                        size((x(x1) - x(x0)).max(px(4.0)), px(h)),
                    );
                    window.paint_quad(fill(at, color).corner_radii(px(h.min(5.0) / 2.0)));
                };
                bar(0.0, dur, 5.0, p.fill_3);
                for x in &ranges {
                    bar(x.s, x.e, 5.0, p.trim);
                }
                bar(t, t, 13.0, p.label);
            },
        )
        .size_full()
    }

    fn look_controls(
        &mut self,
        full_w: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let playing = self.m.playing || self.m.reviewing();
        let play = self.round_button(
            "play",
            if playing { "一時停止" } else { "再生" },
            if playing { Icon::Pause } else { Icon::Play },
            cx,
            |this| this.m.toggle_play(),
        );
        let mute = self.round_button(
            "vol-btn",
            if self.m.muted {
                "音を出す"
            } else {
                "ミュート"
            },
            if self.m.muted {
                Icon::Muted
            } else {
                Icon::Volume2
            },
            cx,
            |this| this.m.toggle_mute(),
        );
        // 左右の余白 16・ボタン 44・間 18（gap 6 + つまみ用の左右パディング 12）を除いた幅。
        let strip = self.look_strip(full_w - 32.0 - (44.0 + 18.0) * 2.0, window, cx);
        v_flex()
            .size_full()
            .px(px(16.))
            .pt(px(14.))
            .pb(px(12.))
            .gap(px(8.))
            .child(
                h_flex()
                    .h(px(STRIP_H))
                    .gap(px(18.0 - tl::HANDLE_W))
                    .items_center()
                    .child(play)
                    .child(strip)
                    .child(mute),
            )
            .child(self.look_actions(window, cx))
    }

    /// 2 段目: ごみ箱・保留 / 長さ / 保存。
    fn look_actions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let Some(r) = self.m.rec().cloned() else {
            return div().into_any_element();
        };
        let group = || h_flex().flex_1().gap(px(8.)).items_center();
        let row = h_flex().h(px(40.)).items_center();
        let words = |text: SharedString| {
            div()
                .min_w(px(104.))
                .flex()
                .justify_center()
                .text_size(theme::T16)
                .font_weight(theme::W600)
                .whitespace_nowrap()
                .child(text)
        };
        if r.status.is_saved() {
            let exporting = r.status == RecStatus::Exporting;
            return row
                .child(group().when(!exporting, |d| {
                    d.child(
                        self.cap("reopen", "保存し直す", Cap::Plain, true, cx, |this| {
                            this.m.reopen();
                        }),
                    )
                }))
                .child(words(self.m.status_text().into()))
                .child(group().justify_end().child(self.cap(
                    "next",
                    "次へ",
                    Cap::Plain,
                    true,
                    cx,
                    |this| this.m.go_next(),
                )))
                .into_any_element();
        }
        let save = self.m.save_state();
        let (can, booked, progress) = (save.open, save.booked, save.progress as f32);
        let one = !r.is_multi();
        let label = if can && !save.stuck {
            r.keep_label()
        } else {
            self.m.status_text().to_string()
        };
        let save_w = spring(
            "look-save",
            if booked { px(172.) } else { px(128.) },
            MORPH.with_epsilon(0.1),
            window,
            cx,
        );
        let step = |this: &Self, id, name, icon, secs: i32, cx: &mut Context<Self>| {
            this.cap(id, name, Cap::Plain, true, cx, move |this| {
                this.m.key(Key::Lengthen(secs));
            })
            .child(paint::icon(icon, 14.0, this.pal.label))
            .w(px(40.))
            .px_0()
        };
        let middle = h_flex()
            .gap(px(8.))
            .items_center()
            .when(can && one, |d| {
                d.child(step(self, "len-less", "", Icon::Minus, -5, cx))
            })
            .child(words(label.into()))
            .when(can && one, |d| {
                d.child(step(self, "len-more", "", Icon::Plus, 5, cx))
            });
        let excluded = self.m.exclude_from_learning;
        let learn_toggle = self
            .cap(
                "learn-exclude",
                if excluded {
                    "学習: OFF"
                } else {
                    "学習: ON"
                },
                Cap::Plain,
                true,
                cx,
                |this| this.m.toggle_exclude_from_learning(),
            )
            .when(excluded, |d| d.text_color(self.pal.label_2));
        row.child(
            group()
                .child(self.cap(
                    "trash",
                    "ごみ箱",
                    Cap::Plain,
                    !self.m.is_open_failed(),
                    cx,
                    |this| this.m.key(Key::Discard),
                ))
                .child(self.cap("skip", "保留", Cap::Plain, true, cx, |this| {
                    this.m.key(Key::Hold);
                })),
        )
        .child(middle)
        .child(
            group().justify_end().child(learn_toggle).child(
                self.cap("save", "", Cap::Keep, can, cx, |this| this.m.key(Key::Save))
                    .w(save_w)
                    .px_0()
                    .when(booked, |d| {
                        // 確認再生の進み。角丸からはみ出さないよう、丸の幅より短くしない。
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .h_full()
                                .w(save_w * progress)
                                .min_w(px(40.))
                                .rounded(px(20.))
                                .bg(theme::rgba(255, 255, 255, 0.4)),
                        )
                    })
                    .child(div().relative().child(if booked {
                        "再生後に保存"
                    } else {
                        "保存"
                    })),
            ),
        )
        .into_any_element()
    }

    /// 高さ 40 のカプセル。
    fn cap(
        &self,
        id: &'static str,
        label: &'static str,
        kind: Cap,
        enabled: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        let p = &self.pal;
        let k = if enabled { self.fx.k(id) } else { 0.0 };
        let (bg, over, fg) = match kind {
            Cap::Plain => (
                theme::rgba(255, 255, 255, 0.22),
                theme::rgba(255, 255, 255, 0.6),
                p.label,
            ),
            Cap::Keep => (p.trim, theme::hex(0xffd633), p.trim_fg),
        };
        let name = match id {
            "save" => "保存",
            "len-less" => "5秒短く",
            "len-more" => "5秒長く",
            _ => label,
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(name)
            .relative()
            .h(px(40.))
            .px(px(18.))
            .rounded(px(20.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .whitespace_nowrap()
            .text_size(theme::T14)
            .text_color(fg)
            .bg(theme::mix(bg, over, k))
            .when(kind != Cap::Plain, |d| d.font_weight(theme::W600))
            .when(kind == Cap::Plain, |d| {
                d.border_1().border_color(theme::rgba(255, 255, 255, 0.42))
            })
            .when(self.kbd_focus == Some(id), |d| {
                d.border_2().border_color(p.label)
            })
            .when(!label.is_empty(), |d| d.child(label))
            .map(|d| {
                if enabled {
                    self.pressable(d, id, cx, run)
                } else {
                    d.opacity(0.45)
                }
            })
    }

    fn round_button(
        &self,
        id: &'static str,
        name: &'static str,
        icon: Icon,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        let el = div()
            .id(id)
            .role(Role::Button)
            .aria_label(name)
            .size(px(44.))
            .rounded(px(22.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .bg(theme::rgba(255, 255, 255, 0.5 * self.fx.k(id)))
            .child(paint::icon(icon, 20.0, self.pal.label));
        self.pressable(el, id, cx, run)
    }

    /// 映像の帯と残す範囲。押す・動かすの判定は [`Model`] の帯の座標へ写して任せる。
    fn look_strip(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = self.pal;
        let data = self.strip_data(width, window, cx);
        // 範囲が 2 つ以上のとき、選んでいる範囲に外すボタンを出す。
        let remove = (data.editable && data.edges.len() > 1)
            .then(|| data.edges.get(data.sel).copied())
            .flatten()
            .map(|(_, xe)| {
                let el = div()
                    .id("rm-range")
                    .role(Role::Button)
                    .aria_label("選択範囲を解除")
                    .absolute()
                    .left(px(xe - 30.0))
                    .top(px((STRIP_H - 24.0) / 2.0))
                    .size(px(24.))
                    .rounded(px(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::rgba(0, 0, 0, 0.6 + 0.2 * self.fx.k("rm-range")))
                    .child(paint::icon(Icon::Close, 8.0, p.on_color))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                self.pressable(el, "rm-range", cx, |this| this.m.remove_range())
            });
        let entity = cx.entity();
        let cell = self.tl_bounds.clone();
        let hits = cell.clone();
        let focused = self.kbd_focus == Some("tl");
        // 左右のつまみは帯の外側（-HANDLE_W..0 / w..w+HANDLE_W）にはみ出して描くため、
        // 外側ラッパーに HANDLE_W 分のパディングを持たせてマウスダウンを受け取る。
        div()
            .id("tl")
            .flex_1()
            .h(px(STRIP_H))
            .px(px(tl::HANDLE_W))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    let b = this.tl_bounds.get();
                    this.focus.focus(window, cx);
                    this.kbd_focus = None;
                    this.touch_look();
                    let (x, w) = (
                        f32::from(ev.position.x - b.origin.x),
                        f32::from(b.size.width),
                    );
                    // 選んでいる範囲の中は、範囲を動かさず押した場所へ移動する（帯の外の高さとして渡す）。
                    // 端と別の範囲は、帯の中央の高さで当たりを取る。
                    let inside =
                        this.m.rec().and_then(|r| r.selected()).is_some_and(|r| {
                            (this.m.x_of(r.s, w)..this.m.x_of(r.e, w)).contains(&x)
                        });
                    let y = if inside {
                        -1.0
                    } else {
                        tl::STRIP_Y + tl::STRIP_H / 2.0
                    };
                    this.m.pointer_down(x, y, w);
                    cx.stop_propagation();
                    this.after(cx);
                }),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .when(focused, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset(px(-6.))
                                .rounded(px(13.))
                                .border_2()
                                .border_color(p.label_3),
                        )
                    })
                    .child(
                        canvas(
                            move |b, window, _| {
                                if cell.replace(b).size != b.size {
                                    window.refresh();
                                }
                                let handles: Vec<_> = data
                                    .edges
                                    .get(data.sel)
                                    .filter(|_| data.editable)
                                    .into_iter()
                                    .flat_map(|&(xs, xe)| [xs - tl::HANDLE_W, xe])
                                    .map(|x| {
                                        let at = Bounds::new(
                                            point(b.origin.x + px(x), b.origin.y),
                                            size(px(tl::HANDLE_W), b.size.height),
                                        );
                                        window.insert_hitbox(at, HitboxBehavior::Normal)
                                    })
                                    .collect();
                                (data, handles)
                            },
                            move |b, (data, handles), window, _| {
                                for hb in &handles {
                                    window.set_cursor_style(CursorStyle::ResizeLeftRight, hb);
                                }
                                paint_strip(window, b, &data, &p);
                                AppView::track_drag(window, &entity, &hits);
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(remove),
            )
    }

    fn strip_data(&mut self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> Strip {
        let Some(r) = self.m.rec().cloned() else {
            return Strip {
                dur: 1.0,
                ranges: Vec::new(),
                edges: Vec::new(),
                sel: 0,
                editable: false,
                t: 0.0,
                thumbs: Vec::new(),
            };
        };
        let mut thumbs = Vec::new();
        for t in self.ctl.strip(&r.path).into_iter().flatten() {
            if let Some(img) = self.images.get(&t.image) {
                thumbs.push((t.at.seconds(), img));
            }
        }
        let ranges = if self.m.ready {
            r.ranges.clone()
        } else {
            Vec::new()
        };
        let policy = GLIDE.with_epsilon(0.1).with_travel(!self.m.dragging());
        let edges = ranges
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let s = px(self.m.x_of(x.s, width));
                let e = px(self.m.x_of(x.e, width));
                (
                    f32::from(spring((i, "look-start"), s, policy, window, cx)),
                    f32::from(spring((i, "look-end"), e, policy, window, cx)),
                )
            })
            .collect();
        Strip {
            dur: r.dur.max(0.001),
            ranges,
            edges,
            sel: r.sel,
            editable: self.m.save_state().open,
            t: self.m.t,
            thumbs,
        }
    }

    /// 帯の上の吹き出し: 端を動かしている間の位置か、範囲の外で止めたときの「ここも保存」。
    fn look_bubble(
        &mut self,
        (vw, vh): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const WIDTH: f32 = 160.0;
        let p = self.pal;
        let r = self.m.rec()?;
        let (dur, t) = (r.dur, self.m.t);
        let selected = r.selected();
        let edge = match self.m.drag {
            Some(Drag::Edge { left, .. }) => selected.map(|x| if left { x.s } else { x.e }),
            _ => None,
        };
        let outside = r.ranges.iter().all(|x| t < x.s - 1.0 || t > x.e + 1.0);
        let save = self.m.save_state();
        let offer = edge.is_none()
            && outside
            && save.open
            && !save.scheduled
            && !(self.m.playing || self.m.reviewing() || self.m.dragging());
        let at = match edge {
            Some(at) => at,
            None if offer => t,
            None => return None,
        };
        let strip = self.tl_bounds.get();
        let stage_x = (f32::from(window.viewport_size().width) - vw) / 2.0;
        let x = f32::from(strip.origin.x) - stage_x + self.m.x_of(at, f32::from(strip.size.width));
        let base = div()
            .id("look-here")
            .h(px(32.))
            .px(px(14.))
            .rounded(px(16.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .text_size(theme::T14)
            .font_weight(theme::W600)
            .bg(theme::rgba(255, 255, 255, 0.94))
            .shadow(glass::float_shadows(&p));
        let bubble = if offer {
            self.pressable(base.child("ここも保存"), "look-here", cx, |this| {
                this.m.add_range();
            })
        } else if at >= dur - 0.05 {
            base.child("終わり")
        } else {
            base.child(format!("{}秒前", (dur - at).round() as i64))
        };
        Some(
            h_flex()
                .absolute()
                .left(px((x - WIDTH / 2.0).clamp(0.0, (vw - WIDTH).max(0.0))))
                .top(px(vh - PAD - DOCK_H - 12.0 - 32.0))
                .w(px(WIDTH))
                .justify_center()
                .child(bubble)
                .into_any_element(),
        )
    }
}

/// 窓の面。デスクトップのぼかしは OS が敷くので、ここでは白を重ねるだけにする。
fn window_glass(p: &Palette, enabled: bool, video: bool) -> impl IntoElement + use<> {
    let solid = p.bg;
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            if !enabled {
                window.paint_quad(fill(b, solid));
                return;
            }
            let white = |a| theme::rgba(255, 255, 255, a);
            if !video {
                window.paint_quad(fill(b, white(0.78)));
                return;
            }
            // 文字の載る上の帯は濃く、下へ向かって薄くする。
            let (y0, y1) = (px(44.), px(190.));
            let band = |top: Pixels, h: Pixels| {
                Bounds::new(
                    point(b.origin.x, b.origin.y + top),
                    size(b.size.width, h.max(px(0.))),
                )
            };
            window.paint_quad(fill(band(px(0.), y0), white(0.66)));
            window.paint_quad(fill(
                band(y0, y1 - y0),
                linear_gradient(
                    180.,
                    linear_color_stop(white(0.66), 0.),
                    linear_color_stop(white(0.32), 1.),
                ),
            ));
            window.paint_quad(fill(band(y1, b.size.height - y1), white(0.32)));
        },
    )
    .absolute()
    .size_full()
}

/// 帯を描く。ガラスの上なので、角は覆い隠さず絵のほうを丸める。
fn paint_strip(window: &mut Window, b: Bounds<Pixels>, d: &Strip, p: &Palette) {
    let w = f32::from(b.size.width);
    let r = theme::R8;
    let rect = |x0: f32, x1: f32, y: f32, h: f32| {
        Bounds::new(
            point(b.origin.x + px(x0), b.origin.y + px(y)),
            size(px((x1 - x0).max(0.0)), px(h)),
        )
    };
    let round = |left: bool, right: bool, r: Pixels| {
        let (l, r) = (
            if left { r } else { px(0.) },
            if right { r } else { px(0.) },
        );
        Corners {
            top_left: l,
            bottom_left: l,
            top_right: r,
            bottom_right: r,
        }
    };
    window.paint_quad(fill(b, p.fill_3).corner_radii(r));
    if !d.thumbs.is_empty() {
        let n = (w / (STRIP_H * 16.0 / 9.0)).round().max(1.0) as usize;
        let tile = w / n as f32;
        for i in 0..n {
            let mid = (i as f64 + 0.5) / n as f64 * d.dur;
            let near = d
                .thumbs
                .iter()
                .min_by(|a, b| (a.0 - mid).abs().total_cmp(&(b.0 - mid).abs()));
            if let Some((_, img)) = near {
                let at = rect(i as f32 * tile, (i + 1) as f32 * tile, 0.0, STRIP_H);
                let corners = round(i == 0, i + 1 == n, r);
                let _ = window.paint_image(at, at, corners, img.clone(), 0, false);
            }
        }
    }
    // 残さない部分は白く薄める。
    let mut keep = d.edges.clone();
    keep.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut from = 0.0f32;
    for (xs, xe) in keep
        .iter()
        .copied()
        .chain((!keep.is_empty()).then_some((w, w)))
    {
        if xs > from {
            window.paint_quad(
                fill(rect(from, xs, 0.0, STRIP_H), p.dim).corner_radii(round(
                    from <= 0.0,
                    xs >= w,
                    r,
                )),
            );
        }
        from = from.max(xe);
    }
    for (i, &(xs, xe)) in d.edges.iter().enumerate() {
        let hw = tl::HANDLE_W;
        // 選んでいない範囲は枠だけにして、動かせる端がどれかを示す。
        window.paint_quad(quad(
            rect(xs - hw, xe + hw, -3.0, STRIP_H + 6.0),
            theme::R10,
            theme::alpha(p.trim, 0.0),
            px(3.),
            p.trim,
            BorderStyle::Solid,
        ));
        for (x, left) in [(xs - hw, true), (xe, false)] {
            window.paint_quad(
                fill(rect(x, x + hw, -3.0, STRIP_H + 6.0), p.trim).corner_radii(round(
                    left,
                    !left,
                    theme::R10,
                )),
            );
            if i == d.sel && d.editable {
                let mid = x + hw / 2.0;
                window.paint_quad(
                    fill(
                        rect(mid - 1.0, mid + 1.0, STRIP_H / 2.0 - 8.0, 16.0),
                        p.grip,
                    )
                    .corner_radii(px(1.)),
                );
            }
        }
    }
    let x = (d.t / d.dur).clamp(0.0, 1.0) as f32 * w;
    window.paint_quad(
        fill(
            rect(x - 2.0, x + 2.0, -5.5, STRIP_H + 11.0),
            p.playhead_ring,
        )
        .corner_radii(px(2.)),
    );
    window.paint_quad(
        fill(rect(x - 1.5, x + 1.5, -5.0, STRIP_H + 10.0), p.on_color).corner_radii(px(1.5)),
    );
    debug_assert_eq!(d.ranges.len(), d.edges.len());
}

#[cfg(test)]
mod tests {
    use super::video_size;

    #[test]
    fn video_fits_inside_the_window() {
        for (w, h) in [(932.0, 578.0), (1412.0, 838.0), (500.0, 900.0)] {
            let (vw, vh) = video_size(w, h);
            assert!(vw <= w + 0.01 && vh <= h + 0.01);
            assert!((vw / vh - 16.0 / 9.0).abs() < 0.01);
        }
    }
}
