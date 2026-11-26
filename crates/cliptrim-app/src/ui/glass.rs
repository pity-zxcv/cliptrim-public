//! Frost のすりガラス面。GPU backdrop-filter が使えない・切っているときは
//! 不透明寄りの塗りへ落ちる（描画自体は常に続ける fail-open）。

use gpui_kit::*;

use crate::theme::{self, Palette};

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
