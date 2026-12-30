//! Frost のすりガラス面。GPU backdrop-filter が使えない・切っているときは
//! 不透明寄りの塗りへ落ちる（描画自体は常に続ける fail-open）。

use std::time::Duration;

use gpui_kit::base::motion::Spring;
use gpui_kit::*;

use crate::theme::{self, Palette};

/// 大きさが変わる動き。少しだけ行き過ぎて収まる。
pub(super) const MORPH: Spring = Spring::new(Duration::from_millis(306)).with_damping(0.88);
/// 行き過ぎない動き（帯の端・ボタンの幅・隠れる）。
pub(super) const GLIDE: Spring = Spring::new(Duration::from_millis(300));

pub(super) fn lerp(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

/// 親いっぱいのガラス面。親は `relative` にし、最初の子に置く。
pub fn surface(pal: Palette, radius: Pixels, enabled: bool) -> impl IntoElement {
    canvas(
        |b, _, _| b,
        move |_, bounds, window, _| paint_surface(window, bounds, &pal, radius, enabled),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn paint_surface(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    p: &Palette,
    radius: Pixels,
    enabled: bool,
) {
    let corners = Corners::all(radius);
    if enabled {
        // CSS `backdrop-filter: blur(34px) saturate(130%)`。屈折（レンズ）は使わない。
        window.paint_backdrop(
            bounds,
            corners,
            BackdropFilter {
                blur: 34.0,
                saturation: 1.3,
                ..Default::default()
            },
        );
    }
    // 半透明の塗り + 1px の外周線。ガラスを切ったときは glass-2 の不透明寄りな面。
    let fill = if enabled { p.glass } else { p.glass_2 };
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: corners,
        background: fill.into(),
        border_widths: Edges::all(px(1.)),
        border_color: p.glass_line,
        border_style: BorderStyle::Solid,
    });
    // 160° の縁の光の近似: 上辺の直線部にだけ短いグラデーションを置く。
    let w = f32::from(bounds.size.width);
    let r = f32::from(radius);
    let inset = (r * 0.8).min(w / 3.0);
    let lw = w - inset * 2.0;
    if lw > 2.0 {
        let hi = if p.dark {
            rgba_hi(255, 255, 255, 0.22)
        } else {
            rgba_hi(255, 255, 255, 0.95)
        };
        window.paint_quad(PaintQuad {
            bounds: Bounds::new(
                point(bounds.origin.x + px(inset), bounds.origin.y + px(0.5)),
                size(px(lw), px(1.)),
            ),
            corner_radii: Corners::default(),
            background: linear_gradient(
                90.,
                linear_color_stop(theme::alpha(hi, 0.0), 0.),
                linear_color_stop(hi, 0.28),
            ),
            border_widths: Edges::default(),
            border_color: Hsla::default(),
            border_style: BorderStyle::Solid,
        });
    }
}

fn rgba_hi(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    theme::rgba(r, g, b, a)
}

/// 映像の上に浮くガラス（ガラスの画面用）。白く塗らず、暗い所だけを持ち上げて光と色を通す。
/// 縁は像を曲げ、左上で光を受けて右下へ抜く。ガラスを切ったときは不透明寄りの白にする。
pub fn lens(pal: Palette, radius: Pixels, enabled: bool) -> impl IntoElement {
    let filter = BackdropFilter {
        blur: 6.0,
        bezel: 22.0,
        refraction: 26.0,
        dispersion: 0.05,
        light: [1.0, 0.75, 0.22, 0.05],
        rim: [9.0, 0.10, 0.5, 0.35],
        lens: [1.0, 0.15, 0.0, 0.3],
        glass: [0.0, 0.5, 1.5, 0.0],
        ..Default::default()
    };
    pane(filter, pal.glass_2, radius, enabled)
}

/// 文字を読ませる面（一覧・シート・通知）。操作パネルより明るく、強くぼかす。
pub fn sheet(pal: Palette, radius: Pixels, enabled: bool) -> impl IntoElement {
    let filter = BackdropFilter {
        blur: 26.0,
        bezel: 16.0,
        refraction: 12.0,
        light: [0.95, 0.6, 0.12, 0.03],
        rim: [7.0, 0.08, 0.5, 0.3],
        glass: [0.0, 0.76, 0.65, 0.0],
        ..Default::default()
    };
    pane(filter, pal.on_color, radius, enabled)
}

/// `solid` は、ガラスを切ったときの塗り。
fn pane(filter: BackdropFilter, solid: Hsla, radius: Pixels, enabled: bool) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let corners = Corners::all(radius);
            if enabled {
                window.paint_backdrop(bounds, corners, filter);
            } else {
                window.paint_quad(fill(bounds, solid).corner_radii(corners));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// 浮く部品の影: 輪郭・足元・広がりの 3 枚。
pub fn float_shadows(pal: &Palette) -> Vec<BoxShadow> {
    [(0.35, 0., 1.), (0.4, 2., 6.), (1.0, 14., 44.)]
        .map(|(k, y, blur)| BoxShadow {
            color: theme::alpha(pal.float_shadow, k),
            offset: point(px(0.), px(y)),
            blur_radius: px(blur),
            spread_radius: px(0.),
            inset: false,
        })
        .to_vec()
}
