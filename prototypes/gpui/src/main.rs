#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! ClipTrim の GPUI 試作（比較用。本実装ではない）。
//!
//! 使い方: cliptrim-gpui [動画] [--autoplay] [--bench <out.json>] [--exit-after-bench]
//!                      [--airspace-test] [--size 1440x900] [--pos X,Y]

mod cli_bridge;
mod editor;
mod media;
mod mpv;
mod perf;
mod theme;
mod tools;
mod video_host;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

#[derive(Clone, Default)]
pub struct Options {
    pub file: Option<PathBuf>,
    pub autoplay: bool,
    pub bench: Option<PathBuf>,
    pub exit_after_bench: bool,
    pub airspace_test: bool,
    /// 自動計測用: フォーカスを奪わずに開く
    pub background: bool,
    /// 起動後にこの位置へシーク（秒）
    pub seek: Option<f64>,
    /// 起動後のタイムライン表示範囲（開始秒, 長さ秒）
    pub view: Option<(f64, f64)>,
    /// 検証用: 8 秒後にこの DPI への WM_DPICHANGED を送り、16 秒後に 96 へ戻す
    pub simulate_dpi: Option<u32>,
    pub size: (f32, f32),
    pub pos: Option<(f32, f32)>,
}

fn parse_args() -> Options {
    let mut o = Options {
        size: (1440., 900.),
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--autoplay" => o.autoplay = true,
            "--bench" => o.bench = args.next().map(PathBuf::from),
            "--exit-after-bench" => o.exit_after_bench = true,
            "--airspace-test" => o.airspace_test = true,
            "--background" => o.background = true,
            "--simulate-dpi" => o.simulate_dpi = args.next().and_then(|s| s.parse().ok()),
            "--seek" => o.seek = args.next().and_then(|s| s.parse().ok()),
            "--view" => {
                o.view = args.next().and_then(|s| {
                    let (a, b) = s.split_once(',')?;
                    Some((a.parse().ok()?, b.parse().ok()?))
                })
            }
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
            _ if !a.starts_with("--") => o.file = Some(PathBuf::from(a)),
            _ => {}
        }
    }
    if o.file.is_none() {
        let default = PathBuf::from(r"D:\obs\Replay 2026-11-07 15-13-25.mp4");
        if default.is_file() {
            o.file = Some(default);
        }
    }
    o
}

fn main() {
    let perf = Rc::new(RefCell::new(perf::Perf {
        main_at: Some(Instant::now()),
        main_ms_since_process: perf::ms_since_process_start(),
        ..Default::default()
    }));
    let opts = parse_args();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
        gpui_kit::init(cx);
        theme::apply(cx);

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
        let perf = perf.clone();
        let editor_opts = opts.clone();
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| editor::Editor::new(editor_opts, perf, window, cx))
        })
        .expect("ウィンドウを開けません");
        if !opts.background {
            cx.activate(true);
        }
    });
}
