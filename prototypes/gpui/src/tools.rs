//! 同梱ツール（mpv / ffmpeg / ffprobe / cliptrim CLI）の探索。
//! 本体の `MediaToolLocator` と同じ優先順: %LOCALAPPDATA%\Programs\ClipTrim\tools → PATH。

use std::path::{Path, PathBuf};

fn bundled_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("Programs").join("ClipTrim").join("tools"))
}

fn on_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(exe))
        .find(|candidate| candidate.is_file())
}

fn first_existing(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|p| p.is_file())
}

pub fn mpv() -> Option<PathBuf> {
    let bundled = bundled_root().map(|r| r.join("mpv").join("mpv.exe"));
    first_existing(bundled).or_else(|| on_path("mpv.exe"))
}

pub fn ffmpeg() -> Option<PathBuf> {
    let bundled = bundled_root().map(|r| r.join("ffmpeg").join("bin").join("ffmpeg.exe"));
    first_existing(bundled).or_else(|| on_path("ffmpeg.exe"))
}

/// C# の `cliptrim` CLI。`CLIPTRIM_CLI` → exe の隣の `../cliptrim-cli/cliptrim.exe`
/// （`target/release` から見た `target/cliptrim-cli`）→ PATH。
pub fn cliptrim_cli() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("CLIPTRIM_CLI") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let sibling = exe_dir
        .parent()
        .map(|p: &Path| p.join("cliptrim-cli").join("cliptrim.exe"));
    first_existing(sibling).or_else(|| on_path("cliptrim.exe"))
}
