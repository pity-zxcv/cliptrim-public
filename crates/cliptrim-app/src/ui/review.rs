//! 提案を確かめる画面: 映像 / 判定行 / タイムライン / 操作行。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use crate::frame::{h_flex, v_flex};
use cliptrim_core::MediaTime;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::paint::{self, Icon};
use super::perf::BENCH_PHASE;
use super::{AppView, Btn, BtnSize, glass};
use crate::model::{Chip, Drag, Headline, Preset, Range, RecStatus, fmt_time, tl};
use crate::player::{PhysRect, Placement};
use crate::theme;

/// 操作行の並び方（監査 ux#16）。見えている幅から決める。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ActionsLayout {
    /// 再生系・進捗/状態・ボタンを 1 行に並べられる。
    Full,
    /// 進捗と状態を操作行の上に分け、音量は 64px に縮める。
    Narrow,
    /// さらに再生系とボタンも上下に分ける。
    Tiny,
}

/// 幅の見積もり: Full は再生系（約 360）+ 状態（約 220）+ ボタン（約 250）で 820、
/// Narrow は状態を外した再生系 + ボタンで 600 を下回るとボタン行を分ける。
pub(crate) fn actions_layout(avail_w: f32) -> ActionsLayout {
    if avail_w < 600.0 {
        ActionsLayout::Tiny
    } else if avail_w < 820.0 {
        ActionsLayout::Narrow
    } else {
        ActionsLayout::Full
    }
}

/// 映像の余白（`.video-wrap { padding: 24px 32px 16px }`）。
const VIDEO_PAD: (f32, f32, f32) = (24.0, 32.0, 16.0);

/// タイムラインの描画に要るもの（canvas へ move する）。
struct TlPaint {
    dur: f64,
    ranges: Vec<Range>,
    sel: usize,
    editable: bool,
    t: f64,
    thumbs: Vec<(f64, Arc<RenderImage>)>,
    peaks: Option<Arc<[f32]>>,
    body_dragging: bool,
    /// 索引ができた（できるまでは枠も暗がりも描かない。ui-spec v4 §13.1-6）。
    ready: bool,
}

impl AppView {
    fn preset_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        pressed: bool,
        plain: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let k = self.fx.k(id);
        let rest = if plain {
            theme::alpha(p.fill, 0.0)
        } else {
            p.fill
        };
        let bg = if pressed {
            p.inv
        } else {
            theme::mix(rest, p.fill_2, k)
        };
        div()
            .id(id)
            .h(px(28.))
            .px(px(12.))
            .rounded(px(10.))
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(theme::T12)
            .whitespace_nowrap()
            .bg(bg)
            .border_1()
            .border_color(if pressed {
                theme::alpha(p.inv, 0.0)
            } else {
                theme::alpha(p.separator, 0.0)
            })
            .text_color(if pressed {
                p.inv_fg
            } else {
                theme::mix(p.label_2, p.label, k)
            })
            .cursor_pointer()
            .child(label.into())
            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                this.fx.set(id, *h);
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
    }

    fn render_verdict(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let Some(v) = self.m.verdict() else {
            return div().into_any_element();
        };
        let saved = self.m.rec().is_some_and(|r| r.status.is_saved());
        let multi = self.m.rec().is_some_and(|r| r.is_multi());
        let big = |secs: i64| {
            div()
                .font_family(theme::FONT_DISPLAY)
                .text_size(theme::T48)
                .line_height(px(52.))
                .font_weight(theme::W300)
                .whitespace_nowrap()
                .child(crate::model::fmt_time(secs as f64, false))
        };
        let headline = match v.headline {
            Headline::Tail { secs } => h_flex()
                .items_center()
                .gap(px(12.))
                .whitespace_nowrap()
                .child(big(secs))
                .child(Self::dot(p.trim))
                .child(
                    div()
                        .text_size(theme::T14)
                        .line_height(px(20.))
                        .text_color(p.label_2)
                        .child("最後を残す"),
                ),
            Headline::Plain { secs } => h_flex()
                .items_center()
                .gap(px(12.))
                .whitespace_nowrap()
                .child(big(secs))
                .child(Self::dot(p.trim))
                .child(
                    div()
                        .text_size(theme::T14)
                        .line_height(px(20.))
                        .text_color(p.label_2)
                        .child("残す"),
                ),
            Headline::Multi { count, total_s } => h_flex()
                .items_baseline()
                .font_family(theme::FONT_DISPLAY)
                .text_size(theme::T20)
                .line_height(px(28.))
                .font_weight(theme::W500)
                .whitespace_nowrap()
                .child(div().text_color(p.trim_text).child(format!("{count} か所")))
                .child(format!("・計 {total_s} 秒を残す")),
        };
        let chip = v.chip.map(|c| {
            let (text, dot) = match c {
                Chip::Ok(t) => (t, Some(p.green)),
                Chip::Warn(t) => (t, Some(p.label_3)),
                Chip::Plain(t) => (t, None),
            };
            h_flex()
                .h(px(24.))
                .px(px(8.))
                .gap(px(8.))
                .rounded(theme::R12)
                .bg(p.fill)
                .text_color(p.label_2)
                .whitespace_nowrap()
                .when_some(dot, |d, c| d.child(Self::dot(c)))
                .child(text)
        });
        let sub = h_flex()
            .mt(px(2.))
            .gap(px(12.))
            .items_center()
            .text_size(theme::T12)
            .line_height(px(16.))
            .text_color(p.label_2)
            .child(div().font_family(theme::MONO).child(v.span))
            .child(v.keep)
            .child(v.freed)
            .children(chip);

        let mut presets = h_flex().gap(px(4.)).flex_shrink_0();
        let has_sug = self.m.rec().is_some_and(|r| r.sug.is_some());
        if !saved && self.m.can_trim() {
            if multi {
                presets = presets
                    .child(self.preset_button(
                        "rm-range",
                        "この範囲を外す",
                        false,
                        true,
                        cx,
                        |this, _, cx| {
                            this.m.remove_range();
                            this.after(cx);
                        },
                    ))
                    .child(self.preset_button(
                        "add-range",
                        "＋ 範囲を足す",
                        false,
                        true,
                        cx,
                        |this, _, cx| {
                            this.m.add_range();
                            this.after(cx);
                        },
                    ));
            } else {
                const IDS: [&str; 4] = ["preset-0", "preset-1", "preset-2", "preset-3"];
                for (n, &secs) in self.m.presets.clone().iter().enumerate().take(IDS.len()) {
                    let on = self.m.preset_on(Preset::Last(secs));
                    presets = presets.child(self.preset_button(
                        IDS[n],
                        format!("最後の {secs} 秒"),
                        on,
                        false,
                        cx,
                        move |this, _, cx| {
                            this.m.preset(Preset::Last(secs));
                            this.after(cx);
                        },
                    ));
                }
                let on = self.m.preset_on(Preset::Suggestion);
                // 提案が無い録画では「提案」を出さない（ui-spec v4 §2.5）。
                if has_sug {
                    presets = presets.child(self.preset_button(
                        "preset-sug",
                        "提案",
                        on,
                        false,
                        cx,
                        |this, _, cx| {
                            this.m.preset(Preset::Suggestion);
                            this.after(cx);
                        },
                    ));
                }
                presets = presets.child(self.preset_button(
                    "add-range",
                    "＋ 範囲を足す",
                    false,
                    true,
                    cx,
                    |this, _, cx| {
                        this.m.add_range();
                        this.after(cx);
                    },
                ));
            }
        }
        h_flex()
            .items_end()
            .justify_between()
            .gap(px(16.))
            .mb(px(12.))
            .child(v_flex().min_w_0().child(headline).child(sub))
            .child(presets)
            .into_any_element()
    }

    fn tl_paint_data(&mut self) -> Option<TlPaint> {
        let r = self.m.rec()?.clone();
        let mut thumbs = Vec::new();
        if let Some(list) = self.ctl.strip(&r.path) {
            for t in list {
                if let Some(img) = self.images.get(&t.image) {
                    thumbs.push((t.at.seconds(), img));
                }
            }
        }
        let ready = self.m.ready;
        Some(TlPaint {
            dur: r.dur,
            ranges: if ready { r.ranges.clone() } else { Vec::new() },
            sel: r.sel,
            editable: r.status.is_todo() && ready && self.m.can_trim(),
            ready,
            t: self.m.t,
            thumbs,
            peaks: self.ctl.waveform(&r.path).map(|w| w.peaks.clone()),
            body_dragging: matches!(self.m.drag, Some(Drag::Body { moved: true, .. })),
        })
    }

    fn render_timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let Some(data) = self.tl_paint_data() else {
            return div().into_any_element();
        };
        let entity = cx.entity();
        let tl_cell = self.tl_bounds.clone();
        let width = f32::from(tl_cell.get().size.width);
        let dur = data.dur.max(0.001);
        let frac = move |t: f64| (t / dur) as f32;

        // 目盛り（30 秒ごと）
        let mut labels = Vec::new();
        let mut t = 0.0;
        while t <= data.dur {
            labels.push(
                div()
                    .absolute()
                    .left(relative(frac(t)))
                    .ml(px(2.))
                    .top(px(-2.))
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .line_height(px(16.))
                    .text_color(p.label_3)
                    .child(fmt_time(t, false)),
            );
            t += tl::LABEL_EVERY;
        }
        // 範囲の番号（複数のとき）
        let numbers: Vec<_> = if data.ranges.len() > 1 {
            data.ranges
                .iter()
                .enumerate()
                .map(|(i, x)| {
                    div()
                        .absolute()
                        .left(relative(frac(x.s)))
                        .ml(px(8.))
                        .top(px(tl::STRIP_Y + 4.0))
                        .font_family(theme::MONO)
                        .text_size(theme::T12)
                        .line_height(px(16.))
                        .font_weight(theme::W500)
                        .text_color(p.on_color)
                        .child(format!("{}", i + 1))
                })
                .collect()
        } else {
            Vec::new()
        };
        let tip = self.render_tip(width, cx);

        let ent_paint = entity.clone();
        let tl_paint = tl_cell.clone();
        let canvas_el = canvas(
            move |b, window, _| {
                let old = tl_cell.replace(b);
                if old.size != b.size {
                    window.refresh();
                }
                // 当たりの領域（カーソルの形）。
                let w = f32::from(b.size.width);
                let x_of = |t: f64| (t / dur) as f32 * w;
                let strip = |x0: f32, x1: f32| {
                    Bounds::new(
                        point(b.origin.x + px(x0), b.origin.y + px(tl::STRIP_Y)),
                        size(px((x1 - x0).max(0.0)), px(tl::STRIP_H)),
                    )
                };
                let mut hits = Vec::new();
                for x in &data.ranges {
                    let hb =
                        window.insert_hitbox(strip(x_of(x.s), x_of(x.e)), HitboxBehavior::Normal);
                    hits.push((
                        hb,
                        if !data.editable {
                            CursorStyle::PointingHand
                        } else if data.body_dragging {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        },
                    ));
                }
                if data.editable
                    && let Some(x) = data.ranges.get(data.sel)
                {
                    let (xs, xe) = (x_of(x.s), x_of(x.e));
                    for hb in [strip(xs - tl::HANDLE_W, xs), strip(xe, xe + tl::HANDLE_W)] {
                        hits.push((
                            window.insert_hitbox(hb, HitboxBehavior::Normal),
                            CursorStyle::ResizeLeftRight,
                        ));
                    }
                }
                (data, hits)
            },
            move |b, (data, hits), window, _| {
                for (hb, style) in &hits {
                    window.set_cursor_style(*style, hb);
                }
                paint_timeline(window, b, &data, &p);
                Self::track_drag(window, &ent_paint, &tl_paint);
            },
        )
        .absolute()
        .size_full();

        div()
            .id("tl")
            .relative()
            .h(px(tl::HEIGHT))
            .mx(px(tl::MARGIN_X))
            .flex_shrink_0()
            // タイムラインにフォーカスがある間は輪を出す（監査 ux#13）。
            .when(self.kbd_focus == Some("tl"), |d| {
                d.border_2().border_color(p.label).rounded(theme::R4)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    let b = this.tl_bounds.get();
                    this.focus.focus(window, cx);
                    this.kbd_focus = Some("tl");
                    this.m.pointer_down(
                        f32::from(ev.position.x - b.origin.x),
                        f32::from(ev.position.y - b.origin.y),
                        f32::from(b.size.width),
                    );
                    cx.stop_propagation();
                    this.after(cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let b = this.tl_bounds.get();
                let x = f32::from(ev.position.x - b.origin.x);
                this.m.set_hover(Some(x), f32::from(b.size.width));
                cx.notify();
            }))
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                if !*h {
                    this.m.set_hover(None, 0.0);
                    cx.notify();
                }
            }))
            .child(canvas_el)
            .children(labels)
            .children(numbers)
            .children(tip)
            .into_any_element()
    }

    /// ホバーのサムネイル（`.tip`）。タイムラインの上に出す。
    fn render_tip(&mut self, width: f32, _cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.pal;
        let (hx, ht) = self.m.hover?;
        let r = self.m.rec()?.clone();
        let tb = self.ctl.video_time_base();
        let backend = &self.ctl;
        let strip = self.ctl.strip(&r.path);
        let generation = self.ctl.assets.thumbs_gen;
        let thumb = self
            .hover_thumbs
            .get_or(&r.path, generation, ht, |t| {
                backend.thumbnail_at(&r.path, MediaTime::new(tb.from_seconds(t), tb))
            })
            .or_else(|| {
                // 吹き出し用がまだ無ければ、帯の中でその時刻以前の 1 枚で代用する。
                strip.and_then(|list| {
                    list.iter()
                        .rev()
                        .find(|x| x.at.seconds() <= ht)
                        .or_else(|| list.first())
                        .map(|x| x.image.clone())
                })
            });
        let img = thumb.as_ref().and_then(|t| self.images.get(t));
        let tip_w = 176.0 + 8.0 + 2.0;
        let half = tip_w / 2.0;
        let left = hx.clamp(half, (width - half).max(half)) - half;
        let seed = r.seed;
        let elevated = p.elevated;
        let video_bg = p.video_bg;
        // 合成の場面はデモ専用。実録画では実画像が届くまで空にする（ない場面を見せない）。
        let demo = self.player.is_demo();
        let cell = self.tip_bounds.clone();
        let mut el = v_flex()
            .absolute()
            .left(px(left))
            .top(px(-(tl::TIP_H + 8.0)))
            .w(px(tip_w))
            .p(px(4.))
            .rounded(theme::R8)
            .bg(p.elevated)
            .border_1()
            .border_color(p.float_line)
            .child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| match &img {
                        Some(img) => paint::paint_image(window, b, 4.0, img),
                        None if demo => {
                            paint::paint_frame(window, b, ht, seed);
                            paint::paint_corner_masks(window, b, 4.0, elevated);
                        }
                        None => {
                            window.paint_quad(fill(b, video_bg).corner_radii(theme::R4));
                        }
                    },
                )
                .w(px(176.))
                .h(px(99.)),
            )
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .justify_center()
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .line_height(px(16.))
                    .text_color(p.label_2)
                    .child(fmt_time(ht, true)),
            )
            .child(
                canvas(move |b, _, _| cell.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        if !p.dark {
            el = el.shadow(vec![BoxShadow {
                color: p.float_shadow,
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }]);
        }
        Some(el.into_any_element())
    }

    fn render_actions(
        &mut self,
        layout: ActionsLayout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = self.pal;
        let Some(r) = self.m.rec().cloned() else {
            return div().into_any_element();
        };
        let saved = r.status.is_saved();
        let k = self.fx.k("play");
        let playing = self.m.playing || self.m.reviewing();
        let play = div()
            .id("play")
            .test_support()
            .role(Role::Button)
            .aria_label(if playing { "停止" } else { "再生" })
            .aria_keyshortcuts("Space")
            .w(px(40.))
            .h(px(40.))
            .rounded(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .bg(theme::mix(p.fill_2, p.fill_3, k))
            .cursor_pointer()
            .child(paint::icon(
                if playing { Icon::Pause } else { Icon::Play },
                16.0,
                p.label,
            ))
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                this.fx.set("play", *h);
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.m.toggle_play();
                this.after(cx);
            }));
        let tc = h_flex()
            .items_baseline()
            .gap(px(4.))
            .font_family(theme::MONO)
            .text_size(theme::T14)
            .line_height(px(20.))
            .whitespace_nowrap()
            .child(fmt_time(self.m.t, true))
            .child(
                div()
                    .text_color(p.label_3)
                    .child(format!("/ {}", fmt_time(r.dur, false))),
            );
        let vol = self.render_volume(matches!(layout, ActionsLayout::Full), cx);
        let steps = self.m.steps();
        let status = h_flex()
            .gap(px(8.))
            .justify_center()
            .text_size(theme::T12)
            .text_color(p.label_2)
            .whitespace_nowrap()
            .when(!saved, |d| {
                d.child(
                    h_flex()
                        .w(px(120.))
                        .gap(px(4.))
                        .children(steps.iter().map(|&f| {
                            div()
                                .flex_1()
                                .h(px(4.))
                                .rounded(theme::R2)
                                .bg(p.fill_2)
                                .overflow_hidden()
                                .child(div().h_full().w(relative(f as f32)).bg(p.label))
                        })),
                )
            })
            .child(self.m.status_text());
        let go = if saved {
            // 書き出し中はまだ失敗し得る。再保存は成功してからだけ出す。
            let exporting = r.status == RecStatus::Exporting;
            h_flex()
                .gap(px(8.))
                .when(!exporting, |d| {
                    d.child(self.button(
                        "reopen",
                        Btn::Plain,
                        BtnSize::Md,
                        "もう一度保存し直す",
                        None,
                        true,
                        cx,
                        |this, _, cx| {
                            this.m.reopen();
                            this.after(cx);
                        },
                    ))
                })
                .child(self.button(
                    "next",
                    Btn::Primary,
                    BtnSize::Lg,
                    "次へ",
                    Some("Enter"),
                    true,
                    cx,
                    |this, _, cx| {
                        this.m.go_next();
                        this.after(cx);
                    },
                ))
        } else {
            let can = self.m.can_save();
            // 「削除」は 2 段階: 1 度目で「ごみ箱に移す」の危険表示に変わり、
            // 期限のうちにもう一度押すと実行される（いらない録画の軽い削除。片付けとは別）。
            let armed = self.m.trash_is_armed();
            h_flex()
                .gap(px(8.))
                .child(self.button(
                    "trash",
                    if armed { Btn::Danger } else { Btn::Plain },
                    BtnSize::Md,
                    if armed {
                        "ごみ箱に移す"
                    } else {
                        "削除"
                    },
                    None,
                    // 開けなかった録画は中身を確かめられないので移せない。
                    !self.m.is_open_failed(),
                    cx,
                    |this, _, cx| {
                        this.m.trash_press();
                        this.after(cx);
                    },
                ))
                .child(self.button(
                    "skip",
                    Btn::Plain,
                    BtnSize::Md,
                    "スキップ",
                    None,
                    true,
                    cx,
                    |this, _, cx| {
                        this.m.skip();
                        this.after(cx);
                    },
                ))
                .child(self.button(
                    "save",
                    Btn::Primary,
                    BtnSize::Lg,
                    "保存して次へ",
                    Some("Enter"),
                    can,
                    cx,
                    |this, _, cx| {
                        this.m.save_next();
                        this.after(cx);
                    },
                ))
        };
        let playback = h_flex()
            .gap(px(12.))
            .items_center()
            .child(play)
            .child(tc)
            .child(vol);
        match layout {
            ActionsLayout::Full => h_flex()
                .mt(px(16.))
                .items_center()
                .child(playback.flex_1())
                .child(status)
                .child(h_flex().flex_1().justify_end().child(go))
                .into_any_element(),
            // 狭い幅: 進捗と状態を操作行の上に分ける（監査 ux#16）。
            // ボタンの順番はどの幅でも変えない（削除の 2 段階で位置を覚え直させない）。
            ActionsLayout::Narrow => v_flex()
                .mt(px(16.))
                .child(h_flex().justify_center().child(status))
                .child(
                    h_flex()
                        .mt(px(8.))
                        .items_center()
                        .child(playback.flex_1())
                        .child(h_flex().justify_end().child(go)),
                )
                .into_any_element(),
            ActionsLayout::Tiny => v_flex()
                .mt(px(16.))
                .child(h_flex().justify_center().child(status))
                .child(h_flex().mt(px(8.)).child(playback))
                .child(h_flex().mt(px(8.)).justify_end().child(go))
                .into_any_element(),
        }
    }

    fn render_volume(&mut self, full: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let (vol, muted) = (self.m.vol, self.m.muted);
        let icon = if muted || vol == 0 {
            Icon::Muted
        } else if vol < 50 {
            Icon::Volume1
        } else {
            Icon::Volume2
        };
        let k = self.fx.k("vol-btn");
        let cell = self.vol_bounds.clone();
        let ent = cx.entity();
        let set_from_x = |this: &mut Self, x: Pixels| {
            let b = this.vol_bounds.get();
            let w = f32::from(b.size.width).max(1.0);
            let v = (f32::from(x - b.origin.x) / w).clamp(0.0, 1.0) * 100.0;
            this.m.set_volume(v as f64, false);
        };
        let track_alpha = if muted { 0.4 } else { 1.0 };
        h_flex()
            .ml(px(8.))
            .gap(px(4.))
            .items_center()
            // ホイールは音量欄のどこでも効く（監査 ux#17）。内側には置かない（二重処理防止）。
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(16.)).y);
                if dy != 0.0 {
                    this.m.nudge_volume(if dy > 0.0 { 5.0 } else { -5.0 });
                    this.after(cx);
                }
            }))
            .child(
                div()
                    .id("vol-btn")
                    .test_support()
                    .role(Role::Button)
                    .aria_label(if muted { "音を出す" } else { "消音" })
                    .aria_keyshortcuts("M")
                    .w(px(32.))
                    .h(px(32.))
                    .rounded(theme::R8)
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::mix(theme::alpha(p.fill_2, 0.0), p.fill_2, k))
                    .cursor_pointer()
                    .child(paint::icon(icon, 16.0, theme::mix(p.label_2, p.label, k)))
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.fx.set("vol-btn", *h);
                        cx.notify();
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.m.toggle_mute();
                        this.after(cx);
                    })),
            )
            .child(
                div()
                    .id("vol")
                    .test_support()
                    // 読み上げ: 名前は「プレビューの音量」、値は効いている音量
                    // （消音中は 0）。1 段はホイールと同じ 5%（ui-spec §4）。
                    .role(Role::Slider)
                    .aria_label("プレビューの音量")
                    .aria_numeric_value(if muted { 0.0 } else { vol as f64 })
                    .aria_min_numeric_value(0.0)
                    .aria_max_numeric_value(100.0)
                    .aria_numeric_value_step(5.0)
                    .aria_orientation(Orientation::Horizontal)
                    .on_a11y_action(gpui_kit::accesskit::Action::SetValue, {
                        let ent = cx.entity();
                        move |data, _, cx| {
                            let v = data.and_then(|d| match d {
                                gpui_kit::accesskit::ActionData::NumericValue(v) => Some(*v),
                                gpui_kit::accesskit::ActionData::Value(v) => v.parse::<f64>().ok(),
                                _ => None,
                            });
                            if let Some(v) = v {
                                ent.update(cx, |this, cx| {
                                    this.m.set_volume(v.clamp(0.0, 100.0), false);
                                    this.after(cx);
                                });
                            }
                        }
                    })
                    .on_a11y_action(gpui_kit::accesskit::Action::Increment, {
                        let ent = cx.entity();
                        move |_, _, cx| {
                            ent.update(cx, |this, cx| {
                                this.m.nudge_volume(5.0);
                                this.after(cx);
                            });
                        }
                    })
                    .on_a11y_action(gpui_kit::accesskit::Action::Decrement, {
                        let ent = cx.entity();
                        move |_, _, cx| {
                            ent.update(cx, |this, cx| {
                                this.m.nudge_volume(-5.0);
                                this.after(cx);
                            });
                        }
                    })
                    .w(px(if full { 96. } else { 64. }))
                    .h(px(32.))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.vol_drag = true;
                            set_from_x(this, ev.position.x);
                            cx.stop_propagation();
                            this.after(cx);
                        }),
                    )
                    .child(
                        canvas(
                            move |b, _, _| cell.set(b),
                            move |b, _, window, _| {
                                let w = f32::from(b.size.width);
                                let y = b.origin.y + (b.size.height - px(4.)) / 2.0;
                                let x = w * vol as f32 / 100.0;
                                window.paint_quad(
                                    fill(
                                        Bounds::new(point(b.origin.x, y), size(px(w), px(4.))),
                                        theme::alpha(p.fill_3, track_alpha),
                                    )
                                    .corner_radii(theme::R2),
                                );
                                window.paint_quad(
                                    fill(
                                        Bounds::new(point(b.origin.x, y), size(px(x), px(4.))),
                                        theme::alpha(p.label_2, track_alpha),
                                    )
                                    .corner_radii(theme::R2),
                                );
                                let knob = Bounds::new(
                                    point(
                                        b.origin.x + px(x - 6.0),
                                        b.origin.y + (b.size.height - px(12.)) / 2.0,
                                    ),
                                    size(px(12.), px(12.)),
                                );
                                window.paint_quad(
                                    fill(knob, theme::alpha(p.label, track_alpha))
                                        .corner_radii(px(6.)),
                                );
                                let ent = ent.clone();
                                let ent_up = ent.clone();
                                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                                    if phase != DispatchPhase::Bubble {
                                        return;
                                    }
                                    ent.update(cx, |this, cx| {
                                        if this.vol_drag {
                                            if ev.pressed_button != Some(MouseButton::Left) {
                                                this.vol_drag = false;
                                            } else {
                                                set_from_x(this, ev.position.x);
                                            }
                                            this.after(cx);
                                        }
                                    });
                                });
                                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                                    if phase != DispatchPhase::Bubble
                                        || ev.button != MouseButton::Left
                                    {
                                        return;
                                    }
                                    ent_up.update(cx, |this, cx| {
                                        if this.vol_drag {
                                            this.vol_drag = false;
                                            this.after(cx);
                                        }
                                    });
                                });
                            },
                        )
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .w(px(32.))
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .whitespace_nowrap()
                    .child(if muted {
                        "消音".to_string()
                    } else {
                        format!("{vol}%")
                    }),
            )
    }

    /// 帯の上で始めたドラッグをウィンドウ全体で追う（描画のたびに登録する）。
    pub(super) fn track_drag(
        window: &mut Window,
        view: &Entity<Self>,
        strip: &Rc<Cell<Bounds<Pixels>>>,
    ) {
        let (ent, cell) = (view.clone(), strip.clone());
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            ent.update(cx, |this, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    if this.m.dragging() {
                        this.m.pointer_up();
                        this.after(cx);
                    }
                    return;
                }
                if this.m.dragging() {
                    let b = cell.get();
                    this.m.pointer_move(
                        f32::from(ev.position.x - b.origin.x),
                        f32::from(b.size.width),
                    );
                    this.after(cx);
                }
            });
        });
        let ent = view.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                return;
            }
            ent.update(cx, |this, cx| {
                if this.m.dragging() {
                    this.m.pointer_up();
                    this.after(cx);
                }
            });
        });
    }

    /// 映像。面いっぱいに 16:9 で収め、角を `radius` で丸める。
    pub(crate) fn video_layer(
        &mut self,
        radius: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = self.pal;
        let scale = window.scale_factor();
        let cutouts = self.overlay_cutouts(scale);
        let entity = cx.entity();
        let entity2 = entity.clone();
        let (t, seed) = (self.m.t, self.m.rec().map(|r| r.seed).unwrap_or(1));
        let active = self.player.is_active();
        // 合成映像の角は、下に見えている ambient 背景と同じ色で覆う。
        // ここで get しても同じキーならキャッシュ済みを返すだけで、root の背景と共有される。
        let real = self
            .player
            .frame()
            .map(|f| (f.width, f.height, f.bgra, f.pts));
        let ambient = if self.look.is_some() {
            None
        } else {
            self.ambient.get(t, seed, real, &p, self.glass)
        };
        canvas(
            move |b, _, cx| {
                // 16:9 で収める（`.video { aspect-ratio: 16/9; height: 100%; max-width: 100% }`）。
                let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
                let (mut w, mut h) = (bh * 16.0 / 9.0, bh);
                if w > bw {
                    w = bw;
                    h = bw * 9.0 / 16.0;
                }
                let x = f32::from(b.origin.x) + (bw - w) / 2.0;
                let y = f32::from(b.origin.y) + (bh - h) / 2.0;
                let rect = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
                // 端数は内側へ丸める（GPUI 側の描画を踏まない）。
                let phys = PhysRect {
                    x: (x * scale).ceil() as i32,
                    y: (y * scale).ceil() as i32,
                    w: ((x + w) * scale).floor() as i32 - (x * scale).ceil() as i32,
                    h: ((y + h) * scale).floor() as i32 - (y * scale).ceil() as i32,
                };
                entity.update(cx, |this, _| {
                    if phys.w > 0 && phys.h > 0 {
                        this.player.set_output_size(phys.w as u32, phys.h as u32);
                    }
                    this.player.place(Some(Placement {
                        rect: phys,
                        radius: (radius * scale).round() as i32,
                        cutouts: cutouts.clone(),
                    }));
                });
                rect
            },
            move |_, rect, window, cx| {
                if active && entity2.read(cx).player.use_alhazen() {
                    // alhazen: 復号済みフレームを直接描く（子 HWND は無い）。
                    let prep = entity2.update(cx, |this, _| {
                        let f = match this.player.frame() {
                            Some(f) => f,
                            None => return None,
                        };
                        if this.video_img_pts == Some(f.pts)
                            && let Some(img) = &this.video_img
                        {
                            return Some((img.clone(), None));
                        }
                        let buf = image::RgbaImage::from_raw(f.width, f.height, f.bgra.to_vec())?;
                        let img =
                            Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(buf)]));
                        let retired = this.video_img.replace(img.clone());
                        this.video_img_pts = Some(f.pts);
                        this.perf.borrow_mut().on_video_frame();
                        Some((img, retired))
                    });
                    if let Some((img, retired)) = prep {
                        // 退役した画像を atlas から外す（フレームごとに新しいので溜まる）。
                        if let Some(old) = retired {
                            let _ = window.drop_image(old);
                        }
                        paint::paint_image(window, rect, radius, &img);
                    } else {
                        window.paint_quad(fill(rect, p.video_bg).corner_radii(px(radius)));
                    }
                    // 再生中は vsync で描き直す（フレームの更新を拾い続ける）。
                    if entity2.update(cx, |this, _| this.player.alhazen_playing()) {
                        window.request_animation_frame();
                    }
                } else if active {
                    window.paint_quad(fill(rect, p.video_bg).corner_radii(px(radius)));
                } else if entity2.read(cx).player.is_demo() {
                    // 合成の場面はデモ・試験専用。実録画で描くと、録画に無い場面が
                    // 残す位置の手掛かりに見えてしまう。
                    paint::paint_frame(window, rect, t, seed);
                    if let Some(img) = &ambient {
                        paint::paint_corner_masks_ambient(window, rect, radius, img);
                    } else {
                        paint::paint_corner_masks(window, rect, radius, p.bg);
                    }
                } else {
                    // 実録画なのに映像が無い（開けなかった・読み込み中）: 空のままにする。
                    window.paint_quad(fill(rect, p.video_bg).corner_radii(px(radius)));
                }
            },
        )
        .size_full()
    }

    pub(crate) fn render_review(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = self.pal;
        if self.m.rec().is_none() {
            self.player.place(None);
            // 開ける録画が無い理由を中央に出す（監査 ux#7）。
            if let Some(msg) = self.m.empty_message() {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().text_size(theme::T13).text_color(p.label_3).child(msg))
                    .into_any_element();
            }
            return div().into_any_element();
        }
        let video = self.video_layer(16.0, window, cx);

        let verdict = self.render_verdict(cx).into_any_element();
        let timeline = self.render_timeline(cx);
        // 操作行が使える幅 = 窓 − 左右の余白 24 − 一覧 288 − 間隔 12 − 面の内余白 40（監査 ux#16）。
        let avail_w =
            f32::from(window.viewport_size().width) - 24.0 - crate::ui::SIDEBAR_W - 12.0 - 40.0;
        let actions = self.render_actions(actions_layout(avail_w), cx);
        v_flex()
            .size_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pt(px(VIDEO_PAD.0))
                    .px(px(VIDEO_PAD.1))
                    .pb(px(VIDEO_PAD.2))
                    .child(video),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .relative()
                    .rounded(theme::R20)
                    .overflow_hidden()
                    .shadow(vec![BoxShadow {
                        color: p.panel_shadow,
                        offset: point(px(0.), px(12.)),
                        blur_radius: px(32.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(glass::surface(p, theme::R20, self.glass))
                    .child(
                        v_flex()
                            .px(px(20.))
                            .py(px(16.))
                            .child(verdict)
                            .child(timeline)
                            .child(actions),
                    ),
            )
            .into_any_element()
    }

    /// `--bench`: 端のドラッグ（往復）→ ホバー（往復）を流し、フレーム時間を記録する。
    pub(crate) fn drive_bench(&mut self, window: &mut Window) {
        let b = self.tl_bounds.get();
        let w = f32::from(b.size.width);
        let ready = w > 0.0
            && self.m.rec().is_some_and(|r| {
                self.ctl.strip(&r.path).is_some() && self.ctl.waveform(&r.path).is_some()
            });
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        window.request_animation_frame();
        if !ready {
            return;
        }
        let f = bench.frame;
        bench.frame += 1;
        {
            let mut perf = self.perf.borrow_mut();
            if f == 0 {
                perf.start_recording();
            } else {
                // 直前のフレームの計測を、そのフェーズへ振り分ける。
                perf.collect_frame(bench, f);
            }
        }
        let r = self.m.rec().and_then(|r| r.selected());
        let Some(sel) = r else { return };
        let phase = f as f32 / BENCH_PHASE as f32;
        if f == 0 {
            // 左の端をつかむ。
            let xs = self.m.x_of(sel.s, w);
            self.m.pointer_down(xs - 4.0, tl::STRIP_Y + 20.0, w);
        } else if f < BENCH_PHASE {
            // 端を 40% 幅の範囲で往復させる（毎フレーム吸着・確認の取り消しが走る）。
            let x = w * (0.35 + 0.2 * (phase * std::f32::consts::TAU).sin());
            self.m.pointer_move(x, w);
            self.m.set_hover(Some(x), w);
        } else if f == BENCH_PHASE {
            self.m.pointer_up();
        } else if f < BENCH_PHASE * 2 {
            let k = (f - BENCH_PHASE) as f32 / BENCH_PHASE as f32;
            let x = w * (0.5 + 0.48 * (k * std::f32::consts::TAU).sin());
            self.m.set_hover(Some(x), w);
        } else {
            self.finish_bench(window);
        }
    }

    fn finish_bench(&mut self, window: &mut Window) {
        let Some(bench) = self.bench.take() else {
            return;
        };
        let perf = self.perf.borrow();
        let all_work: Vec<f64> = bench
            .drag_work
            .iter()
            .chain(&bench.hover_work)
            .copied()
            .collect();
        let all_iv: Vec<f64> = bench
            .drag_interval
            .iter()
            .chain(&bench.hover_interval)
            .copied()
            .collect();
        let (first_video_ms, video_frames) = perf.video_stats();
        let report = serde_json::json!({
            "scale_factor": window.scale_factor(),
            "viewport": [f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)],
            "drag": { "work_ms": super::perf::stats(&bench.drag_work), "interval_ms": super::perf::stats(&bench.drag_interval) },
            "hover": { "work_ms": super::perf::stats(&bench.hover_work), "interval_ms": super::perf::stats(&bench.hover_interval) },
            "all": { "work_ms": super::perf::stats(&all_work), "interval_ms": super::perf::stats(&all_iv) },
            "main_ms_since_process": perf.main_ms_since_process,
            "first_paint_ms_since_process": perf.first_paint_ms_since_process,
            "player": if self.player.is_demo() { "demo" } else if self.player.use_alhazen() { "alhazen" } else { "mpv" },
            "player_active": self.player.is_active(),
            "selected_seconds": self.m.rec().and_then(|r| r.selected()).map(|r| [r.s, r.e]),
            "manual": self.m.manual,
            "reviewing": self.m.reviewing(),
            "can_save": self.m.can_save(),
            "alhazen_frames": video_frames,
            "first_video_frame_ms_since_process": first_video_ms.or_else(|| self.player.first_frame_at().map(|t| {
                super::perf::ms_since_process_start() - t.elapsed().as_secs_f64() * 1000.0
            })),
            "mpv_active": !self.player.use_alhazen() && self.player.is_active(),
            "video_host_moves": self.player.host_moves(),
        });
        let _ = std::fs::write(
            &bench.out,
            serde_json::to_string_pretty(&report).unwrap_or_default(),
        );
        drop(perf);
        self.perf.borrow_mut().stop_recording();
        if bench.exit_after {
            std::process::exit(0);
        }
    }
}

/// タイムライン本体を描く（サムネイル帯・暗転・波形・枠・つまみ・再生位置）。
fn paint_timeline(window: &mut Window, b: Bounds<Pixels>, d: &TlPaint, p: &theme::Palette) {
    let w = f32::from(b.size.width);
    let o = b.origin;
    let dur = d.dur.max(0.001);
    let x_of = |t: f64| (t / dur) as f32 * w;
    let at = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
    let strip = Bounds::new(at(0., tl::STRIP_Y), size(px(w), px(tl::STRIP_H)));

    // サムネイル帯（56px の高さで 16:9 の枠を敷き詰め、各枠の中央の時刻に近い絵を置く）
    window.paint_quad(fill(strip, p.fill_2));
    let tw = tl::STRIP_H * 16.0 / 9.0;
    if !d.thumbs.is_empty() {
        window.with_content_mask(Some(ContentMask { bounds: strip }), |window| {
            let mut x = 0.0;
            while x < w {
                let center = ((x + tw / 2.0) / w) as f64 * dur;
                let i = d.thumbs.partition_point(|(t, _)| *t < center);
                let pick = match (
                    i.checked_sub(1).and_then(|j| d.thumbs.get(j)),
                    d.thumbs.get(i),
                ) {
                    (Some(l), Some(r)) => {
                        if center - l.0 < r.0 - center {
                            l
                        } else {
                            r
                        }
                    }
                    (Some(l), None) => l,
                    (None, Some(r)) => r,
                    _ => break,
                };
                let bb = Bounds::new(at(x, tl::STRIP_Y), size(px(tw), px(tl::STRIP_H)));
                paint::paint_image(window, bb, 0.0, &pick.1);
                x += tw;
            }
        });
    }
    // 範囲の外を暗くする（索引ができるまでは範囲を出さないので暗くもしない）
    let mut sorted = d.ranges.clone();
    if !d.ready {
        sorted.clear();
    }
    sorted.sort_by(|a, b| a.s.total_cmp(&b.s));
    let mut cx0 = 0.0f32;
    for x in &sorted {
        let xs = x_of(x.s);
        if xs > cx0 {
            window.paint_quad(fill(
                Bounds::new(at(cx0, tl::STRIP_Y), size(px(xs - cx0), px(tl::STRIP_H))),
                p.dim,
            ));
        }
        cx0 = cx0.max(x_of(x.e));
    }
    if cx0 < w && d.ready {
        window.paint_quad(fill(
            Bounds::new(at(cx0, tl::STRIP_Y), size(px(w - cx0), px(tl::STRIP_H))),
            p.dim,
        ));
    }
    paint::paint_corner_masks(window, strip, 8.0, p.window);

    // 波形（3px ごとに幅 2 の棒。範囲の中は濃く）
    if let Some(peaks) = &d.peaks
        && !peaks.is_empty()
    {
        let n = peaks.len();
        let mid = tl::WAVE_Y + tl::WAVE_H / 2.0;
        let mut x = 0.0f32;
        let in_ranges: Vec<(f32, f32)> = d.ranges.iter().map(|r| (x_of(r.s), x_of(r.e))).collect();
        while x < w {
            let i0 = ((x / w) as f64 * n as f64).floor() as usize;
            let i1 = (((x + tl::WAVE_STEP) / w) as f64 * n as f64).ceil() as usize;
            let a = peaks[i0.min(n - 1)..i1.clamp(i0 + 1, n)]
                .iter()
                .fold(0.0f32, |m, v| m.max(*v));
            let hh = (a * tl::WAVE_H).max(2.0);
            let inside = in_ranges.iter().any(|(s, e)| x >= *s && x <= *e);
            window.paint_quad(
                fill(
                    Bounds::new(at(x, mid - hh / 2.0), size(px(2.), px(hh))),
                    if inside { p.wave_in } else { p.wave },
                )
                .corner_radii(px(1.)),
            );
            x += tl::WAVE_STEP;
        }
    }

    // ほかの範囲: 白い線の枠（内側 2px、角丸 8）
    for (i, x) in d.ranges.iter().enumerate() {
        if i == d.sel {
            continue;
        }
        let (xs, xe) = (x_of(x.s), x_of(x.e));
        window.paint_quad(quad(
            Bounds::new(
                at(xs, tl::STRIP_Y),
                size(px((xe - xs).max(4.0)), px(tl::STRIP_H)),
            ),
            theme::R8,
            theme::alpha(p.ring_other, 0.0),
            px(2.),
            p.ring_other,
            BorderStyle::Solid,
        ));
    }
    // 選んでいる範囲: 太い黄色の枠と端（しるし）
    if let Some(x) = d.ranges.get(d.sel) {
        let (xs, xe) = (x_of(x.s), x_of(x.e));
        let bw = tl::TRIM_BORDER;
        window.paint_quad(fill(
            Bounds::new(at(xs, tl::STRIP_Y), size(px(xe - xs), px(bw))),
            p.trim,
        ));
        window.paint_quad(fill(
            Bounds::new(
                at(xs, tl::STRIP_Y + tl::STRIP_H - bw),
                size(px(xe - xs), px(bw)),
            ),
            p.trim,
        ));
        for (hx, left) in [(xs - tl::HANDLE_W, true), (xe, false)] {
            let hb = Bounds::new(at(hx, tl::STRIP_Y), size(px(tl::HANDLE_W), px(tl::STRIP_H)));
            let r = if left {
                Corners {
                    top_left: theme::R8,
                    bottom_left: theme::R8,
                    top_right: px(0.),
                    bottom_right: px(0.),
                }
            } else {
                Corners {
                    top_left: px(0.),
                    bottom_left: px(0.),
                    top_right: theme::R8,
                    bottom_right: theme::R8,
                }
            };
            window.paint_quad(fill(hb, p.trim).corner_radii(r));
            window.paint_quad(
                fill(
                    Bounds::new(
                        at(
                            hx + tl::HANDLE_W / 2.0 - 1.0,
                            tl::STRIP_Y + tl::STRIP_H / 2.0 - 8.0,
                        ),
                        size(px(2.), px(16.)),
                    ),
                    p.grip,
                )
                .corner_radii(px(1.)),
            );
        }
    }

    // 再生位置（線 2px と丸 12px。縁は 1px の暗い線）
    let xp = x_of(d.t);
    window.paint_quad(
        fill(
            Bounds::new(at(xp - 2.0, 11.0), size(px(4.), px(tl::HEIGHT - 11.0))),
            p.playhead_ring,
        )
        .corner_radii(px(2.)),
    );
    window.paint_quad(
        fill(
            Bounds::new(at(xp - 1.0, 12.0), size(px(2.), px(tl::HEIGHT - 12.0))),
            p.label,
        )
        .corner_radii(px(1.)),
    );
    window.paint_quad(
        fill(
            Bounds::new(at(xp - 7.0, 7.0), size(px(14.), px(14.))),
            p.playhead_ring,
        )
        .corner_radii(px(7.)),
    );
    window.paint_quad(
        fill(
            Bounds::new(at(xp - 6.0, 8.0), size(px(12.), px(12.))),
            p.label,
        )
        .corner_radii(px(6.)),
    );
}

#[cfg(test)]
mod tests {
    use super::{ActionsLayout, actions_layout};

    // 監査 ux#16: 最小幅 960 では進捗と状態が操作行から独立する。
    #[test]
    fn minimum_window_width_separates_status_row() {
        // 960 − 余白 24 − 一覧 288 − 間隔 12 − 面の内余白 40 = 596
        let avail = 960.0 - 24.0 - crate::ui::SIDEBAR_W - 12.0 - 40.0;
        assert!((avail - 596.0).abs() < 0.01);
        assert_eq!(actions_layout(avail), ActionsLayout::Tiny);
    }

    #[test]
    fn layout_tiers_widen_back_to_single_row() {
        assert_eq!(actions_layout(599.9), ActionsLayout::Tiny);
        assert_eq!(actions_layout(600.0), ActionsLayout::Narrow);
        assert_eq!(actions_layout(819.9), ActionsLayout::Narrow);
        assert_eq!(actions_layout(820.0), ActionsLayout::Full);
        assert_eq!(actions_layout(1200.0), ActionsLayout::Full);
    }
}
