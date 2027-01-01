//! 片付け（元の録画の削除）。強検証が済み、枠の外の盛り上がりを確かめたものだけ消せる。

use crate::frame::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::paint;
use super::{AppView, Btn, BtnSize};
use crate::model::{fmt_bytes, fmt_time};
use crate::theme;

pub(crate) const LOOK_IDS: [&str; 16] = [
    "look-0", "look-1", "look-2", "look-3", "look-4", "look-5", "look-6", "look-7", "look-8",
    "look-9", "look-10", "look-11", "look-12", "look-13", "look-14", "look-15",
];
pub(crate) const OK_IDS: [&str; 16] = [
    "ok-0", "ok-1", "ok-2", "ok-3", "ok-4", "ok-5", "ok-6", "ok-7", "ok-8", "ok-9", "ok-10",
    "ok-11", "ok-12", "ok-13", "ok-14", "ok-15",
];

/// 片付けの行の高さ。仮想化の位置計算がずれないよう固定にする（perf#8）。
const TIDY_ROW_H: f32 = 64.0;
/// 行と行の間の隙間を含めた 1 行分の歩幅。
const TIDY_SLOT: f32 = 72.0;
/// 可視の前後に多めに組み立てる幅（見出しの高さの読み誤差を吸収する）。
const TIDY_OVERDRAW: f32 = 240.0;

impl AppView {
    fn tidy_row(&mut self, n: usize, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let r = self.m.recording(i).clone();
        let detail = if let Some(err) = &r.delete_error {
            // まとめて削除の失敗は行に理由を残す（監査 ux#11）。
            format!("削除できませんでした・{err}")
        } else if r.verification_failed {
            "照合できません・元の録画は残ります".to_string()
        } else if r.verified {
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
        let thumbs: Vec<_> = match self.ctl.strip(&r.path) {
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
                .row_image(&r.path)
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

        let attention = r.verified.then(|| r.blocking_attention()).flatten();
        let miss: AnyElement = match attention {
            Some(att) => {
                let look = LOOK_IDS.get(n).copied().unwrap_or("look-x");
                let ok = OK_IDS.get(n).copied().unwrap_or("ok-x");
                // 現在の候補の時刻と未確認の件数を示す（監査 ux#9）。
                // 「不要」は先頭の 1 件だけ進むので、押すたびに時刻と件数が変わる。
                let left = r.attention.iter().filter(|a| !a.dismissed).count();
                let caption = format!("枠の外 {}・残り {} 件", fmt_time(att.at, false), left);
                h_flex()
                    .gap(px(8.))
                    .justify_end()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .whitespace_nowrap()
                    .child(caption)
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
            None if r.verified => h_flex()
                .justify_end()
                .text_size(theme::T12)
                .text_color(p.label_3)
                .child("問題なし")
                .into_any_element(),
            // 確認中・照合失敗では「問題なし」と言わない（照合の状態は左の行に出る）。
            None => h_flex().justify_end().into_any_element(),
        };
        let card = h_flex()
            .gap(px(16.))
            .h(px(TIDY_ROW_H))
            .items_center()
            .px(px(16.))
            .rounded(theme::R12)
            .bg(p.fill)
            .border_1()
            .border_color(p.separator)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(theme::W500)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(r.short_name()),
                    )
                    .child(
                        div()
                            .text_size(theme::T12)
                            .line_height(px(16.))
                            .text_color(p.label_3)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(detail),
                    ),
            )
            .child(mini)
            .child(div().w(px(280.)).flex_shrink_0().child(miss));
        // 歩幅を正確にするため、隙間も込みの固定高の枠に入れる。
        div()
            .h(px(TIDY_SLOT))
            .flex_shrink_0()
            .child(card)
            .into_any_element()
    }

    pub(crate) fn render_tidy(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = self.pal;
        let rows_idx = self.m.tidy_rows();
        let ready = self.m.tidy_ready();
        let blocked = self.m.tidy_blocked();
        let freed: f64 = ready
            .iter()
            .map(|&i| self.m.recording(i).freed_bytes())
            .sum();
        // 可視行と前後だけ組み立てる（perf#8）。全行を組み立てると、
        // 各行 5 枚の画像変換がキャッシュをあふれさせて描画ごとに全件コピーが走る。
        let scroll_y = (-f32::from(self.tidy_scroll.offset().y)).max(0.0);
        let measured = f32::from(self.tidy_scroll.bounds().size.height);
        let viewport_h = if measured > 1.0 { measured } else { 800.0 };
        // 見出し（題・説明・余白）の分だけ行の並びは下に始まる。読み誤差は
        // オーバードローで吸収する（ずれても多めに組み立てるだけ）。
        let list_top = 110.0f32;
        let total = rows_idx.len();
        let first = ((scroll_y - TIDY_OVERDRAW - list_top) / TIDY_SLOT)
            .floor()
            .max(0.0) as usize;
        let last = (((scroll_y + viewport_h + TIDY_OVERDRAW - list_top) / TIDY_SLOT).ceil()
            as usize)
            .min(total);
        let first = first.min(last);
        // 可視行の帯を先回りする（作成済み・作成中・失敗では backend が無視する）。
        for &i in rows_idx.iter().skip(first).take(last - first) {
            let path = self.m.recording(i).path.clone();
            self.ctl.ensure_tidy_strip(&path);
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        if first > 0 {
            rows.push(
                div()
                    .h(px(first as f32 * TIDY_SLOT))
                    .flex_shrink_0()
                    .into_any_element(),
            );
        }
        for (n, &i) in rows_idx.iter().enumerate().skip(first).take(last - first) {
            rows.push(self.tidy_row(n, i, cx));
        }
        if last < total {
            rows.push(
                div()
                    .h(px((total - last) as f32 * TIDY_SLOT))
                    .flex_shrink_0()
                    .into_any_element(),
            );
        }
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
            .track_scroll(&self.tidy_scroll)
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
            .child(v_flex().mt(px(24.)).children(rows).when(rows_idx.is_empty(), |d| {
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
                                if self.m.is_deleting() {
                                    "削除中…".to_string()
                                } else {
                                    format!("{} 本を削除", ready.len())
                                },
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
