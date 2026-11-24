//! 試作のデザイントークン（WinUI 版の CT.* に相当）。
//!
//! 規則: 余白・角丸・高さは 4 の倍数 / 文字は 12・13・14・16、ウェイト 400・500 /
//! アクセントは 3 箇所だけ（主ボタン・再生位置・選択中クリップ）/ ダークは影なし、
//! 面の段差と 1px のハーフラインで分ける / 映像だけが色を持つ。

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, FontWeight, Hsla, Pixels, Rgba, px, rgb, rgba};

// 面（暗い順）
pub fn bg_stage() -> Rgba {
    rgb(0x060607)
}
pub fn bg_app() -> Rgba {
    rgb(0x0E0F11)
}
pub fn bg_panel() -> Rgba {
    rgb(0x131417)
}
pub fn bg_raised() -> Rgba {
    rgb(0x1A1B1F)
}
pub fn bg_hover() -> Rgba {
    rgb(0x202227)
}
pub fn bg_active() -> Rgba {
    rgb(0x26282E)
}

pub fn transparent() -> Rgba {
    rgba(0x00000000)
}

// 線
pub fn line() -> Rgba {
    rgba(0xFFFFFF14)
}
pub fn line_strong() -> Rgba {
    rgba(0xFFFFFF24)
}

// 文字
pub fn text_1() -> Rgba {
    rgb(0xE8E9EC)
}
pub fn text_2() -> Rgba {
    rgb(0xA3A6AE)
}
pub fn text_3() -> Rgba {
    rgb(0x6E727C)
}

// アクセント（琥珀）。主ボタン・再生位置・選択中クリップだけに使う
pub fn accent() -> Rgba {
    rgb(0xF0A73C)
}
pub fn accent_fg() -> Rgba {
    rgb(0x1A1206)
}
pub fn accent_soft() -> Rgba {
    rgba(0xF0A73C2E)
}
pub fn accent_band() -> Rgba {
    rgba(0xF0A73C12)
}

// タイムラインの中立色
pub fn clip_fill() -> Rgba {
    rgba(0xFFFFFF14)
}
pub fn clip_border() -> Rgba {
    rgba(0xFFFFFF33)
}
pub fn wave() -> Rgba {
    rgb(0x3C4048)
}
pub fn wave_in_clip() -> Rgba {
    rgb(0x8C919B)
}
pub fn tick() -> Rgba {
    rgba(0xFFFFFF2E)
}

// 文字サイズ
pub const T12: Pixels = px(12.);
pub const T13: Pixels = px(13.);
pub const T14: Pixels = px(14.);
pub const T16: Pixels = px(16.);
pub const W400: FontWeight = FontWeight::NORMAL;
pub const W500: FontWeight = FontWeight::MEDIUM;

// 角丸
pub const R4: Pixels = px(4.);
pub const R8: Pixels = px(8.);

pub fn hsla(c: Rgba) -> Hsla {
    c.into()
}

/// gpui-component のダークテーマを、上のトークンへ寄せる。
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    // colors を書き換えると Theme::update が tokens（ボタン等が読む）へ反映する
    Theme::update(cx, edit);
}

fn edit(theme: &mut Theme) {
    theme.shadow = false;
    theme.radius = R4;
    theme.radius_lg = R8;
    theme.font_size = T13;
    theme.mono_font_size = T13;

    let c = &mut theme.colors;
    c.background = hsla(bg_app());
    c.foreground = hsla(text_1());
    c.muted = hsla(bg_raised());
    c.muted_foreground = hsla(text_2());
    c.border = hsla(line());
    c.input = hsla(line_strong());
    c.ring = hsla(line_strong());
    c.title_bar = hsla(bg_app());
    c.title_bar_border = hsla(line());
    c.popover = hsla(bg_raised());
    c.popover_foreground = hsla(text_1());
    c.accent = hsla(bg_hover());
    c.accent_foreground = hsla(text_1());
    c.list = hsla(bg_panel());
    c.list_hover = hsla(bg_hover());
    c.list_active = hsla(bg_active());
    c.list_active_border = hsla(accent());
    c.scrollbar = hsla(rgba(0x00000000));
    c.scrollbar_thumb = hsla(line_strong());
    c.scrollbar_thumb_hover = hsla(text_3());
    c.selection = hsla(rgba(0xF0A73C40));
    c.caret = hsla(text_1());

    c.primary = hsla(accent());
    c.primary_hover = hsla(rgb(0xF4B455));
    c.primary_active = hsla(rgb(0xE29A2F));
    c.primary_foreground = hsla(accent_fg());
    c.button_primary = hsla(accent());
    c.button_primary_hover = hsla(rgb(0xF4B455));
    c.button_primary_active = hsla(rgb(0xE29A2F));
    c.button_primary_foreground = hsla(accent_fg());

    c.secondary = hsla(bg_raised());
    c.secondary_hover = hsla(bg_hover());
    c.secondary_active = hsla(bg_active());
    c.secondary_foreground = hsla(text_1());
    c.button = hsla(bg_raised());
    c.button_hover = hsla(bg_hover());
    c.button_active = hsla(bg_active());
    c.button_foreground = hsla(text_1());
    c.button_secondary = hsla(bg_raised());
    c.button_secondary_hover = hsla(bg_hover());
    c.button_secondary_active = hsla(bg_active());
    c.button_secondary_foreground = hsla(text_1());
}
