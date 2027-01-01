//! ガラスの画面で上に重なるもの: 録画の一覧・元の録画の削除・設定。
//!
//! 一覧は日時のボタンがその場所から広がる。ほかは中央のシートで、開いている間は後ろを操作できない。

use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::frame::{h_flex, v_flex};
use gpui_kit::base::motion::spring;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::fx::id_at;
use super::glass::{self, GLIDE, MORPH, lerp};
use super::{AppView, TOOLBAR_H, paint};
use crate::model::{Key, Pop, RecStatus, Screen, fmt_bytes, fmt_time};
use crate::theme;

/// 一覧の幅と、日時のボタン（＝一覧の見出し）の高さ。
const LIST_W: f32 = 324.0;
const PICK_H: f32 = 36.0;
const LIST_TOP: f32 = 6.0;
const HEAD_H: f32 = 32.0;
const ITEM_H: f32 = 53.0;
/// 削除の一覧の行（音の確認が付くと高くなる）。
const FREE_H: f32 = 61.0;
const FREE_LOUD_H: f32 = 99.0;
/// 画面の外側まで組み立てる幅。
const OVERDRAW: f32 = 120.0;

/// シートの表示の状態。
#[derive(Default)]
pub(super) struct Sheets {
    /// 閉じる動きの間も描くために、最後に開いたものを覚えておく。
    shown: Option<Pop>,
    /// 日時のボタンの位置。
    pick: Rc<Cell<Bounds<Pixels>>>,
    /// 一覧でキーボードが選んでいる録画。
    cursor: Option<PathBuf>,
    /// 開いた時点の削除の対象。開いている間に勝手に増やさない。
    rows: Vec<PathBuf>,
    /// 削除の対象から外してある録画。
    held: HashSet<PathBuf>,
    /// 完全に削除してよいかを聞いている。
    asking: bool,
    /// 聞いた時点の対象。
    asked: Vec<(PathBuf, u64)>,
    back_focus: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Soft,
    Black,
    Red,
}

#[derive(Clone, Copy)]
enum Entry {
    Head(&'static str),
    Row(usize),
}

impl Entry {
    fn height(&self) -> f32 {
        match self {
            Entry::Head(_) => HEAD_H,
            Entry::Row(_) => ITEM_H,
        }
    }
}

/// スクロールで見えている行（前後の余分を含む）と、その上下に残す高さ。
fn visible(heights: &[f32], scroll: f32, view: f32) -> (std::ops::Range<usize>, f32, f32) {
    let (from, to) = (scroll - OVERDRAW, scroll + view + OVERDRAW);
    let (mut y, mut before, mut after) = (0.0, 0.0, 0.0);
    let mut range: Option<std::ops::Range<usize>> = None;
    for (i, h) in heights.iter().enumerate() {
        let end = y + h;
        if end > from && y < to {
            range = Some(range.map_or(i, |r| r.start)..i + 1);
        } else if range.is_some() {
            after += h;
        } else {
            before += h;
        }
        y = end;
    }
    (range.unwrap_or(0..0), before, after)
}

fn spacer(h: f32) -> Div {
    div().h(px(h)).flex_shrink_0()
}

impl AppView {
    /// 後ろを操作できないシートが開いている（一覧は含まない）。
    pub(super) fn sheet_is_modal(&self) -> bool {
        self.look.is_some() && self.m.has_popup() && self.m.pop != Some(Pop::List)
    }

    pub(super) fn open_sheet(&mut self, pop: Pop) {
        if self.m.has_popup() {
            return;
        }
        let rows: Vec<PathBuf> = self
            .m
            .tidy_rows()
            .iter()
            .map(|&i| self.m.recording(i).path.clone())
            .collect();
        let held = rows
            .iter()
            .filter(|p| !self.m.find_recording(p).is_some_and(|r| r.is_clear()))
            .cloned()
            .collect();
        let cursor = self.m.rec().map(|r| r.path.clone());
        let focus = self.kbd_focus.take();
        let s = &mut self.sheets;
        s.shown = Some(pop);
        s.asking = false;
        s.back_focus = focus;
        s.cursor = cursor;
        (s.rows, s.held) = (rows, held);
        match pop {
            Pop::List => self.reveal_cursor(true),
            Pop::Tidy => self.tidy_scroll.set_offset(point(px(0.), px(0.))),
            _ => {}
        }
        // 重なって読めなくなるので下げる。取り消しは Ctrl+Z でもできる。
        self.m.clear_toast();
        self.m.toggle_pop(pop);
    }

    /// 最前面のものを 1 つ閉じて、開く前の場所へフォーカスを戻す。
    pub(super) fn close_sheet(&mut self) {
        if std::mem::take(&mut self.sheets.asking) {
            self.kbd_focus = self.kbd_focus.map(|_| "wipe");
        } else {
            self.kbd_focus = self.sheets.back_focus;
            self.m.key(Key::Escape);
        }
    }

    /// シートが開いている間のキー。扱ったら true（後ろの画面へは渡さない）。
    pub(super) fn sheet_key(&mut self, key: &str, held: bool, cx: &mut Context<Self>) -> bool {
        if self.look.is_none() || !self.m.has_popup() {
            return false;
        }
        let list = self.m.pop == Some(Pop::List);
        match key {
            "escape" => self.close_sheet(),
            "up" | "down" if list => self.move_cursor(key == "up"),
            "tab" if !list => return false,
            "enter" | "space" if !held => {
                if list {
                    self.open_cursor();
                } else {
                    self.activate_focus(cx);
                }
            }
            _ => {}
        }
        true
    }

    /// シートの中を Tab で回る順。
    pub(super) fn sheet_focus(&self) -> Vec<&'static str> {
        let s = &self.sheets;
        match self.m.pop {
            Some(Pop::Tidy) if s.asking => vec!["no", "yes"],
            Some(Pop::Tidy) => {
                let mut v = Vec::new();
                for (n, path) in s.rows.iter().enumerate() {
                    let Some(r) = self.m.find_recording(path) else {
                        continue;
                    };
                    if r.is_clear() {
                        v.push(id_at("free", n));
                    } else if r.verified && r.blocking_attention().is_some() {
                        v.extend([id_at("loud-play", n), id_at("loud-ok", n)]);
                    }
                }
                v.push("sheet-x");
                if !self.picked().is_empty() {
                    v.push("wipe");
                }
                v
            }
            Some(Pop::Keys) => vec!["set-dir", "set-out", "sheet-x"],
            _ => Vec::new(),
        }
    }

    /// フォーカスの載ったシートの部品を動かす。
    pub(super) fn activate_sheet(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "no" | "sheet-x" => self.close_sheet(),
            "yes" => self.wipe(),
            "wipe" => self.ask_wipe(),
            "set-dir" => self.change_folder(cx),
            "set-out" => self.pick_output_dir(cx),
            _ => {
                let Some((kind, n)) = id.rsplit_once('-') else {
                    return false;
                };
                let n = n.parse().unwrap_or(usize::MAX);
                let Some(path) = self.sheets.rows.get(n).cloned() else {
                    return false;
                };
                match kind {
                    "free" => self.toggle_held(&path),
                    "loud-play" => self.play_loud(&path),
                    "loud-ok" => self.dismiss_loud(&path),
                    _ => return false,
                }
            }
        }
        true
    }

    // ───────────────────────── 録画の一覧 ─────────────────────────

    fn entries(&self) -> Vec<Entry> {
        let todo = self.m.todo_indices();
        let held = |i: &usize| self.m.recording(*i).status == RecStatus::Skipped;
        let groups = [
            (
                "これから",
                todo.iter().copied().filter(|i| !held(i)).collect(),
            ),
            ("保留中", todo.iter().copied().filter(held).collect()),
            ("保存済み", self.m.saved_indices()),
        ];
        let mut out = Vec::new();
        for (name, rows) in groups {
            let rows: Vec<usize> = rows;
            if !rows.is_empty() {
                out.push(Entry::Head(name));
                out.extend(rows.into_iter().map(Entry::Row));
            }
        }
        out
    }

    fn move_cursor(&mut self, back: bool) {
        let rows: Vec<usize> = self
            .entries()
            .iter()
            .filter_map(|e| match e {
                Entry::Row(i) => Some(*i),
                Entry::Head(_) => None,
            })
            .collect();
        let cursor = self.sheets.cursor.as_ref();
        let at = rows
            .iter()
            .position(|&i| Some(&self.m.recording(i).path) == cursor);
        let next = match at {
            Some(n) if back => n.saturating_sub(1),
            Some(n) => (n + 1).min(rows.len().saturating_sub(1)),
            None => 0,
        };
        self.sheets.cursor = rows.get(next).map(|&i| self.m.recording(i).path.clone());
        self.reveal_cursor(false);
    }

    /// 選んでいる行が見える位置まで動かす。`center` は開いた直後（中ほどに置く）。
    fn reveal_cursor(&mut self, center: bool) {
        let cursor = self.sheets.cursor.clone();
        let mut y = 0.0;
        for e in self.entries() {
            if let Entry::Row(i) = e
                && Some(&self.m.recording(i).path) == cursor.as_ref()
            {
                let view = f32::from(self.side_scroll.bounds().size.height).max(ITEM_H);
                let now = -f32::from(self.side_scroll.offset().y);
                let top = if center {
                    y - (view - ITEM_H) / 2.0
                } else {
                    now.clamp((y + ITEM_H - view).min(y), y)
                };
                self.side_scroll
                    .set_offset(point(px(0.), px(-top.max(0.0))));
                return;
            }
            y += e.height();
        }
        self.side_scroll.set_offset(point(px(0.), px(0.)));
    }

    fn open_cursor(&mut self) {
        let cursor = self.sheets.cursor.clone();
        if let Some(i) = cursor.and_then(|p| self.m.index_of(&p)) {
            self.open_row(i);
        }
    }

    pub(super) fn open_row(&mut self, i: usize) {
        self.close_sheet();
        self.m.open(i);
    }

    /// 一覧の見出し（閉じている間の日時のボタンと同じもの）。
    fn pick_label(&self, k: f32) -> Div {
        let p = self.pal;
        let title = self
            .m
            .rec()
            .filter(|_| self.m.screen == Screen::Review)
            .map_or("録画の一覧".to_string(), |r| r.when());
        let left = self.m.waiting();
        h_flex()
            .h(px(PICK_H))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .text_size(theme::T14)
            .whitespace_nowrap()
            .child(div().font_weight(theme::W600).child(title))
            .when(left > 0, |d| {
                d.child(div().text_color(p.label_2).child(format!("残り{left}本")))
            })
            .child(paint::chevron(k, p.label))
    }

    /// 日時のボタン。押すとその場所から一覧が広がる。
    pub(super) fn look_pick(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let cell = self.sheets.pick.clone();
        let hover = theme::rgba(0, 0, 0, 0.05 * self.fx.k("pick"));
        let el = div()
            .id("pick")
            .role(Role::Button)
            .aria_label("録画の一覧")
            .relative()
            .rounded(px(PICK_H / 2.0))
            .bg(hover)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.pick_label(0.0))
            .child(
                canvas(move |b, _, _| cell.set(b), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        self.pressable(el, "pick", cx, |this| this.open_sheet(Pop::List))
    }

    fn look_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.m.pop == Some(Pop::List);
        let target = if open { 1.0 } else { 0.0 };
        let k = spring("look-list", target, MORPH, window, cx);
        if !open && k <= 0.001 {
            return None;
        }
        let view = window.viewport_size();
        let entries = self.entries();
        let heights: Vec<f32> = entries.iter().map(Entry::height).collect();
        let full = heights.iter().sum::<f32>();
        let list_h = full.min(f32::from(view.height) - 130.0).max(ITEM_H);
        let pick_bounds = self.sheets.pick.get();
        let has_bounds =
            f32::from(pick_bounds.size.width) > 1.0 && f32::from(pick_bounds.size.height) > 1.0;
        let from_w = if has_bounds {
            f32::from(pick_bounds.size.width)
        } else {
            120.0
        };
        let pick_h = if has_bounds {
            f32::from(pick_bounds.size.height)
        } else {
            PICK_H
        };
        let (w, h) = (
            lerp(from_w, LIST_W, k),
            lerp(pick_h, pick_h + list_h + 10.0, k).max(pick_h),
        );
        let radius = lerp(pick_h / 2.0, 26.0, k).clamp(0.0, h / 2.0);
        // 閉じているボタンの実測位置を中心に広げることで、押した瞬間にテキストがずれないようにする。
        let view_w = f32::from(view.width);
        let from_center_x = if has_bounds {
            f32::from(pick_bounds.origin.x) + from_w / 2.0
        } else {
            view_w / 2.0
        };
        let min_center = LIST_W / 2.0 + 8.0;
        let max_center = (view_w - LIST_W / 2.0 - 8.0).max(min_center);
        let center_x = lerp(
            from_center_x,
            from_center_x.clamp(min_center, max_center),
            k,
        );
        let left = center_x - w / 2.0;
        let top = if has_bounds {
            f32::from(pick_bounds.origin.y)
        } else {
            LIST_TOP
        };
        let shade = (k * 4.0).clamp(0.0, 1.0);
        let body = ((k - 0.35) / 0.65).clamp(0.0, 1.0);

        let scroll = -f32::from(self.side_scroll.offset().y);
        let (range, before, after) = visible(&heights, scroll, list_h);
        let shown: Vec<Entry> = entries[range].to_vec();
        let rows: Vec<usize> = shown
            .iter()
            .filter_map(|e| match e {
                Entry::Row(i) => Some(*i),
                Entry::Head(_) => None,
            })
            .collect();
        self.fx.retain_rows(|i| rows.contains(&i));
        for &i in &rows {
            self.ctl.request_row_thumb(&self.m.recording(i).path);
        }
        let items: Vec<AnyElement> = shown
            .into_iter()
            .map(|e| match e {
                Entry::Head(name) => div()
                    .h(px(HEAD_H))
                    .flex_shrink_0()
                    .px(px(10.))
                    .pt(px(12.))
                    .text_size(theme::T12)
                    .line_height(px(16.))
                    .text_color(self.pal.label_2)
                    .child(name)
                    .into_any_element(),
                Entry::Row(i) => self.list_row(i, cx),
            })
            .collect();

        let panel = div()
            .id("list-panel")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(w))
            .h(px(h))
            .rounded(px(radius))
            .occlude()
            .shadow(
                glass::float_shadows(&self.pal)
                    .into_iter()
                    .map(|mut s| {
                        s.color = theme::alpha(s.color, shade);
                        s
                    })
                    .collect::<Vec<_>>(),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .opacity(shade)
                    .child(glass::sheet(self.pal, px(radius), self.glass)),
            )
            .child(
                div()
                    .id("list-head")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(pick_h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(self.pick_label(k.clamp(0.0, 1.0)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_sheet();
                        this.after(cx);
                    })),
            )
            .child(
                div()
                    .absolute()
                    .top(px(pick_h))
                    .left_0()
                    .w_full()
                    .h(px((h - pick_h - 8.0).max(0.0)))
                    .overflow_hidden()
                    .opacity(body)
                    .child(
                        v_flex()
                            .id("look-list")
                            .absolute()
                            .left(px((w - LIST_W) / 2.0 + 8.0))
                            .w(px(LIST_W - 16.0))
                            .h(px(list_h))
                            .overflow_y_scroll()
                            .track_scroll(&self.side_scroll)
                            .child(spacer(before))
                            .children(items)
                            .child(spacer(after)),
                    ),
            );
        // 外を押したら閉じるだけにして、下にあるボタンは押さない。
        let outside = open.then(|| {
            div()
                .id("list-out")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_sheet();
                        this.after(cx);
                    }),
                )
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .children(outside)
                .child(panel)
                .into_any_element(),
        )
    }

    fn list_row(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let id = id_at("rec", i);
        let thumb = self.thumb(i);
        let r = self.m.recording(i);
        let now = self.m.cur == Some(i) && self.m.screen == Screen::Review;
        let picked = self.sheets.cursor.as_ref() == Some(&r.path);
        let note = match r.status {
            RecStatus::Saved => format!("{}秒", r.keep_len().round() as i64),
            RecStatus::Exporting => "保存中".into(),
            RecStatus::Live => "録画中".into(),
            RecStatus::Failed => "保存できませんでした".into(),
            _ => String::new(),
        };
        let shade = if now {
            0.09
        } else {
            0.045 * self.fx.k(id).max(if picked { 1.0 } else { 0.0 })
        };
        let el = h_flex()
            .id(id)
            .role(Role::Button)
            .aria_label(r.when())
            .h(px(ITEM_H))
            .flex_shrink_0()
            .gap(px(12.))
            .pl(px(6.))
            .pr(px(10.))
            .items_center()
            .rounded(px(14.))
            .bg(theme::rgba(0, 0, 0, shade))
            .text_size(theme::T14)
            .child(thumb)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .when(now, |d| d.font_weight(theme::W600))
                    .child(r.when()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(if r.status == RecStatus::Failed {
                        p.danger
                    } else {
                        p.label_2
                    })
                    .child(note),
            );
        self.pressable(el, id, cx, move |this| this.open_row(i))
            .into_any_element()
    }

    /// 一覧の小さな絵（72×41）。
    pub(super) fn thumb(&mut self, i: usize) -> impl IntoElement + use<> {
        let path = &self.m.recording(i).path;
        let img = self.ctl.row_image(path).and_then(|t| self.images.get(t));
        let empty = self.pal.fill_3;
        canvas(
            |_, _, _| {},
            move |b, _, window, _| match &img {
                Some(img) => paint::paint_image(window, b, 8.0, img),
                None => window.paint_quad(fill(b, empty).corner_radii(px(8.))),
            },
        )
        .w(px(72.))
        .h(px(41.))
        .flex_shrink_0()
    }

    // ───────────────────────── シート ─────────────────────────

    /// 開いている（閉じかけの）一覧とシートを、後ろから前の順に。
    pub(super) fn look_sheets(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = self.look_list(window, cx).into_iter().collect();
        let modal = self.sheet_is_modal();
        let asking = modal && self.sheets.asking;
        let goal = |on: bool| if on { 1.0 } else { 0.0 };
        let k: f32 = spring("look-sheet", goal(modal), GLIDE, window, cx);
        let ask: f32 = spring("look-ask", goal(asking), GLIDE, window, cx);
        if modal || k > 0.001 {
            let view = window.viewport_size();
            let body = match self.sheets.shown {
                Some(Pop::Tidy) => Some((660.0, self.free_sheet(f32::from(view.height), cx))),
                Some(Pop::Keys) => Some((420.0, self.settings_sheet(cx))),
                _ => None,
            };
            if let Some((w, body)) = body {
                out.push(self.dim(0.2 * k, modal));
                out.push(self.sheet_frame("sheet", w, k, body));
            }
        }
        if asking || ask > 0.001 {
            let body = self.ask_sheet(cx);
            out.push(self.dim(0.18 * ask, asking));
            out.push(self.sheet_frame("ask", 400.0, ask, body));
        }
        out
    }

    /// 後ろを暗くして、操作を受けなくする。窓を動かす・閉じるボタンの帯は塞がない。
    fn dim(&self, a: f32, block: bool) -> AnyElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        window.paint_quad(fill(b, theme::rgba(0, 0, 0, a.clamp(0.0, 1.0))));
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .when(block, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(TOOLBAR_H))
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .occlude(),
                )
            })
            .into_any_element()
    }

    fn sheet_frame(&self, id: &'static str, w: f32, k: f32, body: AnyElement) -> AnyElement {
        let k = k.clamp(0.0, 1.0);
        h_flex()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id(id)
                    .role(Role::Dialog)
                    .relative()
                    .top(px(10.0 * (1.0 - k)))
                    .w(px(w))
                    .max_w(relative(0.96))
                    .p(px(28.))
                    .rounded(px(28.))
                    .occlude()
                    .opacity(k)
                    .shadow(glass::float_shadows(&self.pal))
                    .text_size(theme::T14)
                    .child(glass::sheet(self.pal, px(28.), self.glass))
                    .child(div().relative().child(body)),
            )
            .into_any_element()
    }

    pub(super) fn heading(text: impl Into<SharedString>) -> Div {
        div()
            .text_size(theme::T20)
            .line_height(px(28.))
            .font_weight(theme::W600)
            .child(text.into())
    }

    /// 丸いボタン。`h` は 40（大）・32・28。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn capsule(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        tone: Tone,
        h: f32,
        enabled: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = &self.pal;
        let soft = theme::rgba(0, 0, 0, 0.065 + 0.035 * self.fx.k(id));
        let (bg, fg) = match tone {
            Tone::Black if enabled => (p.label, p.on_color),
            Tone::Red if enabled => (p.danger, p.on_color),
            _ if enabled => (soft, p.label),
            _ => (theme::rgba(0, 0, 0, 0.065), p.label_3),
        };
        let label: SharedString = label.into();
        let el = div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .h(px(h))
            .px(px(if h >= 40.0 { 20. } else { 14. }))
            .rounded(px(h / 2.0))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .whitespace_nowrap()
            .text_size(theme::T14)
            .when(h >= 40.0, |d| d.font_weight(theme::W600))
            .bg(bg)
            .text_color(fg)
            .when(self.kbd_focus == Some(id), |d| {
                d.border_2().border_color(match tone {
                    Tone::Soft => p.label,
                    _ => p.trim,
                })
            })
            .child(label);
        if enabled {
            self.pressable_with(el, id, cx, run)
        } else {
            el
        }
    }

    fn buttons() -> Div {
        h_flex().mt(px(24.)).gap(px(10.)).justify_end()
    }

    // ───────────────────────── 元の録画の削除 ─────────────────────────

    /// 選ばれている、いま削除できる録画。
    fn picked(&self) -> Vec<(PathBuf, u64)> {
        let s = &self.sheets;
        s.rows
            .iter()
            .filter(|p| !s.held.contains(*p))
            .filter_map(|p| self.m.find_recording(p))
            .filter(|r| r.is_clear())
            .map(|r| r.removal())
            .collect()
    }

    fn total_size(&self, items: &[(PathBuf, u64)]) -> f64 {
        items
            .iter()
            .filter_map(|(p, _)| self.m.find_recording(p))
            .map(|r| r.size as f64)
            .sum()
    }

    fn toggle_held(&mut self, path: &Path) {
        let held = &mut self.sheets.held;
        if !held.remove(path) {
            held.insert(path.to_path_buf());
        }
    }

    /// 保存しない部分の大きな音を、少し手前から再生する。
    fn play_loud(&mut self, path: &Path) {
        let Some(i) = self.m.index_of(path) else {
            return;
        };
        let Some(at) = self.m.recording(i).blocking_attention().map(|a| a.at) else {
            return;
        };
        self.close_sheet();
        self.m.tidy_look(i);
        self.m.seek(at - 2.0);
        self.m.toggle_play();
        self.m
            .toast("この場面も残すときは「保存し直す」を押してください");
    }

    fn dismiss_loud(&mut self, path: &Path) {
        let Some(i) = self.m.index_of(path) else {
            return;
        };
        self.m.tidy_dismiss(i);
        if self.m.recording(i).is_clear() {
            self.sheets.held.remove(path);
        }
    }

    fn ask_wipe(&mut self) {
        let items = self.picked();
        if items.is_empty() || self.m.is_deleting() {
            return;
        }
        self.sheets.asked = items;
        self.sheets.asking = true;
        // 取り返しのつかないほうに、はじめから合わせておかない。
        self.kbd_focus = Some("no");
    }

    fn wipe(&mut self) {
        if !self.sheets.asking {
            return;
        }
        let items = self.sheets.asked.clone();
        self.close_sheet();
        // 押した「完全に削除」は、これから押せなくなる。
        self.kbd_focus = self.kbd_focus.map(|_| "sheet-x");
        if !self.m.delete_sources(&items) {
            self.m.toast("確認の結果が変わったため、削除しませんでした");
        }
    }

    fn free_sheet(&mut self, view_h: f32, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<(usize, usize)> = self
            .sheets
            .rows
            .iter()
            .enumerate()
            .filter_map(|(n, p)| Some((n, self.m.index_of(p)?)))
            .filter(|&(_, i)| self.m.recording(i).status == RecStatus::Saved)
            .collect();
        let heights: Vec<f32> = rows
            .iter()
            .map(|&(_, i)| {
                let r = self.m.recording(i);
                if r.verified && r.blocking_attention().is_some() {
                    FREE_LOUD_H
                } else {
                    FREE_H
                }
            })
            .collect();
        // 見出し・説明・ボタン・上下の余白と、窓の縁との間を除いた高さ。
        let max_h = (view_h - 250.0).max(FREE_H);
        let list_h = heights.iter().sum::<f32>().min(max_h);
        let scroll = -f32::from(self.tidy_scroll.offset().y);
        let (range, before, after) = visible(&heights, scroll, list_h);
        let mut items = Vec::new();
        for &(n, i) in &rows[range] {
            self.ctl.request_row_thumb(&self.m.recording(i).path);
            items.push(self.free_row(n, i, cx));
        }
        let picked = self.picked();
        let wipe = if self.m.is_deleting() {
            "削除中…".to_string()
        } else if picked.is_empty() {
            "完全に削除".to_string()
        } else {
            format!(
                "{}本を完全に削除（{}）",
                picked.len(),
                fmt_bytes(self.total_size(&picked))
            )
        };
        let can = !picked.is_empty() && !self.m.is_deleting();
        let p = self.pal;
        v_flex()
            .child(Self::heading("元の録画を削除"))
            .child(
                div()
                    .mt(px(4.))
                    .text_color(p.label_2)
                    .child("保存した動画は残ります。"),
            )
            .child(if rows.is_empty() {
                div()
                    .mt(px(16.))
                    .text_color(p.label_2)
                    .child("削除できる録画はありません")
                    .into_any_element()
            } else {
                v_flex()
                    .id("free-rows")
                    .mt(px(16.))
                    .h(px(list_h))
                    .overflow_y_scroll()
                    .track_scroll(&self.tidy_scroll)
                    .child(spacer(before))
                    .children(items)
                    .child(spacer(after))
                    .into_any_element()
            })
            .child(
                Self::buttons()
                    .child(self.capsule(
                        "sheet-x",
                        "閉じる",
                        Tone::Soft,
                        40.0,
                        true,
                        cx,
                        |this, _| this.close_sheet(),
                    ))
                    .child(
                        self.capsule("wipe", wipe, Tone::Red, 40.0, can, cx, |this, _| {
                            this.ask_wipe();
                        }),
                    ),
            )
            .into_any_element()
    }

    fn free_row(&mut self, n: usize, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let thumb = self.thumb(i);
        let r = self.m.recording(i).clone();
        let clear = r.is_clear();
        let on = clear && !self.sheets.held.contains(&r.path);
        let id = id_at("free", n);
        let loud = r.blocking_attention().filter(|_| r.verified).map(|a| a.at);
        let note = if let Some(why) = &r.delete_error {
            why.clone()
        } else if r.verification_failed {
            "保存した動画を確認できません".into()
        } else if !r.verified {
            match self.ctl.verify_fraction(&r.path) {
                Some(k) => format!("保存した動画を確認中（{}%）", (k * 100.0).round() as i64),
                None => "保存した動画を確認中".into(),
            }
        } else {
            fmt_bytes(r.size as f64)
        };
        let warn = r.delete_error.is_some() || r.verification_failed;
        let check = div()
            .size(px(18.))
            .rounded(px(5.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .map(|d| {
                if on {
                    d.bg(p.label)
                        .child(paint::icon(paint::Icon::Check, 12.0, p.on_color))
                } else {
                    d.border_1()
                        .border_color(p.label_3)
                        .bg(theme::rgba(255, 255, 255, 0.6))
                }
            })
            .when(!clear, |d| d.opacity(0.45));
        let path = r.path.clone();
        let line = h_flex()
            .id(id)
            .role(Role::CheckBox)
            .aria_label(r.when())
            .h(px(FREE_H - 1.0))
            .gap(px(14.))
            .items_center()
            .rounded(px(10.))
            .when(self.kbd_focus == Some(id), |d| {
                d.border_2().border_color(p.label)
            })
            .child(check)
            .child(thumb)
            .child(div().flex_1().font_weight(theme::W600).child(r.when()))
            .child(
                div()
                    .text_color(if warn { p.danger } else { p.label_2 })
                    .child(note),
            );
        let line = if clear {
            self.pressable(line, id, cx, move |this| this.toggle_held(&path))
        } else {
            line
        };
        div()
            .w_full()
            .h(px(if loud.is_some() { FREE_LOUD_H } else { FREE_H }))
            .flex_shrink_0()
            .border_t_1()
            .border_color(theme::rgba(0, 0, 0, 0.12))
            .child(line)
            .when_some(loud, |d, at| {
                let (play, ok) = (r.path.clone(), r.path.clone());
                d.child(
                    h_flex()
                        .ml(px(118.))
                        .mt(px(-6.))
                        .gap(px(8.))
                        .items_center()
                        .text_size(theme::T13)
                        .text_color(p.label_2)
                        .child(format!(
                            "保存しない部分（{}）に大きな音",
                            fmt_time(at, false)
                        ))
                        .child(self.capsule(
                            id_at("loud-play", n),
                            "再生",
                            Tone::Soft,
                            28.0,
                            true,
                            cx,
                            move |this, _| this.play_loud(&play),
                        ))
                        .child(self.capsule(
                            id_at("loud-ok", n),
                            "削除してよい",
                            Tone::Soft,
                            28.0,
                            true,
                            cx,
                            move |this, _| this.dismiss_loud(&ok),
                        )),
                )
            })
            .into_any_element()
    }

    fn ask_sheet(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.sheets.asked.len();
        v_flex()
            .child(Self::heading(format!(
                "元の録画{n}本を完全に削除しますか？"
            )))
            .child(
                div()
                    .mt(px(4.))
                    .text_color(self.pal.label_2)
                    .child("ごみ箱に入らず、元に戻せません。"),
            )
            .child(
                Self::buttons()
                    .child(self.capsule(
                        "no",
                        "キャンセル",
                        Tone::Soft,
                        40.0,
                        true,
                        cx,
                        |this, _| this.close_sheet(),
                    ))
                    .child(self.capsule(
                        "yes",
                        "完全に削除",
                        Tone::Red,
                        40.0,
                        true,
                        cx,
                        |this, _| this.wipe(),
                    )),
            )
            .into_any_element()
    }

    // ───────────────────────── 設定 ─────────────────────────

    /// 録画フォルダを選び直す。選ぶと別の録画が開くので、シートは先に閉じる。
    fn change_folder(&mut self, cx: &mut Context<Self>) {
        self.close_sheet();
        self.pick_folder(cx);
    }

    fn settings_sheet(&mut self, cx: &mut Context<Self>) -> AnyElement {
        const KEYS: [(&str, &str); 8] = [
            ("保存", "Enter"),
            ("ごみ箱", "Del"),
            ("保留", "N"),
            ("元に戻す", "Ctrl+Z"),
            ("再生／一時停止", "Space"),
            ("1秒戻る／進む", "← →"),
            ("5秒長く／短く", "↑ ↓"),
            ("操作パネルを隠す", "Hを押している間"),
        ];
        let p = self.pal;
        let place = |name, value: String, problem: Option<String>, button: Stateful<Div>| {
            let name: &'static str = name;
            h_flex()
                .gap(px(14.))
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(name)
                        .child(
                            div()
                                .text_size(theme::T13)
                                .text_color(p.label_2)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(value),
                        )
                        .children(problem.map(|why| {
                            div().text_size(theme::T13).text_color(p.danger).child(why)
                        })),
                )
                .child(button)
        };
        let dir = self.capsule(
            "set-dir",
            "変更",
            Tone::Soft,
            32.0,
            true,
            cx,
            |this, cx| {
                this.change_folder(cx);
            },
        );
        let out = self.capsule(
            "set-out",
            "変更",
            Tone::Soft,
            32.0,
            true,
            cx,
            |this, cx| {
                this.pick_output_dir(cx);
            },
        );
        v_flex()
            .child(Self::heading("設定"))
            .child(
                v_flex()
                    .mt(px(18.))
                    .gap(px(14.))
                    .child(place("録画フォルダ", self.m.dir_label.clone(), None, dir))
                    .child(place(
                        "動画の保存先",
                        self.m.output_label.clone().unwrap_or_default(),
                        self.m.output_problem.clone(),
                        out,
                    )),
            )
            .child(
                v_flex()
                    .mt(px(18.))
                    .pt(px(18.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(theme::rgba(0, 0, 0, 0.12))
                    .children(KEYS.map(|(name, key)| {
                        h_flex()
                            .justify_between()
                            .child(name)
                            .child(div().text_color(p.label_2).child(key))
                    })),
            )
            .child(Self::buttons().child(self.capsule(
                "sheet-x",
                "閉じる",
                Tone::Soft,
                40.0,
                true,
                cx,
                |this, _| this.close_sheet(),
            )))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{OVERDRAW, visible};

    #[test]
    fn only_rows_near_the_view_are_built_and_the_height_is_kept() {
        let h = vec![50.0; 200];
        let (range, before, after) = visible(&h, 5000.0, 400.0);
        assert!(range.len() as f32 <= (400.0 + OVERDRAW * 2.0) / 50.0 + 2.0);
        assert!(range.contains(&100) && range.contains(&107));
        assert_eq!(before + after + range.len() as f32 * 50.0, 10_000.0);
        assert_eq!(visible(&[], 0.0, 400.0).0, 0..0);
        assert_eq!(visible(&[50.0], 0.0, 0.0).0, 0..1);
    }
}
