//! 画面だけの設定（Frost の明暗・ガラス）。Backend 全体の設定ファイル（cliptrim-storage）は
//! C# 版との互換のため変えず、ここへ別に保存する。読めないときは既定へ落ちる（fail-open）。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct UiPrefs {
    /// true = ダーク、false = ライト、None = システム。
    #[serde(default)]
    pub theme_dark: Option<bool>,
    #[serde(default = "default_glass")]
    pub glass: bool,
    /// 保存したクリップのハイライト解析を空き時間に済ませる。
    #[serde(default = "default_true")]
    pub highlight_preanalysis: bool,
}

fn default_glass() -> bool {
    true
}

fn default_true() -> bool {
    true
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme_dark: None,
            glass: true,
            highlight_preanalysis: true,
        }
    }
}

fn path() -> PathBuf {
    let root = std::env::var_os("CLIPTRIM_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("ClipTrim")))
        .unwrap_or_else(|| PathBuf::from("."));
    root.join("ui-settings.json")
}

pub fn load() -> UiPrefs {
    let Ok(text) = std::fs::read_to_string(path()) else {
        return UiPrefs::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save(prefs: UiPrefs) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(text) = serde_json::to_string_pretty(&prefs) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn set_theme_dark(dark: Option<bool>) {
    let mut prefs = load();
    prefs.theme_dark = dark;
    save(prefs);
}

pub fn set_glass(enabled: bool) {
    let mut prefs = load();
    prefs.glass = enabled;
    save(prefs);
}

pub fn set_highlight_preanalysis(enabled: bool) {
    let mut prefs = load();
    prefs.highlight_preanalysis = enabled;
    save(prefs);
}

/// Windows の設定「透明効果」が入っている。読めないときは入っているものとする。
pub fn windows_are_translucent() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("EnableTransparency");
    let (mut value, mut size) = (1u32, 4u32);
    // SAFETY: 名前は NUL 終端、出力は u32 と、その大きさ。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &raw mut size,
        )
    };
    status != 0 || value != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_system_and_use_glass() {
        let p = UiPrefs::default();
        assert_eq!(p.theme_dark, None);
        assert!(p.glass);
        assert!(p.highlight_preanalysis);
    }

    #[test]
    fn json_round_trip() {
        let p = UiPrefs {
            theme_dark: Some(false),
            glass: false,
            highlight_preanalysis: false,
        };
        let s = serde_json::to_string(&p).unwrap();
        let q: UiPrefs = serde_json::from_str(&s).unwrap();
        assert_eq!(q.theme_dark, Some(false));
        assert!(!q.glass);
        assert!(!q.highlight_preanalysis);
    }
}
