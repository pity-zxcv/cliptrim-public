#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! ClipTrim（Rust 版）。U1: design/mock/index.html v3 の全画面を FakeBackend で動かす。
//!
//! 使い方: cliptrim-app [--theme dark|light] [--scene review|ready|multi|tidy|empty]
//!                      [--preview-at 0.45] [--hover 0.8] [--pop learn|keys] [--no-mpv] [--open N]
//!                      [--background] [--size 1440x900] [--pos X,Y]
//!                      [--bench out.json] [--exit-after-bench]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use cliptrim_app::FakeBackend;
use cliptrim_app::backend::Backend;
use cliptrim_app::model::Pop;
use cliptrim_app::ui::{AppView, Options, Perf, Scene, ms_since_process_start};
use gpui_kit::component::TitleBar;
use gpui_kit::*;

fn parse_args() -> Options {
    let mut o = Options {
        size: (1440., 900.),
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--theme" => o.dark = args.next().map(|v| v != "light"),
            "--scene" => {
                o.scene = match args.next().as_deref() {
                    Some("ready") => Scene::Ready,
                    Some("multi") => Scene::Multi,
                    Some("tidy") => Scene::Tidy,
                    Some("empty") => Scene::Empty,
                    _ => Scene::Review,
                }
            }
            "--preview-at" => o.preview_at = args.next().and_then(|s| s.parse().ok()),
            "--hover" => o.hover = args.next().and_then(|s| s.parse().ok()),
            "--pop" => {
                o.pop = match args.next().as_deref() {
                    Some("learn") => Some(Pop::Learn),
                    Some("keys") => Some(Pop::Keys),
                    _ => None,
                }
            }
            "--no-mpv" => o.no_mpv = true,
            "--open" => o.open = args.next().and_then(|s| s.parse().ok()),
            "--background" => o.background = true,
            "--bench" => o.bench = args.next().map(PathBuf::from),
            "--exit-after-bench" => o.exit_after_bench = true,
            "--size" => {
                if let Some((w, h)) = args.next().and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                }) {
                    o.size = (w, h);
                }
            }
            "--pos" => {
                o.pos = args.next().and_then(|s| {
                    let (x, y) = s.split_once(',')?;
                    Some((x.parse().ok()?, y.parse().ok()?))
                })
            }
            _ => {}
        }
    }
    o
}

fn main() {
    let perf = Rc::new(RefCell::new(Perf::new(ms_since_process_start())));
    let opts = parse_args();
    let backend = FakeBackend::new();
    if opts.scene != Scene::Empty {
        // 合成データのフォルダー（空の状態からは「フォルダーを選ぶ」で選ぶ）。
        let _ = backend.set_recordings_dir(PathBuf::from(r"D:\obs"));
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            let size = size(px(opts.size.0), px(opts.size.1));
            let bounds = match opts.pos {
                Some((x, y)) => Bounds::new(point(px(x), px(y)), size),
                None => Bounds::centered(None, size, cx),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(gpui_kit::size(px(960.), px(640.))),
                focus: !opts.background,
                ..TitleBar::window_options()
            };
            let background = opts.background;
            let opts = opts.clone();
            let perf = perf.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("ClipTrim");
                cx.new(|cx| AppView::new(backend, opts, perf, window, cx))
            })
            .expect("ウィンドウを開けません");
            if !background {
                cx.activate(true);
            }
        });
}
