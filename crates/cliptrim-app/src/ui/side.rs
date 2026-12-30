//! サイドバー（リプレイの受信箱）: これから / 保存済み・進み具合・片付けへの入口。

use crate::frame::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{AppView, Btn, BtnSize, SIDEBAR_W};
use super::{glass, paint};
use crate::model::{RecStatus, Screen, fmt_bytes, fmt_time};
use crate::theme;

/// 見出しの高さ（pt 24 + 文字 16 + pb 8）。
const GROUP_H: f32 = 48.0;
/// 行の占有高さ（border を含む 58 + margin-top 2）。
const ROW_H: f32 = 60.0;
/// スクロールの端でチラつかないよう、画面の外側まで組み立てる幅。
const SIDE_OVERDRAW: f32 = 120.0;

#[derive(Clone, Copy)]
enum SideEntry {
    TodoHead,
    SavedHead,
    Row(usize),
}

impl SideEntry {
    fn height(self) -> f32 {
        match self {
            Self::TodoHead | Self::SavedHead => GROUP_H,
            Self::Row(_) => ROW_H,
        }
    }
}

impl AppView {
    fn group_label(&self, text: String) -> Div {
        div()
            .pt(px(24.))
            .px(px(8.))
            .pb(px(8.))
            .text_size(theme::T12)
            .line_height(px(16.))
            .text_color(self.pal.label_3)
            .child(text)
    }

    fn rec_row(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let r = &self.m.recording(i);
        let id = super::fx::id_at("rec", i);
        let cur = self.m.cur == Some(i) && self.m.screen != Screen::Tidy;
        let k = self.fx.k(id);
        let bg = if cur {
            p.fill_2
        } else {
            theme::mix(theme::alpha(p.fill, 0.0), p.fill, k)
        };
        let done = r.status.is_saved();
        let thumb = self.ctl.row_image(&r.path).and_then(|t| self.images.get(t));
        let ranges: Vec<(f32, f32)> = if r.status == RecStatus::Live || r.dur <= 0.0 {
            Vec::new()
        } else {
            r.ranges
                .iter()
                .chain(r.sug.iter().filter(|_| r.ranges.is_empty()))
                .map(|x| ((x.s / r.dur) as f32, (x.len() / r.dur) as f32))
                .collect()
        };
        // 角の覆いは行の面の色（サイドバーの上に行の背景を重ねた色）。
        let under = theme::over(p.sidebar, bg);
        let (video_bg, trim) = (p.video_bg, p.trim);
        let detail: AnyElement = match r.status {
            RecStatus::Saved => h_flex()
                .gap(px(4.))
                .child(div().text_color(p.green).child("保存済み"))
                .child(format!(
                    "・{}{}",
                    fmt_time(r.keep_len(), false),
                    if r.is_multi() {
                        format!("・{} か所", r.ranges.len())
                    } else {
                        String::new()
                    }
                ))
                .into_any_element(),
            RecStatus::Exporting => div().child("保存中…").into_any_element(),
            RecStatus::Live => div().text_color(p.red).child("録画中").into_any_element(),
            RecStatus::Failed => div()
                .text_color(p.red)
                .child(match &r.save_error {
                    // 短い理由は行に残す（監査 ux#20）。
                    Some(err) => format!("保存できませんでした・{err}"),
                    None => "保存できませんでした".to_string(),
                })
                .into_any_element(),
            RecStatus::Skipped => h_flex()
                .gap(px(4.))
                .child(format!("{}・", fmt_time(r.dur, false)))
                .child(div().text_color(p.label_2).child("スキップ"))
                .into_any_element(),
            _ if r.dur <= 0.0 => div().child("準備しています").into_any_element(),
            _ if self.m.row_preparing(i) => div()
                .child(format!("{}・提案を計算中", fmt_time(r.dur, false)))
                .into_any_element(),
            _ => div()
                .child(match r.sug {
                    Some(s) => format!(
                        "{}・提案 {}",
                        fmt_time(r.dur, false),
                        fmt_time(r.dur - s.s, false)
                    ),
                    None => format!("{}・提案なし", fmt_time(r.dur, false)),
                })
                .into_any_element(),
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(12.))
            .p(px(8.))
            .mt(px(2.))
            .rounded(theme::R12)
            .bg(bg)
            .border_1()
            .border_color(if cur {
                p.separator
            } else {
                theme::alpha(p.separator, 0.0)
            })
            .cursor_pointer()
            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                this.fx.set(id, *h);
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.m.open(i);
                this.after(cx);
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        window.paint_quad(fill(b, video_bg).corner_radii(theme::R6));
                        if let Some(img) = &thumb {
                            paint::paint_image(window, b, 6.0, img);
                            if done {
                                // `.rec.done canvas { opacity: .55 }`（黒の上）
                                window.paint_quad(
                                    fill(b, theme::alpha(video_bg, 0.45)).corner_radii(theme::R6),
                                );
                            }
                        }
                        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                        for (s, len) in &ranges {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(b.origin.x + px(s * w), b.origin.y + px(h - 4.0)),
                                    size(px((len * w).max(1.0)), px(4.)),
                                ),
                                trim,
                            ));
                        }
                        paint::paint_corner_masks(window, b, 6.0, under);
                    },
                )
                .w(px(72.))
                .h(px(40.))
                .flex_shrink_0(),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_weight(if cur { theme::W500 } else { theme::W400 })
                            .child(r.short_name()),
                    )
                    .child(
                        div()
                            .text_size(theme::T12)
                            .line_height(px(16.))
                            .text_color(p.label_3)
                            .child(detail),
                    ),
            )
            .into_any_element()
    }

    /// 保存先の 1 行（ui-spec v4 §13.1-7）。押すと変更、保存できない理由はその下に。
    fn render_output_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let Some(label) = self.m.output_label.clone() else {
            return div().into_any_element();
        };
        let k = self.fx.k("out-pick");
        v_flex()
            .px(px(8.))
            .py(px(8.))
            .border_t_1()
            .border_color(p.separator)
            .child(
                h_flex()
                    .id("out-pick")
                    .gap(px(8.))
                    .px(px(8.))
                    .h(px(28.))
                    .rounded(theme::R12)
                    .bg(theme::mix(theme::alpha(p.fill, 0.0), p.fill, k))
                    .text_size(theme::T12)
                    .cursor_pointer()
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.fx.set("out-pick", *h);
                        cx.notify();
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_output_dir(cx)))
                    .child(div().flex_shrink_0().text_color(p.label_3).child("保存先"))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme::mix(p.label_2, p.label, k))
                            .child(label),
                    ),
            )
            .when_some(self.m.output_problem.clone(), |d, why| {
                d.child(
                    div()
                        .px(px(8.))
                        .pt(px(4.))
                        .text_size(theme::T12)
                        .line_height(px(16.))
                        .text_color(p.red)
                        .child(why),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_sidebar(
        &mut self,
        cx: &mut Context<Self>,
        window_h: f32,
    ) -> impl IntoElement + use<> {
        let p = self.pal;
        let head = |t: Div, s: Option<AnyElement>| {
            h_flex()
                .px(px(16.))
                .pt(px(16.))
                .pb(px(12.))
                .items_baseline()
                .justify_between()
                .gap(px(8.))
                .child(t)
                .when_some(s, |d, s| d.child(s))
        };
        let title = div()
            .font_family(theme::FONT_DISPLAY)
            .text_size(theme::T14)
            .line_height(px(20.))
            .font_weight(theme::W500)
            .child("リプレイ");
        let side = v_flex()
            .w(px(SIDEBAR_W))
            .flex_shrink_0()
            .h_full()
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
            .child(glass::surface(p, theme::R20, self.glass));
        if self.m.screen == Screen::Empty {
            return side.child(head(title, None)).child(
                div()
                    .px(px(20.))
                    .pt(px(24.))
                    .text_size(theme::T12)
                    .line_height(px(16.))
                    .text_color(p.label_3)
                    .child("フォルダーを選ぶと、ここに並びます"),
            );
        }
        let (done, total) = self.m.progress();
        let todo = self.m.todo_indices();
        let saved = self.m.saved_indices();
        let (verified, freed) = self.m.verified_summary();
        // 一覧は数百本になりうるので、見えている前後だけを組み立てる。
        // 行・見出しの高さはトークンで決まっているため、上下の spacer で元の流れと同じ位置にする。
        let mut entries = Vec::with_capacity(todo.len() + saved.len() + 2);
        entries.push(SideEntry::TodoHead);
        entries.extend(todo.iter().copied().map(SideEntry::Row));
        entries.push(SideEntry::SavedHead);
        entries.extend(saved.iter().copied().map(SideEntry::Row));

        let scroll_y = (-f32::from(self.side_scroll.offset().y)).max(0.0);
        let measured_h = f32::from(self.side_scroll.bounds().size.height);
        let viewport_h = if measured_h > 1.0 {
            measured_h
        } else {
            // 最初のフレームでは前回の bounds が無い。実際の一覧はウィンドウより低いので、
            // これを上限にしても見える分より多くは組み立てない。
            window_h
        };
        let show_from = (scroll_y - SIDE_OVERDRAW).max(0.0);
        let show_to = scroll_y + viewport_h + SIDE_OVERDRAW;
        let mut before = 0.0;
        let mut after = 0.0;
        let mut y = 0.0;
        let mut visible = Vec::new();
        let mut entered = false;
        for entry in entries {
            let h = entry.height();
            let end = y + h;
            if end > show_from && y < show_to {
                entered = true;
                visible.push(entry);
            } else if entered {
                after += h;
            } else {
                before += h;
            }
            y = end;
        }
        let visible_rows: Vec<usize> = visible
            .iter()
            .filter_map(|e| match e {
                SideEntry::Row(i) => Some(*i),
                _ => None,
            })
            .collect();
        self.fx.retain_rows(|i| visible_rows.contains(&i));
        // 退避済みの行の絵は、可視範囲に入ったときだけ取り直す（perf#10）。
        // 未取得の行は backend 側で無視される（裏の巡回が拾う）。
        for &i in &visible_rows {
            let path = &self.m.recording(i).path;
            self.ctl.request_row_thumb(path);
        }

        let mut rows: Vec<AnyElement> = Vec::new();
        if before > 0.0 {
            rows.push(div().h(px(before)).flex_shrink_0().into_any_element());
        }
        for entry in visible {
            rows.push(match entry {
                SideEntry::TodoHead => self
                    .group_label(format!("これから・{}", todo.len()))
                    .into_any_element(),
                SideEntry::SavedHead => self
                    .group_label(format!("保存済み・{}", saved.len()))
                    .into_any_element(),
                SideEntry::Row(i) => self.rec_row(i, cx),
            });
        }
        if after > 0.0 {
            rows.push(div().h(px(after)).flex_shrink_0().into_any_element());
        }
        let frac = if total == 0 {
            0.0
        } else {
            done as f32 / total as f32
        };
        // 「D:\obs」を押すとフォルダーを選び直す（ui-spec v4 §13.1-2）。
        let k = self.fx.k("dir-pick");
        let dir_button = h_flex()
            .min_w_0()
            .text_size(theme::T12)
            .text_color(p.label_3)
            .whitespace_nowrap()
            .child(
                div()
                    .id("dir-pick")
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .px(px(4.))
                    .rounded(theme::R4)
                    .bg(theme::mix(theme::alpha(p.fill_2, 0.0), p.fill_2, k))
                    .text_color(theme::mix(p.label_3, p.label, k))
                    .cursor_pointer()
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.fx.set("dir-pick", *h);
                        cx.notify();
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
                    .child(self.m.dir_label.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .child(format!("・{done} / {total} 本済み")),
            )
            .into_any_element();
        side.child(head(title, Some(dir_button)))
            .child(
                div()
                    .mx(px(16.))
                    .mb(px(8.))
                    .h(px(4.))
                    .rounded(theme::R2)
                    .bg(p.fill_2)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(frac))
                            .rounded(theme::R2)
                            .bg(p.label),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("list")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.side_scroll)
                            .px(px(8.))
                            .pb(px(8.))
                            .children(rows),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(48.))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(theme::alpha(p.glass, 0.0), 0.),
                                linear_color_stop(p.glass, 1.),
                            )),
                    ),
            )
            .child(self.render_output_row(cx))
            .child(
                v_flex()
                    .p(px(16.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(p.separator)
                    .child(div().font_weight(theme::W500).child("元の録画を片付ける"))
                    .child(
                        div()
                            .text_size(theme::T12)
                            .line_height(px(16.))
                            .text_color(p.label_2)
                            .child(format!(
                                "保存を確かめた {verified} 本を削除すると {} 空きます",
                                fmt_bytes(freed)
                            ))
                            .child(div().text_color(p.label_3).child(
                                match self.m.verification_failed_count() {
                                    0 => String::new(),
                                    1 => "照合できなかった録画が 1 本あります".to_string(),
                                    n => format!("照合できなかった録画が {n} 本あります"),
                                },
                            )),
                    )
                    .child(
                        self.button(
                            "tidy-open",
                            Btn::Normal,
                            BtnSize::Md,
                            "片付ける…",
                            None,
                            verified > 0,
                            cx,
                            |this, _, cx| {
                                this.m.enter_tidy();
                                this.after(cx);
                            },
                        )
                        .w_full(),
                    ),
            )
    }
}
