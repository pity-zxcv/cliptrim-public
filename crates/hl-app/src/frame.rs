//! Minimal client-decorated window frame.
//!
//! This preserves the Windows frame behavior of gpui-component's WindowBorder
//! (1px border, edge resize hit zones) without linking the component library.
//! On Windows that implementation has zero shadow/inset and zero default corner
//! radius, so those parts are intentionally not duplicated.

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const BORDER_SIZE: Pixels = px(1.0);
const RESIZE_HIT_SIZE: Pixels = px(4.0);

/// gpui-component Default Dark neutral-800 / Default Light neutral-200. The
/// applications used the default component theme for the window frame, so these
/// colors keep the existing 1px border unchanged.
fn border_color(dark: bool) -> Hsla {
    if dark {
        rgb(0x262626).into()
    } else {
        rgb(0xe5e5e5).into()
    }
}

#[derive(IntoElement)]
pub struct ClientFrame {
    dark: bool,
    children: Vec<AnyElement>,
}

pub fn client_frame(dark: bool) -> ClientFrame {
    ClientFrame {
        dark,
        children: Vec::new(),
    }
}

impl ParentElement for ClientFrame {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ClientFrame {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let decorations = window.window_decorations();
        if !matches!(decorations, Decorations::Client { .. }) {
            return div()
                .id("window-backdrop")
                .size_full()
                .children(self.children)
                .into_any_element();
        }
        let Decorations::Client { tiling } = decorations else {
            unreachable!("client frame requires client decorations");
        };
        window.set_client_inset(px(0.));
        window.set_client_corner_radii(Corners::default());
        let window_size = window.window_bounds().get_bounds().size;
        let hit_size = RESIZE_HIT_SIZE;

        div()
            .id("window-backdrop")
            .bg(transparent_black())
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                let Decorations::Client { tiling } = window.window_decorations() else {
                    return;
                };
                if !window.is_resizable()
                    || (tiling.top && tiling.bottom && tiling.left && tiling.right)
                {
                    return;
                }
                let size = window.window_bounds().get_bounds().size;
                let pos = window.mouse_position();
                if let Some(edge) = resize_edge(pos, size, &tiling, hit_size) {
                    window.start_window_resize(edge);
                }
            })
            .size_full()
            .child(
                div()
                    .cursor(CursorStyle::default())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .border_color(border_color(self.dark))
                    .when(!tiling.top, |div| div.border_t(BORDER_SIZE))
                    .when(!tiling.bottom, |div| div.border_b(BORDER_SIZE))
                    .when(!tiling.left, |div| div.border_l(BORDER_SIZE))
                    .when(!tiling.right, |div| div.border_r(BORDER_SIZE))
                    .on_mouse_move(|_e, _, cx| cx.stop_propagation())
                    .bg(transparent_black())
                    .children(self.children),
            )
            .when(window.is_resizable(), |parent| {
                parent.child(div().absolute().size_full().children(resize_hit_zones(
                    window_size,
                    hit_size,
                    &tiling,
                )))
            })
            .into_any_element()
    }
}

fn resize_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

fn resize_hit_zones(
    window_size: Size<Pixels>,
    hit_size: Pixels,
    tiling: &Tiling,
) -> Vec<AnyElement> {
    if tiling.top && tiling.bottom && tiling.left && tiling.right {
        return Vec::new();
    }
    let (left, top) = (px(0.), px(0.));
    let (right, bottom) = (window_size.width, window_size.height);
    let band = hit_size + hit_size;
    let span_x = right - left + band;
    let span_y = bottom - top + band;
    let mut zones = Vec::new();
    let mut push_zone = |edge: ResizeEdge, origin: Point<Pixels>, size: Size<Pixels>| {
        zones.push(
            div()
                .absolute()
                .left(origin.x)
                .top(origin.y)
                .w(size.width)
                .h(size.height)
                .cursor(resize_cursor(edge))
                .into_any_element(),
        );
    };
    if !tiling.top {
        push_zone(
            ResizeEdge::Top,
            point(left - hit_size, top - hit_size),
            Size::new(span_x, band),
        );
    }
    if !tiling.bottom {
        push_zone(
            ResizeEdge::Bottom,
            point(left - hit_size, bottom - hit_size),
            Size::new(span_x, band),
        );
    }
    if !tiling.left {
        push_zone(
            ResizeEdge::Left,
            point(left - hit_size, top - hit_size),
            Size::new(band, span_y),
        );
    }
    if !tiling.right {
        push_zone(
            ResizeEdge::Right,
            point(right - hit_size, top - hit_size),
            Size::new(band, span_y),
        );
    }
    if !tiling.top && !tiling.left {
        push_zone(
            ResizeEdge::TopLeft,
            point(left - hit_size, top - hit_size),
            Size::new(band, band),
        );
    }
    if !tiling.top && !tiling.right {
        push_zone(
            ResizeEdge::TopRight,
            point(right - hit_size, top - hit_size),
            Size::new(band, band),
        );
    }
    if !tiling.bottom && !tiling.left {
        push_zone(
            ResizeEdge::BottomLeft,
            point(left - hit_size, bottom - hit_size),
            Size::new(band, band),
        );
    }
    if !tiling.bottom && !tiling.right {
        push_zone(
            ResizeEdge::BottomRight,
            point(right - hit_size, bottom - hit_size),
            Size::new(band, band),
        );
    }
    zones
}

fn resize_edge(
    pos: Point<Pixels>,
    size: Size<Pixels>,
    tiling: &Tiling,
    hit_size: Pixels,
) -> Option<ResizeEdge> {
    let (left, top) = (px(0.), px(0.));
    let (right, bottom) = (size.width, size.height);
    let on_left = pos.x >= left - hit_size
        && pos.x <= left + hit_size
        && pos.y >= top - hit_size
        && pos.y <= bottom + hit_size;
    let on_right = pos.x >= right - hit_size
        && pos.x <= right + hit_size
        && pos.y >= top - hit_size
        && pos.y <= bottom + hit_size;
    let on_top = pos.y >= top - hit_size
        && pos.y <= top + hit_size
        && pos.x >= left - hit_size
        && pos.x <= right + hit_size;
    let on_bottom = pos.y >= bottom - hit_size
        && pos.y <= bottom + hit_size
        && pos.x >= left - hit_size
        && pos.x <= right + hit_size;
    if !tiling.top && !tiling.left && on_top && on_left {
        return Some(ResizeEdge::TopLeft);
    }
    if !tiling.top && !tiling.right && on_top && on_right {
        return Some(ResizeEdge::TopRight);
    }
    if !tiling.bottom && !tiling.left && on_bottom && on_left {
        return Some(ResizeEdge::BottomLeft);
    }
    if !tiling.bottom && !tiling.right && on_bottom && on_right {
        return Some(ResizeEdge::BottomRight);
    }
    if !tiling.top && on_top {
        return Some(ResizeEdge::Top);
    }
    if !tiling.bottom && on_bottom {
        return Some(ResizeEdge::Bottom);
    }
    if !tiling.left && on_left {
        return Some(ResizeEdge::Left);
    }
    if !tiling.right && on_right {
        return Some(ResizeEdge::Right);
    }
    None
}

/// Row helper with the same layout as gpui-base::h_flex.
pub fn h_flex() -> Div {
    div().flex().flex_row().items_center()
}

/// Column helper with the same layout as gpui-base::v_flex.
pub fn v_flex() -> Div {
    div().flex().flex_col()
}
