//! ガラスの画面で録画を見ていないとき: 最初の画面・終わりの画面と、上に出る通知。

use std::path::PathBuf;
use std::sync::Arc;

use crate::frame::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::sheets::Tone;
use super::{AppView, TOOLBAR_H, glass, paint};
use crate::model::{Key, Pop, RecStatus, Toast, fmt_bytes};
use crate::theme;

/// 録画を切り替えたときに溶けるように入れ替わる時間と、次の映像を待つ上限（ms）。
const FADE_MS: f64 = 200.0;
const FADE_WAIT_MS: f64 = 1200.0;

/// 切り替える前の映像。
struct Fade {
    img: Arc<RenderImage>,
    from: f64,
    since: Option<f64>,
}

/// 起動してから確かめた録画と、切り替えの途中の映像。
#[derive(Default)]
pub(super) struct Session {
    seen: Vec<(PathBuf, String)>,
    fade: Option<Fade>,
}

impl AppView {
    /// 開いた録画を、終わりの画面に並べるために控える。
    pub(super) fn note_seen(&mut self) {
        let Some(r) = self.m.rec().filter(|r| r.status.is_todo()) else {
            return;
        };
        let item = (r.path.clone(), r.when());
        if !self.session.seen.contains(&item) {
            self.session.seen.push(item);
        }
    }

    /// いまの映像を残して、次の映像が出たら溶けるように消す。
    /// 残せない（従来の画面）なら、GPU から外す側へ渡す。
    pub(super) fn keep_last_frame(&mut self) {
        let Some(img) = self.video_img.take() else {
            return;
        };
        self.video_img_pts = None;
        let fade = Fade {
            img,
            from: self.now(),
            since: None,
        };
        let old = if self.look.is_some() {
            self.session.fade.replace(fade)
        } else {
            Some(fade)
        };
        self.retired_video_imgs.extend(old.map(|f| f.img));
    }

    /// 消えていく前の映像。`show` が偽なら片付けるだけ。
    pub(super) fn fading_frame(
        &mut self,
        now: f64,
        radius: f32,
        show: bool,
        window: &mut Window,
    ) -> Option<impl IntoElement + use<>> {
        let arrived = self.video_img_pts.is_some() || self.m.is_open_failed();
        let f = self.session.fade.as_mut()?;
        if f.since.is_none() && (arrived || now - f.from > FADE_WAIT_MS) {
            f.since = Some(now);
        }
        let k = f.since.map_or(0.0, |s| (now - s) / FADE_MS);
        if !show || k >= 1.0 {
            self.retired_video_imgs
                .extend(self.session.fade.take().map(|f| f.img));
            return None;
        }
        window.request_animation_frame();
        let img = f.img.clone();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(1.0 - theme::ease(k) as f32)
                .child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| paint::paint_image(window, b, radius, &img),
                    )
                    .size_full(),
                ),
        )
    }

    fn centered(children: impl IntoElement) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .pb(px(48.))
            .text_size(theme::T14)
            .child(children)
            .into_any_element()
    }

    fn large_title(text: impl Into<SharedString>) -> Div {
        Self::heading(text)
            .text_size(px(24.))
            .line_height(px(32.))
            .text_center()
    }

    /// 最初の画面。
    pub(super) fn look_first(&mut self, cx: &mut Context<Self>) -> AnyElement {
        Self::centered(
            v_flex()
                .items_center()
                .gap(px(24.))
                .child(Self::large_title("OBSの録画フォルダを選んでください"))
                .child(self.capsule(
                    "empty-pick",
                    "フォルダを選択",
                    Tone::Black,
                    40.0,
                    true,
                    cx,
                    |this, cx| this.pick_folder(cx),
                )),
        )
    }

    /// 録画を開いていない理由だけを出す。
    pub(super) fn look_notice(&self) -> AnyElement {
        Self::centered(Self::large_title(self.m.empty_message().unwrap_or("")))
    }

    /// 終わりの画面で押せるもの（Tab の順）。
    pub(super) fn ending_focus(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.m.waiting() > 0 {
            v.push("end-next");
        }
        if self.m.count_of(RecStatus::Skipped) > 0 {
            v.push("end-held");
        }
        if self.m.count_of(RecStatus::Saved) > 0 {
            v.push("end-free");
        }
        v
    }

    pub(super) fn activate_ending(&mut self, id: &str) -> bool {
        match id {
            "end-next" => self.m.start(),
            "end-held" => self.m.review_held(),
            "end-free" => self.open_sheet(Pop::Tidy),
            _ => return false,
        }
        true
    }

    /// 終わりの画面: 今回の結果と、次にできること。
    pub(super) fn look_ending(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let seen = self.session.seen.clone();
        let rows: Vec<(String, Option<usize>, String)> = seen
            .into_iter()
            .map(|(path, name)| {
                let i = self.m.index_of(&path);
                let i = i.filter(|&i| self.m.recording(i).status != RecStatus::Deleted);
                let what = match i.map(|i| self.m.recording(i)) {
                    Some(r) => r.outcome(),
                    None if self.m.is_put_aside(&path) => "ごみ箱".to_string(),
                    None => "元の録画を削除済み".to_string(),
                };
                (name, i, what)
            })
            .collect();
        let of = |s: &[RecStatus]| {
            rows.iter()
                .filter(|(_, i, _)| i.is_some_and(|i| s.contains(&self.m.recording(i).status)))
                .count()
        };
        let counts = [
            ("保存", of(&[RecStatus::Saved, RecStatus::Exporting])),
            ("保留", of(&[RecStatus::Skipped])),
            (
                "ごみ箱",
                rows.iter().filter(|(_, _, w)| w == "ごみ箱").count(),
            ),
        ];
        let sum = counts
            .iter()
            .filter(|(_, n)| *n > 0)
            .map(|(name, n)| format!("{name} {n}本"))
            .collect::<Vec<_>>()
            .join("　");
        let focus = self.ending_focus();
        let next = focus.contains(&"end-next");
        let failed = self.m.count_of(RecStatus::Failed) > 0;
        let title = match (next, failed) {
            (false, _) => "すべて確認しました",
            (true, true) => "保存できなかった録画があります",
            (true, false) => "新しい録画があります",
        };
        let size = fmt_bytes(self.m.clear_bytes() as f64);
        let list: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(n, (name, i, what))| {
                let thumb = match i {
                    Some(i) => self.thumb(i).into_any_element(),
                    None => div()
                        .w(px(72.))
                        .h(px(41.))
                        .rounded(px(8.))
                        .bg(p.fill)
                        .into_any_element(),
                };
                h_flex()
                    .h(px(57.))
                    .flex_shrink_0()
                    .gap(px(12.))
                    .items_center()
                    .when(n > 0, |d| {
                        d.border_t_1().border_color(theme::rgba(0, 0, 0, 0.1))
                    })
                    .child(thumb)
                    .child(div().flex_1().child(name))
                    .child(div().text_color(p.label_2).child(what))
                    .into_any_element()
            })
            .collect();
        let buttons: Vec<AnyElement> = focus
            .iter()
            .enumerate()
            .map(|(n, &id)| {
                let label = match id {
                    "end-next" => "続ける".to_string(),
                    "end-held" => "保留中の録画を見る".to_string(),
                    _ if self.m.clear_bytes() > 0 => format!("容量を空ける（{size}）"),
                    _ => "容量を空ける".to_string(),
                };
                let tone = if n == 0 { Tone::Black } else { Tone::Soft };
                self.capsule(id, label, tone, 40.0, true, cx, move |this, _| {
                    this.activate_ending(id);
                })
                .into_any_element()
            })
            .collect();
        Self::centered(
            v_flex()
                .items_center()
                .max_h_full()
                .child(Self::large_title(title))
                .when(!sum.is_empty(), |d| {
                    d.child(div().mt(px(4.)).text_color(p.label_2).child(sum))
                })
                .when(!list.is_empty(), |d| {
                    d.child(
                        v_flex()
                            .id("end-log")
                            .mt(px(24.))
                            .w(px(480.))
                            .min_h_0()
                            .max_h(px(420.))
                            .overflow_y_scroll()
                            .px(px(16.))
                            .py(px(4.))
                            .rounded(px(18.))
                            .bg(theme::rgba(255, 255, 255, 0.5))
                            .children(list),
                    )
                })
                .child(h_flex().mt(px(24.)).gap(px(10.)).children(buttons)),
        )
    }

    /// 上の中央に出る通知。`e` は出入りの進み。
    pub(super) fn look_toast(&self, toast: &Toast, e: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        h_flex()
            .absolute()
            .left_0()
            .right_0()
            .top(px(TOOLBAR_H + 16.0 - 8.0 * (1.0 - e)))
            .justify_center()
            .child(
                h_flex()
                    .id("look-toast")
                    .role(Role::Status)
                    .aria_label(toast.text.clone())
                    .relative()
                    .h(px(48.))
                    .pl(px(if toast.done { 14. } else { 20. }))
                    .pr(px(if toast.undo { 10. } else { 20. }))
                    .gap(px(10.))
                    .items_center()
                    .rounded(px(24.))
                    .occlude()
                    .opacity(e)
                    .shadow(glass::float_shadows(&p))
                    .text_size(theme::T14)
                    .on_hover(cx.listener(|this, over: &bool, _, cx| {
                        this.m.hold_toast(*over);
                        this.after(cx);
                    }))
                    .child(glass::sheet(p, px(24.), self.glass))
                    .when(toast.done, |d| {
                        d.child(paint::icon(paint::Icon::Check, 18.0, p.label))
                    })
                    .child(
                        div()
                            .relative()
                            .whitespace_nowrap()
                            .child(toast.text.clone()),
                    )
                    .when(toast.undo && self.m.has_toast(), |d| {
                        d.child(div().relative().ml(px(8.)).child(self.capsule(
                            "undo",
                            "元に戻す",
                            Tone::Soft,
                            32.0,
                            true,
                            cx,
                            |this, _| this.m.key(Key::TakeBack),
                        )))
                    }),
            )
            .into_any_element()
    }
}
