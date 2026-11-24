//! 片付け（元の録画の削除）。強検証が済み、枠の外の盛り上がりを確かめたものだけ消せる。

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::paint;
use super::{AppView, Btn, BtnSize};
use crate::model::{fmt_bytes, fmt_time};
use crate::theme;

const LOOK_IDS: [&str; 16] = [
    "look-0", "look-1", "look-2", "look-3", "look-4", "look-5", "look-6", "look-7", "look-8",
    "look-9", "look-10", "look-11", "look-12", "look-13", "look-14", "look-15",
];
const OK_IDS: [&str; 16] = [
    "ok-0", "ok-1", "ok-2", "ok-3", "ok-4", "ok-5", "ok-6", "ok-7", "ok-8", "ok-9", "ok-10",
    "ok-11", "ok-12", "ok-13", "ok-14", "ok-15",
];

impl AppView {
    fn tidy_row(&mut self, n: usize, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let r = self.m.recs[i].clone();
        let detail = if r.verified {
            format!(
                "残す {}{}・{} 空く",
                fmt_time(r.keep_len(), false),
                if r.is_multi() {
                    format!("（{} か所）", r.ranges.len())
                } else {
                    String::new()
                },
                fmt_bytes(r.freed_bytes())
            )
        } else {
            "確認中…".to_string()
        };
        // ミニタイムライン（5 枚の絵 + 範囲の外の暗転 + 黄色の枠）
        let thumbs: Vec<_> = match self.ctl.assets.thumbs.get(&r.path) {
            Some(list) if !list.is_empty() => (0..5)
                .filter_map(|k| {
                    let at = r.dur * (k as f64 + 0.5) / 5.0;
                    let t = list.iter().min_by(|a, b| {
                        (a.at.seconds() - at)
                            .abs()
                            .total_cmp(&(b.at.seconds() - at).abs())
                    })?;
                    self.images.get(&t.image)
                })
                .collect(),
            _ => self
                .ctl
                .assets
                .row_thumbs
                .get(&r.path)
                .and_then(|t| self.images.get(t))
                .map(|img| vec![img; 5])
                .unwrap_or_default(),
        };
        let dur = r.dur.max(0.001);
        let mut ranges = r.ranges.clone();
        ranges.sort_by(|a, b| a.s.total_cmp(&b.s));
        let under = theme::over(p.window, p.fill);
        let mini = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let w = f32::from(b.size.width);
                let o = b.origin;
                window.paint_quad(fill(b, p.video_bg));
                let tw = w / 5.0;
                for (k, img) in thumbs.iter().enumerate() {
                    let bb = Bounds::new(
                        point(o.x + px(k as f32 * tw), o.y),
                        size(px(tw), b.size.height),
                    );
                    paint::paint_image(window, bb, 0.0, img);
                }
                let x_of = |t: f64| (t / dur) as f32 * w;
                let mut cx0 = 0.0f32;
                for x in &ranges {
                    if x_of(x.s) > cx0 {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(o.x + px(cx0), o.y),
                                size(px(x_of(x.s) - cx0), b.size.height),
                            ),
                            p.dim,
                        ));
                    }
                    cx0 = cx0.max(x_of(x.e));
                }
                if cx0 < w {
                    window.paint_quad(fill(
                        Bounds::new(point(o.x + px(cx0), o.y), size(px(w - cx0), b.size.height)),
                        p.dim,
                    ));
                }
                paint::paint_corner_masks(window, b, 4.0, under);
                for x in &ranges {
                    window.paint_quad(quad(
                        Bounds::new(
                            point(o.x + px(x_of(x.s)), o.y),
                            size(px((x_of(x.e) - x_of(x.s)).max(4.0)), b.size.height),
                        ),
                        theme::R4,
                        theme::alpha(p.trim, 0.0),
                        px(2.),
                        p.trim,
                        BorderStyle::Solid,
                    ));
                }
            },
        )
        .w(px(200.))
        .h(px(24.));

        let miss: AnyElement = match r.blocking_attention() {
            Some(_) => {
                let look = LOOK_IDS.get(n).copied().unwrap_or("look-x");
                let ok = OK_IDS.get(n).copied().unwrap_or("ok-x");
                h_flex()
                    .gap(px(8.))
                    .justify_end()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .whitespace_nowrap()
                    .child("枠の外に盛り上がり 1 か所")
                    .child(self.button(
                        look,
                        Btn::Plain,
                        BtnSize::Sm,
                        "見る",
                        None,
                        true,
                        cx,
                        move |this, _, cx| {
                            this.m.tidy_look(i);
                            this.after(cx);
                        },
                    ))
                    .child(self.button(
                        ok,
                        Btn::Normal,
                        BtnSize::Sm,
                        "不要",
                        None,
                        true,
                        cx,
                        move |this, _, cx| {
                            this.m.tidy_dismiss(i);
                            this.after(cx);
                        },
                    ))
                    .into_any_element()
            }
            None => h_flex()
                .justify_end()
                .text_size(theme::T12)
                .text_color(p.label_3)
                .child("問題なし")
                .into_any_element(),
        };
        h_flex()
            .gap(px(16.))
            .px(px(16.))
            .py(px(12.))
            .rounded(theme::R12)
            .bg(p.fill)
            .border_1()
            .border_color(p.separator)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(theme::W500).child(r.short_name()))
                    .child(
                        div()
                            .text_size(theme::T12)
                            .line_height(px(16.))
                            .text_color(p.label_3)
                            .child(detail),
                    ),
            )
            .child(mini)
            .child(div().w(px(280.)).flex_shrink_0().child(miss))
            .into_any_element()
    }

    pub(crate) fn render_tidy(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let rows_idx = self.m.tidy_rows();
        let ready = self.m.tidy_ready();
        let blocked = self.m.tidy_blocked();
        let freed: f64 = ready.iter().map(|&i| self.m.recs[i].freed_bytes()).sum();
        let rows: Vec<AnyElement> = rows_idx
            .iter()
            .enumerate()
            .map(|(n, &i)| self.tidy_row(n, i, cx))
            .collect();
        let can = self.m.can_delete();
        let foot_text = if blocked > 0 {
            "盛り上がりを確かめると削除できます".to_string()
        } else {
            format!("{} 本・{} 空きます", ready.len(), fmt_bytes(freed))
        };
        div()
            .id("tidy")
            .size_full()
            .overflow_y_scroll()
            .p(px(32.))
            .child(
                div()
                    .font_family(theme::FONT_DISPLAY)
                    .text_size(theme::T20)
                    .line_height(px(28.))
                    .font_weight(theme::W500)
                    .child("元の録画を片付ける"),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_color(p.label_2)
                    .child("保存したクリップが元の録画と一致することを確かめました。黄色の枠の外は元に戻せません"),
            )
            .child(v_flex().mt(px(24.)).gap(px(8.)).children(rows).when(rows_idx.is_empty(), |d| {
                d.child(
                    div()
                        .text_color(p.label_3)
                        .child("片付ける録画はありません"),
                )
            }))
            .child(
                h_flex()
                    .mt(px(24.))
                    .pt(px(16.))
                    .border_t_1()
                    .border_color(p.separator)
                    .justify_between()
                    .items_center()
                    .child(div().text_color(p.label_2).child(foot_text))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.button(
                                "tidy-back",
                                Btn::Plain,
                                BtnSize::Md,
                                "あとで",
                                None,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.m.leave_tidy();
                                    this.after(cx);
                                },
                            ))
                            .child(self.button(
                                "tidy-delete",
                                Btn::Danger,
                                BtnSize::Lg,
                                format!("{} 本を削除", ready.len()),
                                None,
                                can,
                                cx,
                                |this, _, cx| {
                                    this.m.tidy_delete();
                                    this.after(cx);
                                },
                            )),
                    ),
            )
    }
}
