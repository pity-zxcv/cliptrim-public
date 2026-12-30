//! Frost の窓の背景。地の色・無彩色の光・映像の霞・ヴィネット・粒子を
//! 低解像度の 1 枚に焼いて敷く。映像フレームが変わったときだけ作り直す。

use std::sync::Arc;

use gpui_kit::*;

use crate::theme::Palette;

const AW: u32 = 128;
const AH: u32 = 72;
const VW: u32 = 64;
const VH: u32 = 36;

#[derive(Default)]
pub struct Ambient {
    img: Option<Arc<RenderImage>>,
    retired: Option<Arc<RenderImage>>,
    key: Option<(u32, u64, bool, bool)>,
}

impl Ambient {
    pub fn flush(&mut self, window: &mut Window) {
        if let Some(img) = self.retired.take() {
            let _ = window.drop_image(img);
        }
    }

    pub fn get(
        &mut self,
        t: f64,
        seed: u32,
        real: Option<(u32, u32, Arc<[u8]>, f64)>,
        pal: &Palette,
        glass: bool,
    ) -> Option<Arc<RenderImage>> {
        // 実映像はフレームの pts、仮想映像は時刻を 1/30 秒単位に丸めたものを鍵にする。
        // 再生中は映像に追従して滑らかに変わり、停止中は鍵が変わらないので作り直さない。
        // シーク後は届いた新しいフレームの pts で必ず一度は作り直される（位置だけを
        // 見ると、シーク直後の古いフレームで焼いたまま更新が止まることがある）。
        let time_key = real.as_ref().map_or(t, |(_, _, _, pts)| *pts);
        let qt = (time_key * 30.0).round().max(0.0) as u64;
        let key = (seed, qt, pal.dark, glass);
        if self.key == Some(key)
            && let Some(img) = &self.img
        {
            return Some(img.clone());
        }
        let video = real
            .map(|(w, h, bgra, _)| downsample_real(w, h, &bgra))
            .unwrap_or_else(|| synthetic_video(t, seed));
        let pixels = bake(&video, pal, glass);
        let raw = image::RgbaImage::from_raw(AW, AH, pixels)?;
        let img = Arc::new(RenderImage::new(vec![image::Frame::new(raw)]));
        if let Some(old) = self.img.replace(img.clone()) {
            self.retired = Some(old);
        }
        self.key = Some(key);
        Some(img)
    }
}

fn hex_rgb(v: u32) -> [f32; 3] {
    [
        ((v >> 16) & 255) as f32,
        ((v >> 8) & 255) as f32,
        (v & 255) as f32,
    ]
}

fn hsla_rgb(c: Hsla) -> [f32; 3] {
    let r = Rgba::from(c);
    [r.r * 255.0, r.g * 255.0, r.b * 255.0]
}

fn lerp(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * k,
        a[1] + (b[1] - a[1]) * k,
        a[2] + (b[2] - a[2]) * k,
    ]
}

struct Rnd(u32);
impl Rnd {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 as f64 / 4294967296.0) as f32
    }
}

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

fn write_bgra(out: &mut [u8], x: usize, y: usize, w: usize, c: [f32; 3], a: u8) {
    let i = (y * w + x) * 4;
    out[i] = c[2].round().clamp(0., 255.) as u8;
    out[i + 1] = c[1].round().clamp(0., 255.) as u8;
    out[i + 2] = c[0].round().clamp(0., 255.) as u8;
    out[i + 3] = a;
}

/// mock の drawFrame を小さく描いたもの（背景の霞用。建物は簡略化している）。
fn synthetic_video(t: f64, seed: u32) -> Vec<u8> {
    let (w, h) = (VW as usize, VH as usize);
    let mut out = vec![0u8; w * h * 4];
    let scene = (t / 22.0).floor() as i64;
    let p = PALETTES[((scene + seed as i64).rem_euclid(PALETTES.len() as i64)) as usize];
    let sky0 = hex_rgb(p.0[0]);
    let sky1 = hex_rgb(p.0[1]);
    let earth = hex_rgb(p.1);
    let front = hex_rgb(p.2);
    let cx = w as f32 * (0.66 + (t * 1.7).sin() as f32 * 0.01);
    let cy = h as f32 * (0.78 + (t * 2.3).cos() as f32 * 0.01);
    let mut br = Rnd((scene as u32)
        .wrapping_mul(7)
        .wrapping_add(seed)
        .wrapping_add(3));
    let mut blocks = Vec::new();
    for _ in 0..7 {
        blocks.push((
            (br.next() * 1.2 - 0.1) * w as f32,
            (0.12 + br.next() * 0.2) * w as f32,
            (0.18 + br.next() * 0.34) * h as f32,
        ));
    }
    for y in 0..h {
        for x in 0..w {
            let (xf, yf) = (x as f32, y as f32);
            let mut c = lerp(sky0, sky1, (yf / (h as f32 * 0.62)).clamp(0.0, 1.0));
            if yf >= h as f32 * 0.6 {
                c = lerp(
                    earth,
                    [earth[0] * 0.55, earth[1] * 0.55, earth[2] * 0.55],
                    (yf / h as f32 - 0.6) / 0.4,
                );
            }
            for (bx, bw, bh) in &blocks {
                if xf >= *bx && xf < bx + bw && yf >= h as f32 * 0.62 - bh && yf < h as f32 * 0.62 {
                    c = [earth[0] * 0.9, earth[1] * 0.9, earth[2] * 0.9];
                }
            }
            let dx = (xf - cx) / (w as f32 * 0.16);
            let dy = (yf - cy) / (h as f32 * 0.12);
            if dx * dx + dy * dy <= 1.0 {
                c = front;
            }
            write_bgra(&mut out, x, y, w, c, 255);
        }
    }
    out
}

fn downsample_real(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; (VW * VH * 4) as usize];
    if w == 0 || h == 0 {
        return out;
    }
    for y in 0..VH as usize {
        for x in 0..VW as usize {
            let sx = ((x + 1) * w as usize / (VW as usize + 1)).min(w as usize - 1);
            let sy = ((y + 1) * h as usize / (VH as usize + 1)).min(h as usize - 1);
            let si = (sy * w as usize + sx) * 4;
            let di = (y * VW as usize + x) * 4;
            if si + 3 < bgra.len() {
                out[di..di + 4].copy_from_slice(&bgra[si..si + 4]);
            }
        }
    }
    out
}

fn read_bgra(img: &[u8], x: usize, y: usize) -> [f32; 3] {
    let i = (y * VW as usize + x) * 4;
    [
        img.get(i + 2).copied().unwrap_or(0) as f32,
        img.get(i + 1).copied().unwrap_or(0) as f32,
        img.get(i).copied().unwrap_or(0) as f32,
    ]
}

/// VW×VH の映像を半径 5 の箱型ブラーでぼかす。分離して滑走窓で数えるので
/// 1 画素あたり定数時間。端では境界内の件数で割り直す。
/// 焼き付け側が出力画素ごとに 11×11 を読み直すと映像 1 枚あたり百万回の
/// 読み出しになり、フレーム単位の作り直しに間に合わないため先にぼかす。
fn blur_video(video: &[u8]) -> Vec<[f32; 3]> {
    let (w, h) = (VW as usize, VH as usize);
    const R: i32 = 5;
    let mut tmp = vec![[0.0f32; 3]; w * h];
    let mut out = vec![[0.0f32; 3]; w * h];
    for y in 0..h {
        let mut acc = [0.0f32; 3];
        let mut n = 0.0f32;
        for xi in -R..=R {
            if (0..w as i32).contains(&xi) {
                let c = read_bgra(video, xi as usize, y);
                acc[0] += c[0];
                acc[1] += c[1];
                acc[2] += c[2];
                n += 1.0;
            }
        }
        for x in 0..w {
            let inv = if n > 0.0 { 1.0 / n } else { 0.0 };
            tmp[y * w + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
            let add = x as i32 + 1 + R;
            let sub = x as i32 - R;
            if add < w as i32 {
                let c = read_bgra(video, add as usize, y);
                acc[0] += c[0];
                acc[1] += c[1];
                acc[2] += c[2];
                n += 1.0;
            }
            if sub >= 0 {
                let c = read_bgra(video, sub as usize, y);
                acc[0] -= c[0];
                acc[1] -= c[1];
                acc[2] -= c[2];
                n -= 1.0;
            }
        }
    }
    for x in 0..w {
        let mut acc = [0.0f32; 3];
        let mut n = 0.0f32;
        for yi in -R..=R {
            if (0..h as i32).contains(&yi) {
                let c = tmp[yi as usize * w + x];
                acc[0] += c[0];
                acc[1] += c[1];
                acc[2] += c[2];
                n += 1.0;
            }
        }
        for y in 0..h {
            let inv = if n > 0.0 { 1.0 / n } else { 0.0 };
            out[y * w + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
            let add = y as i32 + 1 + R;
            let sub = y as i32 - R;
            if add < h as i32 {
                let c = tmp[add as usize * w + x];
                acc[0] += c[0];
                acc[1] += c[1];
                acc[2] += c[2];
                n += 1.0;
            }
            if sub >= 0 {
                let c = tmp[sub as usize * w + x];
                acc[0] -= c[0];
                acc[1] -= c[1];
                acc[2] -= c[2];
                n -= 1.0;
            }
        }
    }
    out
}

fn bake(video: &[u8], p: &Palette, glass: bool) -> Vec<u8> {
    let mut out = vec![0u8; (AW * AH * 4) as usize];
    let bg = hsla_rgb(p.bg);
    let orb_a = hsla_rgb(p.orb_a);
    let orb_b = hsla_rgb(p.orb_b);
    let aa = Rgba::from(p.orb_a).a;
    let ab = Rgba::from(p.orb_b).a;
    let amb = if glass { p.amb_opacity } else { 0.12 };
    let blurred = blur_video(video);
    let mut grain_seed = 0x9e3779b9u32;
    for y in 0..AH as usize {
        for x in 0..AW as usize {
            let u = (x as f32 + 0.5) / AW as f32;
            let v = (y as f32 + 0.5) / AH as f32;
            let mut c = bg;
            for (cx, cy, rx, orb, alpha) in [
                (0.78f32, 0.18f32, 0.34f32, orb_a, aa),
                (0.12f32, 0.92f32, 0.28f32, orb_b, ab),
            ] {
                let dx = (u - cx) / rx;
                let dy = (v - cy) / (rx * 0.82);
                let d = (dx * dx + dy * dy).sqrt();
                c = lerp(c, orb, (1.0 - d / 0.7).clamp(0.0, 1.0) * alpha);
            }
            // 霞は窓より 1.24 倍広く敷く（mock の inset: -12%）。範囲外は端の
            // 画素に吸着する。ぼかし済みなので隣との差は滑らかで、吸着は見えない。
            let sx = ((u * 1.24 - 0.12) * VW as f32)
                .round()
                .clamp(0.0, VW as f32 - 1.0) as usize;
            let sy = ((v * 1.24 - 0.12) * VH as f32)
                .round()
                .clamp(0.0, VH as f32 - 1.0) as usize;
            let mut acc = blurred[sy * VW as usize + sx];
            let mean = acc[0] * 0.2126 + acc[1] * 0.7152 + acc[2] * 0.0722;
            for ch in &mut acc {
                *ch = (mean + (*ch - mean) * 1.5).clamp(0., 255.);
            }
            c = lerp(c, acc, amb);
            let dx = (u - 0.5) / 0.6;
            let dy = (v - 0.4) / 0.45;
            let d = (dx * dx + dy * dy).sqrt();
            let k = ((d - 0.40) / 0.60).clamp(0.0, 1.0);
            let vc = if p.dark { [0.0; 3] } else { [255.0; 3] };
            c = lerp(c, vc, k * if p.dark { 0.35 } else { 0.40 });
            grain_seed ^= grain_seed << 13;
            grain_seed ^= grain_seed >> 17;
            grain_seed ^= grain_seed << 5;
            let g = ((grain_seed & 0xff) as f32 / 255.0 - 0.5) * 255.0 * p.grain_opacity * 0.45;
            c = [c[0] + g, c[1] + g, c[2] + g];
            write_bgra(&mut out, x, y, AW as usize, c, 255);
        }
    }
    out
}

/// 背景画像を窓より少し大きく敷く canvas。
pub fn layer(img: Option<Arc<RenderImage>>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            if let Some(img) = &img {
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                let bb = Bounds::new(
                    point(b.origin.x - px(w * 0.12), b.origin.y - px(h * 0.12)),
                    size(px(w * 1.24), px(h * 1.24)),
                );
                let _ = window.paint_image(bb, bb, Corners::default(), img.clone(), 0, false);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
