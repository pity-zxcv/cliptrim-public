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

/// 画面の配色。モックの `:root` と `:root[data-theme="light"]`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    // グラファイトの段
    pub deep: Hsla,
    pub window: Hsla,
    pub sidebar: Hsla,
    pub elevated: Hsla,
    pub fill: Hsla,
    pub fill_2: Hsla,
    pub fill_3: Hsla,
    pub separator: Hsla,
    // 文字は 3 役だけ
    pub label: Hsla,
    pub label_2: Hsla,
    pub label_3: Hsla,
    pub primary_bg: Hsla,
    pub primary_hover: Hsla,
    pub primary_fg: Hsla,
    pub trim: Hsla,
    pub trim_fg: Hsla,
    pub trim_text: Hsla,
    pub red: Hsla,
    pub green: Hsla,
    pub dim: Hsla,
    pub wave: Hsla,
    pub wave_in: Hsla,
    /// `--float` の 1px 線（ダークは線だけ、ライトは線 + 影）。
    pub float_line: Hsla,
    /// `--float` の影（ライトのみ。ダークは透明）。
    pub float_shadow: Hsla,
    // 以下はモックの CSS に直書きされている色（トークン化して名前を付けた）
    /// 映像の下地（`.video { background: #000 }`）。
    pub video_bg: Hsla,
    /// 閉じるボタンのホバー（`#c42b1c`）。
    pub close_hover: Hsla,
    /// 色の上の文字（危険ボタン・通知の印・範囲番号。`#fff`）。
    pub on_color: Hsla,
    /// 選んでいない範囲の枠（`rgba(255,255,255,.72)` / ライト `rgba(23,23,23,.6)`）。
    pub ring_other: Hsla,
    /// 端のつまみの溝（`rgba(0,0,0,.5)`）。
    pub grip: Hsla,
    /// 再生位置の縁（`rgba(0,0,0,.35)`）。
    pub playhead_ring: Hsla,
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
        Self {
            dark: true,
            deep: hex(0x0f0f10),
            window: hex(0x141415),
            sidebar: hex(0x19191b),
            elevated: hex(0x232325),
            fill: rgba(255, 255, 255, 0.05),
            fill_2: rgba(255, 255, 255, 0.08),
            fill_3: rgba(255, 255, 255, 0.12),
            separator: rgba(237, 237, 237, 0.08),
            label: hex(0xededed),
            label_2: hex(0xa1a1a6),
            label_3: hex(0x85858b),
            primary_bg: hex(0xededed),
            primary_hover: hex(0xd9d9dc),
            primary_fg: hex(0x141415),
            trim: hex(0xffd60a),
            trim_fg: hex(0x1a1400),
            trim_text: hex(0xffd60a),
            red: hex(0xe5484d),
            green: hex(0x4cc38a),
            dim: rgba(0, 0, 0, 0.62),
            wave: rgba(237, 237, 237, 0.18),
            wave_in: rgba(237, 237, 237, 0.78),
            float_line: rgba(237, 237, 237, 0.1),
            float_shadow: rgba(0, 0, 0, 0.0),
            video_bg: hex(0x000000),
            close_hover: hex(0xc42b1c),
            on_color: hex(0xffffff),
            ring_other: rgba(255, 255, 255, 0.72),
            grip: rgba(0, 0, 0, 0.5),
            playhead_ring: rgba(0, 0, 0, 0.35),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            deep: hex(0xf4f4f5),
            window: hex(0xfafafa),
            sidebar: hex(0xffffff),
            elevated: hex(0xffffff),
            fill: rgba(0, 0, 0, 0.035),
            fill_2: rgba(0, 0, 0, 0.06),
            fill_3: rgba(0, 0, 0, 0.09),
            separator: rgba(23, 23, 23, 0.08),
            label: hex(0x171717),
            label_2: hex(0x525252),
            label_3: hex(0x737373),
            primary_bg: hex(0x171717),
            primary_hover: hex(0x2e2e2e),
            primary_fg: hex(0xffffff),
            trim: hex(0xf2b705),
            trim_fg: hex(0x1a1400),
            trim_text: hex(0xa16207),
            red: hex(0xdc2626),
            green: hex(0x16a34a),
            dim: rgba(250, 250, 250, 0.66),
            wave: rgba(23, 23, 23, 0.18),
            wave_in: rgba(23, 23, 23, 0.72),
            float_line: rgba(23, 23, 23, 0.06),
            float_shadow: rgba(0, 0, 0, 0.06),
            video_bg: hex(0x000000),
            close_hover: hex(0xc42b1c),
            on_color: hex(0xffffff),
            ring_other: rgba(23, 23, 23, 0.6),
            grip: rgba(0, 0, 0, 0.5),
            playhead_ring: rgba(0, 0, 0, 0.35),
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
        theme.radius_lg = R12;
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
