//! デザイントークン（design/mock/index.html v3 の CSS 変数をそのまま写したもの）。
//!
//! - 色は [`Palette`] のフィールドだけを使う。フィールド名は CSS 変数名と同じ
//!   （`--label-2` → `label_2`）。ダーク / ライトで同じ名前を持つ
//! - 余白・角丸・高さは 4 の倍数（モックどおり、小さな部品の 2・6・10 だけ例外）
//! - 文字は 12/13/14/16/20、ウェイトは 400/500
//! - 動きは cubic-bezier(.22,1,.36,1)、150ms（色・面）/ 180ms（浮く部品）
//! - ダークは影を使わない（面の段差と 1px の線）。ライトの浮く部品だけ薄い影
//!
//! GPUI に依存するのは色の型（`Hsla`）だけ。描画しない試験からも使える。

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, FontWeight, Hsla, Pixels, Rgba, WindowAppearance, px};

/// 画面の配色。frost-v2.html の `.mock` / `.mock[data-theme="light"]` の CSS 変数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    // Frost の CSS 変数（`--glass-2` → `glass_2`）
    pub bg: Hsla,
    pub amb_opacity: f32,
    pub glass: Hsla,
    pub glass_2: Hsla,
    pub glass_hi: Hsla,
    pub inv: Hsla,
    pub inv_fg: Hsla,
    pub orb_a: Hsla,
    pub orb_b: Hsla,
    pub glass_line: Hsla,
    pub fill: Hsla,
    pub fill_2: Hsla,
    pub fill_3: Hsla,
    pub sep: Hsla,
    pub label: Hsla,
    pub label_2: Hsla,
    pub label_3: Hsla,
    pub primary_bg: Hsla,
    pub primary_fg: Hsla,
    pub primary_hover: Hsla,
    pub trim: Hsla,
    pub trim_text: Hsla,
    pub green: Hsla,
    pub red: Hsla,
    pub dim: Hsla,
    pub wave: Hsla,
    pub wave_in: Hsla,
    pub grain_opacity: f32,
    // グラデーション・影など CSS 変数 1 つに写せないもの
    pub trim_fg: Hsla,
    /// ガラス面の下影（`.glass` の `0 12px 32px`）。
    pub panel_shadow: Hsla,
    /// 浮く部品の影（`--float`）。
    pub float_shadow: Hsla,
    /// `--float` / `--frame` の 1px 線。
    pub float_line: Hsla,
    /// 映像の下地（`.video { background: #000 }`）。
    pub video_bg: Hsla,
    /// 閉じるボタンのホバー（`#c42b1c`）。
    pub close_hover: Hsla,
    /// 色の上の文字（`#fff`）。
    pub on_color: Hsla,
    /// 選んでいない範囲の枠。
    pub ring_other: Hsla,
    /// 端のつまみの溝（`rgba(0,0,0,.5)`）。
    pub grip: Hsla,
    /// 再生位置の縁（ガラス面の色）。
    pub playhead_ring: Hsla,
    // 旧モック v3 の名前。残っている参照を Frost の対応トークンへ橋渡しする。
    pub window: Hsla,
    pub sidebar: Hsla,
    pub elevated: Hsla,
    pub separator: Hsla,
}

/// `#rrggbb`。
pub fn hex(v: u32) -> Hsla {
    Rgba {
        r: ((v >> 16) & 0xff) as f32 / 255.0,
        g: ((v >> 8) & 0xff) as f32 / 255.0,
        b: (v & 0xff) as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

/// `rgba(r,g,b,a)`。
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
    .into()
}

impl Palette {
    pub fn dark() -> Self {
        let bg = hex(0x08080a);
        let glass = rgba(24, 24, 27, 0.52);
        let glass_2 = rgba(40, 40, 44, 0.62);
        let sep = rgba(255, 255, 255, 0.07);
        Self {
            dark: true,
            bg,
            amb_opacity: 0.75,
            glass,
            glass_2,
            glass_hi: rgba(255, 255, 255, 0.16),
            inv: hex(0xf5f5f7),
            inv_fg: hex(0x0a0a0b),
            orb_a: rgba(255, 255, 255, 0.10),
            orb_b: rgba(255, 255, 255, 0.05),
            glass_line: rgba(255, 255, 255, 0.08),
            fill: rgba(255, 255, 255, 0.05),
            fill_2: rgba(255, 255, 255, 0.09),
            fill_3: rgba(255, 255, 255, 0.14),
            sep,
            label: hex(0xf5f5f7),
            label_2: rgba(245, 245, 247, 0.64),
            label_3: rgba(245, 245, 247, 0.42),
            primary_bg: hex(0xf5f5f7),
            primary_fg: hex(0x0a0a0b),
            primary_hover: hex(0xffffff),
            trim: hex(0xffd60a),
            trim_text: hex(0xffd60a),
            green: hex(0x4cc38a),
            red: hex(0xff5f57),
            dim: rgba(0, 0, 0, 0.5),
            wave: rgba(255, 255, 255, 0.18),
            wave_in: rgba(255, 255, 255, 0.82),
            grain_opacity: 0.06,
            trim_fg: hex(0x1a1400),
            panel_shadow: rgba(0, 0, 0, 0.10),
            float_shadow: rgba(0, 0, 0, 0.45),
            float_line: rgba(255, 255, 255, 0.08),
            video_bg: hex(0x000000),
            close_hover: hex(0xc42b1c),
            on_color: hex(0xffffff),
            ring_other: rgba(255, 255, 255, 0.72),
            grip: rgba(0, 0, 0, 0.5),
            playhead_ring: glass_2,
            window: bg,
            sidebar: glass,
            elevated: glass_2,
            separator: sep,
        }
    }

    pub fn light() -> Self {
        let bg = hex(0xe7e7ea);
        let glass = rgba(255, 255, 255, 0.52);
        let glass_2 = rgba(255, 255, 255, 0.78);
        let sep = rgba(0, 0, 0, 0.07);
        Self {
            dark: false,
            bg,
            amb_opacity: 0.38,
            glass,
            glass_2,
            glass_hi: rgba(255, 255, 255, 0.95),
            inv: hex(0x0b0b0c),
            inv_fg: hex(0xffffff),
            orb_a: rgba(255, 255, 255, 0.9),
            orb_b: rgba(255, 255, 255, 0.6),
            glass_line: rgba(0, 0, 0, 0.06),
            fill: rgba(0, 0, 0, 0.035),
            fill_2: rgba(0, 0, 0, 0.06),
            fill_3: rgba(0, 0, 0, 0.1),
            sep,
            label: hex(0x0b0b0c),
            label_2: rgba(11, 11, 12, 0.6),
            label_3: rgba(11, 11, 12, 0.42),
            primary_bg: hex(0x0b0b0c),
            primary_fg: hex(0xffffff),
            primary_hover: hex(0x26262a),
            trim: hex(0xf5b800),
            trim_text: hex(0x9a6700),
            green: hex(0x16a34a),
            red: hex(0xe5484d),
            dim: rgba(255, 255, 255, 0.55),
            wave: rgba(0, 0, 0, 0.16),
            wave_in: rgba(0, 0, 0, 0.72),
            grain_opacity: 0.045,
            trim_fg: hex(0x1a1400),
            panel_shadow: rgba(0, 0, 0, 0.10),
            float_shadow: rgba(0, 0, 0, 0.12),
            float_line: rgba(0, 0, 0, 0.06),
            video_bg: hex(0x000000),
            close_hover: hex(0xc42b1c),
            on_color: hex(0xffffff),
            ring_other: rgba(23, 23, 23, 0.6),
            grip: rgba(0, 0, 0, 0.5),
            playhead_ring: glass_2,
            window: bg,
            sidebar: glass,
            elevated: glass_2,
            separator: sep,
        }
    }

    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }
}
/// 2 色の線形補間（ホバーの色の移り変わり）。
pub fn mix(a: Hsla, b: Hsla, k: f32) -> Hsla {
    let k = k.clamp(0.0, 1.0);
    if k <= 0.0 {
        return a;
    }
    if k >= 1.0 {
        return b;
    }
    let (ra, rb) = (Rgba::from(a), Rgba::from(b));
    Rgba {
        r: ra.r + (rb.r - ra.r) * k,
        g: ra.g + (rb.g - ra.g) * k,
        b: ra.b + (rb.b - ra.b) * k,
        a: ra.a + (rb.a - ra.a) * k,
    }
    .into()
}

/// 不透明な下地 `under` の上に半透明の `over` を重ねた色（角の覆いに使う）。
pub fn over(under: Hsla, over: Hsla) -> Hsla {
    let (u, o) = (Rgba::from(under), Rgba::from(over));
    Rgba {
        r: u.r + (o.r - u.r) * o.a,
        g: u.g + (o.g - u.g) * o.a,
        b: u.b + (o.b - u.b) * o.a,
        a: 1.0,
    }
    .into()
}

/// 透明度を掛ける（無効なボタンの .4 など）。
pub fn alpha(c: Hsla, k: f32) -> Hsla {
    Hsla { a: c.a * k, ..c }
}

// ---- 文字 ----
pub const T12: Pixels = px(12.);
pub const T13: Pixels = px(13.);
pub const T14: Pixels = px(14.);
pub const T16: Pixels = px(16.);
pub const T20: Pixels = px(20.);
pub const T48: Pixels = px(48.);
pub const W300: FontWeight = FontWeight::LIGHT;
pub const W400: FontWeight = FontWeight::NORMAL;
pub const W500: FontWeight = FontWeight::MEDIUM;
pub const FONT: &str = "Segoe UI Variable Text";
pub const FONT_DISPLAY: &str = "Segoe UI Variable Display";
pub const MONO: &str = "Cascadia Mono";

// ---- 角丸 ----
pub const R2: Pixels = px(2.);
pub const R4: Pixels = px(4.);
pub const R6: Pixels = px(6.);
pub const R8: Pixels = px(8.);
pub const R10: Pixels = px(10.);
pub const R12: Pixels = px(12.);
pub const R16: Pixels = px(16.);
pub const R20: Pixels = px(20.);

// ---- 動き ----
/// 色・面の変化（`--t-fast`）。
pub const T_FAST_MS: f64 = 150.0;
/// 浮く部品の出入り（`--t-pop`）。
pub const T_POP_MS: f64 = 180.0;

/// `cubic-bezier(.22,1,.36,1)`（`--ease`）。x（時間 0..1）から y（進み 0..1）を返す。
pub fn ease(x: f64) -> f64 {
    cubic_bezier(0.22, 1.0, 0.36, 1.0, x)
}

/// CSS の cubic-bezier と同じ曲線。x について Newton 法 → 二分法で解く。
pub fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let bez = |a1: f64, a2: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * t * a1 + 3.0 * u * t * t * a2 + t * t * t
    };
    let dbez = |a1: f64, a2: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * a1 + 6.0 * u * t * (a2 - a1) + 3.0 * t * t * (1.0 - a2)
    };
    let mut t = x;
    for _ in 0..8 {
        let err = bez(x1, x2, t) - x;
        if err.abs() < 1e-7 {
            return bez(y1, y2, t);
        }
        let d = dbez(x1, x2, t);
        if d.abs() < 1e-6 {
            break;
        }
        t -= err / d;
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    t = x;
    for _ in 0..40 {
        let v = bez(x1, x2, t);
        if (v - x).abs() < 1e-7 {
            break;
        }
        if v < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.0;
    }
    bez(y1, y2, t)
}

/// gpui-component の部品（スクロールバー等）の色を、いまの配色へ寄せる。
pub fn apply(pal: &Palette, cx: &mut App) {
    let mode = if pal.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    let pal = *pal;
    Theme::update(cx, move |theme: &mut Theme| {
        theme.shadow = false;
        theme.radius = R8;
        theme.radius_lg = R20;
        theme.font_size = T13;
        theme.mono_font_size = T12;
        theme.font_family = FONT.into();
        theme.mono_font_family = MONO.into();
        let c = &mut theme.colors;
        c.background = pal.window;
        c.foreground = pal.label;
        c.muted = pal.fill_2;
        c.muted_foreground = pal.label_2;
        c.border = pal.separator;
        c.scrollbar = rgba(0, 0, 0, 0.0);
        c.scrollbar_thumb = pal.fill_3;
        c.scrollbar_thumb_hover = pal.fill_3;
        c.popover = pal.elevated;
        c.popover_foreground = pal.label;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_matches_css_endpoints_and_is_monotonic() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        let mut prev = 0.0;
        for i in 1..=100 {
            let y = ease(i as f64 / 100.0);
            assert!(y >= prev - 1e-9, "単調でない: {i}");
            prev = y;
        }
        // 立ち上がりが速い（ease-out 系）。x=.25 で 7 割以上進む。
        assert!(ease(0.25) > 0.7, "{}", ease(0.25));
    }

    #[test]
    fn linear_bezier_is_identity() {
        for i in 0..=10 {
            let x = i as f64 / 10.0;
            assert!((cubic_bezier(0.0, 0.0, 1.0, 1.0, x) - x).abs() < 1e-5);
        }
    }

    #[test]
    fn palettes_share_token_names_and_differ() {
        let (d, l) = (Palette::dark(), Palette::light());
        assert!(d.dark && !l.dark);
        assert_ne!(d.window, l.window);
        assert_ne!(d.trim_text, l.trim_text);
        // 黄色のしるしはどちらも trim。
        assert!(Rgba::from(d.trim).r > 0.9 && Rgba::from(l.trim).r > 0.9);
    }

    #[test]
    fn over_blends_alpha() {
        let c = over(hex(0x000000), rgba(255, 255, 255, 0.5));
        let r = Rgba::from(c);
        assert!((r.r - 0.5).abs() < 0.01 && r.a == 1.0);
    }
}
