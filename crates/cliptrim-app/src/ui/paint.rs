//! canvas に直接描くもの: 合成の映像（mock の drawFrame）・角の覆い・小さなアイコン・
//! サムネイルの画像化。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui_kit::*;

use crate::backend::ThumbnailImage;
use crate::theme;

// ---- 合成の映像（実ファイルが無いときのプレースホルダー） ----

/// mock の `rnd`（LCG）。
struct Rnd(u32);
impl Rnd {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 as f64 / 4294967296.0) as f32
    }
}

/// mock の PALETTES（空の上下・建物・手前の物）。映像だけが色を持つ。
const PALETTES: [([u32; 2], u32, u32); 8] = [
    ([0x86a7c8, 0xd9c9a8], 0x6f6252, 0xe3d3b0),
    ([0xc9b7d9, 0xf0e4f2], 0x7b6d86, 0xffffff),
    ([0x3f4a5a, 0x7c8794], 0x33363c, 0x9aa4b0),
    ([0x94aec6, 0xe2d3b5], 0x7a6a52, 0xefe1c2),
    ([0xa78fd0, 0xe6dcf6], 0x5f557a, 0xffffff),
    ([0x5b6f86, 0xb2b8b8], 0x4f4c47, 0xd5c49e),
    ([0xe3a37a, 0xf4dcc3], 0x6b4f3e, 0xffe9d2),
    ([0x2b3340, 0x5d6878], 0x1f242c, 0x8c96a6),
];

fn shade(hex: u32, k: f32) -> Hsla {
    let f = |v: u32| ((v as f32 * k).round().min(255.0)) / 255.0;
    Rgba {
        r: f((hex >> 16) & 255),
        g: f((hex >> 8) & 255),
        b: f(hex & 255),
        a: 1.0,
    }
    .into()
}

/// 時刻 t・シード seed の合成フレームを bounds に描く（mock の drawFrame と同じ構図）。
pub fn paint_frame(window: &mut Window, b: Bounds<Pixels>, t: f64, seed: u32) {
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let o = b.origin;
    let scene = (t / 22.0).floor() as i64;
    let p = &PALETTES[((scene + seed as i64).rem_euclid(PALETTES.len() as i64)) as usize];
    let drift = ((t % 22.0) / 22.0) as f32;
    let mut br = Rnd((scene as u32)
        .wrapping_mul(7)
        .wrapping_add(seed.wrapping_mul(13))
        .wrapping_add(3));
    let at = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
    window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
        // 空
        window.paint_quad(fill(
            b,
            linear_gradient(
                180.,
                linear_color_stop(theme::hex(p.0[0]), 0.),
                linear_color_stop(theme::hex(p.0[1]), 0.62),
            ),
        ));
        // 建物
        for _ in 0..7 {
            let bx = ((br.next() * 1.4 - 0.2) - drift * 0.25) * w;
            let bw = (0.12 + br.next() * 0.22) * w;
            let bh = (0.18 + br.next() * 0.38) * h;
            let c = shade(p.1, 0.85 + br.next() * 0.4);
            window.paint_quad(fill(
                Bounds::new(at(bx, h * 0.62 - bh), size(px(bw), px(bh))),
                c,
            ));
        }
        // 地面
        window.paint_quad(fill(
            Bounds::new(at(0., h * 0.6), size(px(w), px(h * 0.4))),
            linear_gradient(
                180.,
                linear_color_stop(shade(p.1, 1.1), 0.),
                linear_color_stop(shade(p.1, 0.55), 1.),
            ),
        ));
        // 手前の物（傾いた楕円）
        let (cx0, cy0) = (
            w * (0.66 + (t * 1.7).sin() as f32 * 0.01),
            h * (0.78 + (t * 2.3).cos() as f32 * 0.01),
        );
        let (rx, ry, rot) = (w * 0.16, h * 0.12, -0.5f32);
        let mut pb = PathBuilder::fill();
        for i in 0..=40 {
            let a = i as f32 / 40.0 * std::f32::consts::TAU;
            let (x, y) = (rx * a.cos(), ry * a.sin());
            let pt = at(
                cx0 + x * rot.cos() - y * rot.sin(),
                cy0 + x * rot.sin() + y * rot.cos(),
            );
            if i == 0 {
                pb.move_to(pt);
            } else {
                pb.line_to(pt);
            }
        }
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, shade(p.2, 0.9));
        }
        // 左上の HUD
        window.paint_quad(fill(
            Bounds::new(at(w * 0.02, h * 0.03), size(px(w * 0.14), px(h * 0.22))),
            theme::rgba(15, 18, 24, 0.5),
        ));
        // 照準
        let lw = (w / 500.0).max(1.0);
        let cross = theme::rgba(120, 255, 200, 0.9);
        window.paint_quad(fill(
            Bounds::new(
                at(w * 0.492, h * 0.5 - lw / 2.0),
                size(px(w * 0.016), px(lw)),
            ),
            cross,
        ));
        window.paint_quad(fill(
            Bounds::new(
                at(w * 0.5 - lw / 2.0, h * 0.5 - w * 0.008),
                size(px(lw), px(w * 0.016)),
            ),
            cross,
        ));
    });
}

// ---- 角の覆い（canvas の描画を角丸に見せる） ----

/// bounds の四隅を、半径 r の角丸の外側だけ color で塗る。
/// GPUI の content mask は矩形だけなので、画像・合成映像の角丸はこれで作る。
pub fn paint_corner_masks(window: &mut Window, b: Bounds<Pixels>, r: f32, color: Hsla) {
    paint_corner_masks_with(window, b, r, [color; 4]);
}

/// 角ごとに色を変える角の覆い。順番は左上・右上・右下・左下。
pub fn paint_corner_masks_with(window: &mut Window, b: Bounds<Pixels>, r: f32, colors: [Hsla; 4]) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (x1, y1) = (x0 + f32::from(b.size.width), y0 + f32::from(b.size.height));
    // (角, 円弧の始点, 円弧の終点)
    let corners = [
        ((x0, y0), (x0 + r, y0), (x0, y0 + r)),
        ((x1, y0), (x1, y0 + r), (x1 - r, y0)),
        ((x1, y1), (x1 - r, y1), (x1, y1 - r)),
        ((x0, y1), (x0, y1 - r), (x0 + r, y1)),
    ];
    for ((c, a, z), color) in corners.into_iter().zip(colors) {
        let mut pb = PathBuilder::fill();
        pb.move_to(point(px(c.0), px(c.1)));
        pb.line_to(point(px(a.0), px(a.1)));
        pb.arc_to(
            point(px(r), px(r)),
            px(0.),
            false,
            false,
            point(px(z.0), px(z.1)),
        );
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }
}

/// Frost の ambient 背景に合わせた色で角を覆う。
///
/// 角丸の外側は窓の地色ではなく、映像から作った霞・光・ヴィネットが見える場所。
/// 低解像度の ambient は局所的にほぼ一色なので、角ごとに 5×5 平均を取って
/// 覆いへ使う。これでライトでも角だけ白い島にならない。
pub fn paint_corner_masks_ambient(
    window: &mut Window,
    b: Bounds<Pixels>,
    r: f32,
    img: &Arc<RenderImage>,
) {
    let Some(bytes) = img.as_bytes(0) else {
        return;
    };
    let size = img.size(0);
    let (iw, ih) = (i32::from(size.width), i32::from(size.height));
    if iw <= 0 || ih <= 0 {
        return;
    }
    let viewport = window.viewport_size();
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    if vw <= 0.0 || vh <= 0.0 {
        return;
    }
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (x1, y1) = (x0 + f32::from(b.size.width), y0 + f32::from(b.size.height));
    let sample = |x: f32, y: f32| {
        // background::layer は窓を 12% だけ外へ広げた 1.24 倍の矩形へ描く。
        let u = ((x + vw * 0.12) / (vw * 1.24) * (iw - 1) as f32).round() as i32;
        let v = ((y + vh * 0.12) / (vh * 1.24) * (ih - 1) as f32).round() as i32;
        let mut acc = [0usize; 3];
        let mut n = 0usize;
        for yy in v - 2..=v + 2 {
            for xx in u - 2..=u + 2 {
                if (0..iw).contains(&xx) && (0..ih).contains(&yy) {
                    let i = (yy as usize * iw as usize + xx as usize) * 4;
                    if i + 3 < bytes.len() {
                        // RenderImage は BGRA。
                        acc[0] += bytes[i + 2] as usize;
                        acc[1] += bytes[i + 1] as usize;
                        acc[2] += bytes[i] as usize;
                        n += 1;
                    }
                }
            }
        }
        if n == 0 {
            return theme::rgba(0, 0, 0, 1.0);
        }
        theme::rgba(
            (acc[0] / n) as u8,
            (acc[1] / n) as u8,
            (acc[2] / n) as u8,
            1.0,
        )
    };
    // 角そのものではなく、覆いが実際に見える帯の中央付近を読む。
    let k = r * 0.28;
    let colors = [
        sample(x0 + k, y0 + k),
        sample(x1 - k, y0 + k),
        sample(x1 - k, y1 - k),
        sample(x0 + k, y1 - k),
    ];
    paint_corner_masks_with(window, b, r, colors);
}

// ---- アイコン（モックの SVG を写したもの。16 などの箱の座標で書く） ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Volume1,
    Volume2,
    Muted,
    Check,
    Minimize,
    Maximize,
    Close,
    Film,
    Sun,
    Moon,
    Minus,
    Plus,
    Sliders,
}

impl Icon {
    /// SVG の viewBox の一辺。
    fn view(self) -> f32 {
        match self {
            Icon::Check => 12.0,
            Icon::Minimize | Icon::Maximize | Icon::Close => 10.0,
            Icon::Film => 28.0,
            Icon::Sliders => 18.0,
            Icon::Sun | Icon::Moon => 16.0,
            _ => 16.0,
        }
    }
}

fn stroke_path(window: &mut Window, width: f32, pts: &[(f32, f32)], color: Hsla) {
    let mut pb = PathBuilder::stroke(px(width));
    for (i, p) in pts.iter().enumerate() {
        let pt = point(px(p.0), px(p.1));
        if i == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn fill_poly(window: &mut Window, pts: &[(f32, f32)], color: Hsla) {
    let mut pb = PathBuilder::fill();
    for (i, p) in pts.iter().enumerate() {
        let pt = point(px(p.0), px(p.1));
        if i == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn stroke_arc(window: &mut Window, width: f32, from: (f32, f32), r: f32, to: (f32, f32), c: Hsla) {
    let mut pb = PathBuilder::stroke(px(width));
    pb.move_to(point(px(from.0), px(from.1)));
    pb.arc_to(
        point(px(r), px(r)),
        px(0.),
        false,
        true,
        point(px(to.0), px(to.1)),
    );
    if let Ok(path) = pb.build() {
        window.paint_path(path, c);
    }
}

/// アイコンを bounds に描く（viewBox を bounds へ拡大）。
pub fn paint_icon(window: &mut Window, b: Bounds<Pixels>, icon: Icon, color: Hsla) {
    let k = f32::from(b.size.width) / icon.view();
    let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let m = |x: f32, y: f32| (ox + x * k, oy + y * k);
    match icon {
        Icon::Play => fill_poly(window, &[m(4.5, 2.5), m(13.5, 8.0), m(4.5, 13.5)], color),
        Icon::Pause => {
            for x in [3.5, 9.5] {
                let (bx, by) = m(x, 2.5);
                window.paint_quad(
                    fill(
                        Bounds::new(point(px(bx), px(by)), size(px(3.0 * k), px(11.0 * k))),
                        color,
                    )
                    .corner_radii(px(k)),
                );
            }
        }
        Icon::Volume1 | Icon::Volume2 | Icon::Muted => {
            fill_poly(
                window,
                &[
                    m(2.0, 6.0),
                    m(4.5, 6.0),
                    m(8.0, 3.0),
                    m(8.0, 13.0),
                    m(4.5, 10.0),
                    m(2.0, 10.0),
                ],
                color,
            );
            let w = 1.5 * k;
            match icon {
                Icon::Muted => {
                    stroke_path(window, w, &[m(11.0, 6.0), m(15.0, 10.0)], color);
                    stroke_path(window, w, &[m(15.0, 6.0), m(11.0, 10.0)], color);
                }
                Icon::Volume1 => stroke_arc(window, w, m(10.5, 6.2), 2.6 * k, m(10.5, 9.8), color),
                Icon::Volume2 => {
                    stroke_arc(window, w, m(10.5, 6.2), 2.6 * k, m(10.5, 9.8), color);
                    stroke_arc(window, w, m(12.6, 4.2), 5.4 * k, m(12.6, 11.8), color);
                }
                _ => {}
            }
        }
        Icon::Check => stroke_path(
            window,
            1.8 * k,
            &[m(2.5, 6.5), m(4.7, 8.7), m(9.5, 3.7)],
            color,
        ),
        Icon::Minimize => stroke_path(window, k, &[m(0.0, 5.0), m(10.0, 5.0)], color),
        Icon::Maximize => {
            let (x, y) = m(0.5, 0.5);
            window.paint_quad(quad(
                Bounds::new(point(px(x), px(y)), size(px(9.0 * k), px(9.0 * k))),
                px(k),
                theme::rgba(0, 0, 0, 0.0),
                px(k),
                color,
                BorderStyle::Solid,
            ));
        }
        Icon::Close => {
            stroke_path(window, k, &[m(0.0, 0.0), m(10.0, 10.0)], color);
            stroke_path(window, k, &[m(10.0, 0.0), m(0.0, 10.0)], color);
        }
        Icon::Minus | Icon::Plus => {
            stroke_path(window, 1.6 * k, &[m(3.0, 8.0), m(13.0, 8.0)], color);
            if matches!(icon, Icon::Plus) {
                stroke_path(window, 1.6 * k, &[m(8.0, 3.0), m(8.0, 13.0)], color);
            }
        }
        Icon::Sliders => {
            for (y, knob) in [(5.0, 11.0), (13.0, 7.0)] {
                let w = 1.5 * k;
                stroke_path(window, w, &[m(2.0, y), m(knob - 2.0, y)], color);
                stroke_path(window, w, &[m(knob + 2.0, y), m(16.0, y)], color);
                let (x, top) = m(knob - 2.5, y - 2.5);
                window.paint_quad(quad(
                    Bounds::new(point(px(x), px(top)), size(px(5.0 * k), px(5.0 * k))),
                    px(2.5 * k),
                    theme::rgba(0, 0, 0, 0.0),
                    px(w),
                    color,
                    BorderStyle::Solid,
                ));
            }
        }
        Icon::Sun => {
            let (cx, cy) = m(8.0, 8.0);
            let r = 3.0 * k;
            let mut pb = PathBuilder::fill();
            for i in 0..=24 {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                let pt = point(px(cx + r * a.cos()), px(cy + r * a.sin()));
                if i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
            for i in 0..8 {
                let a = i as f32 / 8.0 * std::f32::consts::TAU;
                let (x0, y0) = (cx + a.cos() * 4.6 * k, cy + a.sin() * 4.6 * k);
                let (x1, y1) = (cx + a.cos() * 6.6 * k, cy + a.sin() * 6.6 * k);
                stroke_path(window, 1.2 * k, &[(x0, y0), (x1, y1)], color);
            }
        }
        Icon::Moon => {
            // 弧 2 本の三日月（太い外弧から細い内弧へ戻る）。
            let mut pb = PathBuilder::fill();
            let (x0, y0) = m(10.5, 2.0);
            pb.move_to(point(px(x0), px(y0)));
            pb.arc_to(
                point(px(7.0 * k), px(7.0 * k)),
                px(0.),
                false,
                false,
                point(px(m(10.5, 14.0).0), px(m(10.5, 14.0).1)),
            );
            pb.arc_to(
                point(px(5.2 * k), px(5.2 * k)),
                px(0.),
                false,
                true,
                point(px(x0), px(y0)),
            );
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        Icon::Film => {
            let (x, y) = m(3.0, 6.0);
            window.paint_quad(quad(
                Bounds::new(point(px(x), px(y)), size(px(22.0 * k), px(16.0 * k))),
                px(3.0 * k),
                theme::rgba(0, 0, 0, 0.0),
                px(1.5 * k),
                color,
                BorderStyle::Solid,
            ));
            fill_poly(
                window,
                &[m(12.0, 11.0), m(18.0, 14.0), m(12.0, 17.0)],
                color,
            );
        }
    }
}

/// アイコンだけの canvas 要素（一辺 `side` px）。
pub fn icon(icon: Icon, side: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| paint_icon(window, b, icon, color),
    )
    .w(px(side))
    .h(px(side))
    .flex_shrink_0()
}

/// 一覧の開閉のしるし。`k` が 0 で下向き、1 で上向き。
pub fn chevron(k: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let (x, y) = (f32::from(b.origin.x), f32::from(b.origin.y));
            let (side, mid) = (y + 4.5 + 3.5 * k, y + 8.0 - 3.5 * k);
            let pts = [(x + 2.5, side), (x + 6.0, mid), (x + 9.5, side)];
            stroke_path(window, 1.6, &pts, color);
        },
    )
    .size(px(12.))
    .flex_shrink_0()
}

// ---- サムネイル → GPUI の画像 ----

/// BGRA のサムネイルを GPUI の画像にしたものの置き場。
/// 同じ画素列（Arc の指す先）は 1 度だけ画像化する。元の Arc も保持し、
/// 解放後に同じアドレスが再利用されて別画像へ誤認しないようにする。
/// 古いものは GPU の atlas からも外す。
#[derive(Default)]
pub struct ImageCache {
    map: HashMap<usize, (Arc<RenderImage>, Arc<[u8]>)>,
    order: VecDeque<usize>,
    /// atlas から外すもの（次の描画で `drop_image` する）。
    evicted: Vec<Arc<RenderImage>>,
}

const IMAGE_CACHE_MAX: usize = 256;

pub fn to_render_image(t: &ThumbnailImage) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(t.width, t.height, t.bgra.to_vec())?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

impl ImageCache {
    pub fn get(&mut self, t: &ThumbnailImage) -> Option<Arc<RenderImage>> {
        let key = t.bgra.as_ptr() as usize;
        if let Some((img, _source)) = self.map.get(&key) {
            return Some(img.clone());
        }
        let img = to_render_image(t)?;
        self.map.insert(key, (img.clone(), t.bgra.clone()));
        self.order.push_back(key);
        while self.order.len() > IMAGE_CACHE_MAX {
            if let Some(old) = self.order.pop_front()
                && let Some(img) = self.map.remove(&old)
            {
                self.evicted.push(img.0);
            }
        }
        Some(img)
    }

    /// 外した画像を atlas から消す（描画の前に呼ぶ）。
    pub fn flush(&mut self, window: &mut Window) {
        for img in self.evicted.drain(..) {
            let _ = window.drop_image(img);
        }
    }
}

/// 画像を bounds いっぱいに描く（角丸つき）。
pub fn paint_image(window: &mut Window, b: Bounds<Pixels>, radius: f32, img: &Arc<RenderImage>) {
    let _ = window.paint_image(b, b, Corners::all(px(radius)), img.clone(), 0, false);
}
