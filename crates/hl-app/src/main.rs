#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Highlight editor（Phase 2）の GPUI 起動口。

use std::path::PathBuf;

use gpui_kit::*;
use hl_app::app::{HlAppView, Options};
use hl_app::startup::ms_since_process_start;

fn parse_args() -> Options {
    let mut o = Options {
        size: (1440., 960.),
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--theme" => o.dark = args.next().map(|v| v != "light"),
            "--glass" => o.glass = args.next().map(|v| v != "off" && v != "false"),
            "--background" => o.background = true,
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
                });
            }
            "--editlist" => o.editlist = args.next().map(PathBuf::from),
            "--dir" => o.dir = args.next().map(PathBuf::from),
            "--demo" => o.demo = true,
            "--seek" => o.seek = args.next().and_then(|s| s.parse().ok()),
            "--play" => o.play = true,
            "--select" => o.select_clip = args.next().and_then(|s| s.parse().ok()),
            "--panel" => o.panel = args.next(),
            "--export" => o.auto_export = args.next().map(PathBuf::from),
            "--startup-report" => o.startup_report = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    o
}

fn main() {
    let main_ms = ms_since_process_start();
    let mut opts = parse_args();
    opts.main_ms_since_process = main_ms;
    gpui_kit::application().run(move |cx: &mut App| {
        let size = size(px(opts.size.0), px(opts.size.1));
        let bounds = match opts.pos {
            Some((x, y)) => Bounds::new(point(px(x), px(y)), size),
            None => Bounds::centered(None, size, cx),
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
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
        cx.open_window(options, move |window, cx| {
            window.set_window_title("Highlight");
            let view = cx.new(|cx| HlAppView::new(opts, window, cx));
            let close_view = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                close_view
                    .update(cx, |view, cx| view.should_close_window(window, cx))
                    .unwrap_or(true)
            });
            view
        })
        .expect("ウィンドウを開けません");
        if !background {
            cx.activate(true);
        }
    });
}
