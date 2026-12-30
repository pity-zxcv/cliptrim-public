//! パス操作の .NET 互換ヘルパ。

use std::path::{Path, PathBuf};

/// C# `Path.GetFullPath` 相当の正規化（ファイルシステムへは触れない）。
/// Windows では `GetFullPathNameW` を呼ぶ `std::path::absolute` と同じ結果になる。
pub fn full_path(path: impl AsRef<Path>) -> PathBuf {
    std::path::absolute(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf())
}

/// フルパスを文字列で返す。
pub fn full_path_string(path: impl AsRef<Path>) -> String {
    full_path(path).to_string_lossy().into_owned()
}

/// C# `Path.GetFileName` 相当。
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// C# `Path.GetFileNameWithoutExtension` 相当。
pub fn file_name_without_extension(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// C# `Path.GetExtension` 相当（ドット付き。無ければ空）。
pub fn extension(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default()
}

/// C# `Path.GetDirectoryName` 相当。ルートや末尾区切りも .NET と同じく親を返す。
pub fn directory_name(path: &Path) -> Option<String> {
    path.parent().map(|p| p.to_string_lossy().into_owned())
}

/// `Guid.NewGuid().ToString("N")`（ハイフン無し小文字 32 桁）。
pub fn guid_n() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `Guid.NewGuid().ToString("D")`（ハイフン付き小文字）。
pub fn guid_d() -> String {
    uuid::Uuid::new_v4().hyphenated().to_string()
}

/// ファイル名として使えない文字を `_` に置き換える（C# `SanitizeFileName`）。
/// `Path.GetInvalidFileNameChars()` = `" < > | : * ? \ /` に制御文字（0x00–0x1F）を加えた集合。
/// 前後の空白と末尾の `.` を落とし、空になるときは "clip" を返す。
pub fn sanitize_file_name(name: &str) -> String {
    fn is_invalid(c: char) -> bool {
        matches!(c, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/') || (c as u32) < 0x20
    }

    let trimmed = name.trim();
    if trimmed.is_empty() {
        return "clip".to_string();
    }
    let sanitized: String = trimmed
        .chars()
        .map(|c| if is_invalid(c) { '_' } else { c })
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .to_string();
    if sanitized.is_empty() {
        "clip".to_string()
    } else {
        sanitized
    }
}

/// .NET `string.Equals(a, b, OrdinalIgnoreCase)`。
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}
