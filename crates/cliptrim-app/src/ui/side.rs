//! サイドバー（リプレイの受信箱）: これから / 保存済み・進み具合・片付けへの入口。

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::paint;
use super::{AppView, Btn, BtnSize, SIDEBAR_W};
use crate::model::{RecStatus, Screen, fmt_bytes, fmt_time};
use crate::theme;

/// 行の id（ホバーの記録に &'static str が要るので、行数ぶん用意しておく）。
const ROW_IDS: [&str; 64] = [
    "rec-0", "rec-1", "rec-2", "rec-3", "rec-4", "rec-5", "rec-6", "rec-7", "rec-8", "rec-9",
    "rec-10", "rec-11", "rec-12", "rec-13", "rec-14", "rec-15", "rec-16", "rec-17", "rec-18",
    "rec-19", "rec-20", "rec-21", "rec-22", "rec-23", "rec-24", "rec-25", "rec-26", "rec-27",
    "rec-28", "rec-29", "rec-30", "rec-31", "rec-32", "rec-33", "rec-34", "rec-35", "rec-36",
    "rec-37", "rec-38", "rec-39", "rec-40", "rec-41", "rec-42", "rec-43", "rec-44", "rec-45",
    "rec-46", "rec-47", "rec-48", "rec-49", "rec-50", "rec-51", "rec-52", "rec-53", "rec-54",
    "rec-55", "rec-56", "rec-57", "rec-58", "rec-59", "rec-60", "rec-61", "rec-62", "rec-63",
];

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
        let r = &self.m.recs[i];
        let id = ROW_IDS.get(i).copied().unwrap_or("rec-x");
        let cur = self.m.cur == Some(i) && self.m.screen != Screen::Tidy;
        let k = self.fx.k(id);
        let bg = if cur {
            p.fill_2
        } else {
            theme::mix(theme::alpha(p.fill, 0.0), p.fill, k)
        };
        let done = r.status.is_saved();
        let thumb = self
            .ctl
            .assets
            .row_thumbs
            .get(&r.path)
            .and_then(|t| self.images.get(t));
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
            RecStatus::Exporting => div().child("保存中").into_any_element(),
            RecStatus::Live => div().text_color(p.red).child("録画中").into_any_element(),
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
            .rounded(theme::R8)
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
                        window.paint_quad(fill(b, video_bg).corner_radii(theme::R4));
                        if let Some(img) = &thumb {
                            paint::paint_image(window, b, 4.0, img);
                            if done {
                                // `.rec.done canvas { opacity: .55 }`（黒の上）
                                window.paint_quad(
                                    fill(b, theme::alpha(video_bg, 0.45)).corner_radii(theme::R4),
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
                        paint::paint_corner_masks(window, b, 4.0, under);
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

    pub(crate) fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let head = |t: Div, s: Option<String>| {
            h_flex()
                .px(px(16.))
                .pt(px(16.))
                .pb(px(12.))
                .items_baseline()
                .justify_between()
                .child(t)
                .when_some(s, |d, s| {
                    d.child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_3)
                            .whitespace_nowrap()
                            .child(s),
                    )
                })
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
            .bg(p.sidebar)
            .border_r_1()
            .border_color(p.separator);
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
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            self.group_label(format!("これから・{}", todo.len()))
                .into_any_element(),
        );
        for i in todo {
            rows.push(self.rec_row(i, cx));
        }
        rows.push(
            self.group_label(format!("保存済み・{}", saved.len()))
                .into_any_element(),
        );
        for i in saved {
            rows.push(self.rec_row(i, cx));
        }
        let frac = if total == 0 {
            0.0
        } else {
            done as f32 / total as f32
        };
        side.child(head(
            title,
            Some(format!("{}・{done} / {total} 本済み", self.m.dir_label)),
        ))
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
                .id("list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(8.))
                .pb(px(8.))
                .children(rows),
        )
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
