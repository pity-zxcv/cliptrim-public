#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! ClipTrim（Rust 版）。R0 では最小のウィンドウを開くだけ。
//! 画面の実装は U1（design/mock/index.html v3 の全画面）で行う。

use cliptrim_app::{Backend, FakeBackend, theme};
use gpui_kit::component::TitleBar;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

/// R0 の最小ウィンドウ。backend が偽物で動くことの目印として
/// 学習チップと録画数だけを出す。
struct Shell {
    backend: FakeBackend,
}

impl Shell {
    fn new(backend: FakeBackend) -> Self {
        Self { backend }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let learning = self.backend.learning();
        let recordings = self
            .backend
            .list_recordings()
            .map(|items| items.len())
            .unwrap_or(0);
        v_flex()
            .size_full()
            .bg(theme::bg_app())
            .text_color(theme::text_1())
            .child(
                TitleBar::new()
                    .h(px(40.))
                    .bg(theme::bg_app())
                    .border_color(theme::line())
                    .child(
                        h_flex()
                            .flex_1()
                            .px_4()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(theme::T14)
                                    .font_weight(theme::W500)
                                    .child("ClipTrim"),
                            )
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .text_color(theme::text_2())
                                    .child(learning.status.summary.clone()),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme::T16)
                            .font_weight(theme::W500)
                            .child("リプレイのフォルダーを選ぶ"),
                    )
                    .child(
                        div()
                            .text_size(theme::T13)
                            .text_color(theme::text_2())
                            .child(format!("録画 {recordings} 本")),
                    ),
            )
    }
}

fn main() {
    let backend = FakeBackend::new();
    // 合成データのフォルダーを指しておく（U1 では実フォルダー選択になる）。
    let _ = backend.set_recordings_dir(std::path::PathBuf::from(r"D:\obs"));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            theme::apply(cx);

            let size = gpui_kit::size(px(1440.), px(900.));
            let bounds = Bounds::centered(None, size, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(gpui_kit::size(px(960.), px(640.))),
                ..TitleBar::window_options()
            };
            let backend = backend;
            gpui_kit::open_window(options, cx, move |_window, cx| {
                cx.new(|_cx| Shell::new(backend))
            })
            .expect("ウィンドウを開けません");
            cx.activate(true);
        });
}
