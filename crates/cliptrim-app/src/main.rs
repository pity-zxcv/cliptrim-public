#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! ClipTrim（Rust 版）。本物の Backend（media / storage / learn / pipeline）で動く。
//!
//! 使い方: cliptrim-app [--dir <リプレイのフォルダー>] [--fake]
//!                      [--theme dark|light] [--scene review|ready|multi|tidy|empty]
//!                      [--preview-at 0.45] [--pause-at 0.5] [--play-at 0.5] [--hover 0.8] [--pop learn|keys] [--no-mpv] [--open N]
//!                      [--look clear|frost] [--background] [--size 1440x900] [--pos X,Y] [--maximized]
//!                      [--bench out.json] [--exit-after-bench]
//!
//! - データ置き場は `%LOCALAPPDATA%\ClipTrim`（`CLIPTRIM_DATA_DIR` で差し替え）。C# 版の
//!   セッション・receipt・学習データをそのまま読む
//! - ffmpeg / ffprobe / mpv は `CLIPTRIM_TOOLS_DIR` → アプリの tools → `%LOCALAPPDATA%\ClipTrim\tools`
//!   → PATH の順に探す（cliptrim-media の `MediaToolLocator`）
//! - リプレイのフォルダーは前回のもの（設定に記憶）。`--dir` で指定もできる
//! - `--fake` は合成データの FakeBackend（スクリーンショットの場面づくり用。`--scene` と組む）

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use cliptrim_app::backend::Backend;
use cliptrim_app::model::Pop;
use cliptrim_app::ui::{AppView, Options, Perf, Scene, ms_since_process_start, set_startup_report};
use cliptrim_app::{FakeBackend, RealBackend};
use gpui_kit::*;

/// 画面の外の起動オプション。
#[derive(Default)]
struct Launch {
    fake: bool,
    dir: Option<PathBuf>,
}

fn parse_args() -> (Options, Launch) {
    let mut o = Options {
        size: (1440., 900.),
        look_clear: true,
        ..Default::default()
    };
    let mut l = Launch::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--fake" => l.fake = true,
            "--auto-save" => o.auto_save = args.next().and_then(|s| s.parse().ok()),
            "--auto-delete" => o.auto_delete = true,
            "--dir" => l.dir = args.next().map(PathBuf::from),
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
            "--pause-at" => o.pause_at = args.next().and_then(|s| s.parse().ok()),
            "--play-at" => o.play_at = args.next().and_then(|s| s.parse().ok()),
            "--hover" => o.hover = args.next().and_then(|s| s.parse().ok()),
            "--pop" => {
                o.pop = match args.next().as_deref() {
                    Some("learn") => Some(Pop::Learn),
                    Some("keys") => Some(Pop::Keys),
                    _ => None,
                }
            }
            "--no-mpv" => o.no_mpv = true,
            "--glass" => {
                o.glass = args.next().and_then(|s| match s.as_str() {
                    "on" | "true" | "1" => Some(true),
                    "off" | "false" | "0" => Some(false),
                    _ => None,
                })
            }
            "--look" => o.look_clear = args.next().as_deref() != Some("frost"),
            "--open" => o.open = args.next().and_then(|s| s.parse().ok()),
            "--background" => o.background = true,
            "--maximized" => o.maximized = true,
            "--bench" => o.bench = args.next().map(PathBuf::from),
            "--exit-after-bench" => o.exit_after_bench = true,
            "--startup-report" => o.startup_report = args.next().map(PathBuf::from),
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
    (o, l)
}

fn main() {
    let perf = Rc::new(RefCell::new(Perf::new(ms_since_process_start())));
    let (mut opts, launch) = parse_args();
    if let Some(path) = opts.startup_report.clone() {
        set_startup_report(path);
    }
    // 場面づくり（確認済み・複数範囲・空）は合成データで。片付けは本物でも開ける。
    let fake = launch.fake || matches!(opts.scene, Scene::Ready | Scene::Multi | Scene::Empty);
    if fake {
        opts.no_mpv = true;
    }
    let backend: Box<dyn Backend> = if fake {
        let backend = FakeBackend::new();
        if opts.scene != Scene::Empty {
            // 合成データのフォルダー（空の状態からは「フォルダーを選ぶ」で選ぶ）。
            let _ = backend.set_recordings_dir(PathBuf::from(r"D:\obs"));
        }
        Box::new(backend)
    } else {
        let backend = RealBackend::open_default();
        let info = backend.info();
        eprintln!(
            "ClipTrim: data={} learning={} ffmpeg={}",
            info.data_dir.display(),
            info.learning,
            info.ffmpeg.as_deref().unwrap_or("(none)")
        );
        if let Some(dir) = launch.dir
            && let Err(e) = backend.set_recordings_dir(dir)
        {
            eprintln!("ClipTrim: --dir: {e}");
        }
        Box::new(backend)
    };

    gpui_kit::application().run(move |cx: &mut App| {
        let size = size(px(opts.size.0), px(opts.size.1));
        let bounds = match opts.pos {
            Some((x, y)) => Bounds::new(point(px(x), px(y)), size),
            None => Bounds::centered(None, size, cx),
        };
        let initial_bounds = if opts.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let options = WindowOptions {
            window_bounds: Some(initial_bounds),
            window_min_size: Some(gpui_kit::size(px(960.), px(640.))),
            focus: !opts.background,
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(point(px(9.), px(9.))),
            }),
            app_owns_titlebar_drag: true,
            ..Default::default()
        };
        let background = opts.background;
        let opts = opts.clone();
        let perf = perf.clone();
        cx.open_window(options, move |window, cx| {
            window.set_window_title("ClipTrim");
            cx.new(|cx| AppView::new(backend, opts, perf, window, cx))
        })
        .expect("ウィンドウを開けません");
        if !background {
            cx.activate(true);
        }
    });
}
