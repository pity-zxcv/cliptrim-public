//! 保存名の規則（C# `ClipNaming`、ui-spec §6）。`元の名前_clip01.mp4`、
//! 名前付きは `元の名前_名前.mp4`。既存名は上書きせず一意な連番を付ける。
//!
//! Windows のファイル名制約に従う:
//! - `< > : " / \ | ? *` と制御文字（U+0000〜U+001F、U+007F）は使えない。
//! - 予約名（CON、PRN、AUX、NUL、COM1〜COM9、LPT1〜LPT9、CONIN$、CONOUT$）は
//!   拡張子の有無に関係なく使えない。
//! - 名前の末尾に '.' や空白は置けない。
//! - 1つの名前は最大255文字（`MAX_FILE_NAME_LENGTH`）。クリップ名は最大100文字。
//! - 比較は大文字小文字を区別しない（Windows の既定）。
//!
//! C# の `string.Length`（UTF-16 コードユニット数）に合わせ、長さは UTF-16 単位で数える。

use std::collections::HashSet;

pub const DEFAULT_EXTENSION: &str = ".mp4";

/// クリップ名（保存名に足す部分）の最大文字数（UTF-16 単位）。
pub const MAX_CLIP_NAME_LENGTH: usize = 100;

/// ファイル名1つ分の最大文字数（Windows の上限。UTF-16 単位）。
pub const MAX_FILE_NAME_LENGTH: usize = 255;

/// 連番を探す上限。これを超える衝突は異常として panic にする。
const MAX_UNIQUE_ATTEMPTS: u32 = 10000;

const INVALID_FILE_NAME_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CONIN$",
    "CONOUT$",
];

pub struct ClipNaming;

impl ClipNaming {
    /// そのままでは保存名に使えない文字を `_` へ置き換え、前後の空白と末尾の '.' を
    /// 落とす。予約名は先頭に `_` を付けて回避する。長すぎる場合は切り詰める。
    /// 結果が空なら「名前なし」を意味する空文字を返す（呼び出し側は clipNN へ落とす）。
    pub fn sanitize_clip_name(name: &str) -> String {
        if name.is_empty() {
            return String::new();
        }

        let sanitized: String = name
            .chars()
            .map(|ch| if is_allowed_char(ch) { ch } else { '_' })
            .collect();
        let mut sanitized = sanitized.trim().to_string();
        trimmed_end_dots_spaces(&mut sanitized);
        sanitized = truncate_utf16(&sanitized, MAX_CLIP_NAME_LENGTH);
        trimmed_end_dots_spaces(&mut sanitized);

        if sanitized.is_empty() {
            return String::new();
        }
        if is_reserved_name(&sanitized) {
            sanitized = format!("_{sanitized}");
        }
        if utf16_len(&sanitized) > MAX_CLIP_NAME_LENGTH {
            sanitized = truncate_utf16(&sanitized, MAX_CLIP_NAME_LENGTH);
        }
        sanitized
    }

    /// クリップ名として保存名に使えるかを検査する。使えない場合は Err に画面へ
    /// 出せる日本語の理由を返す（ui-spec §6: 入力中に該当文字を示して確定させない）。
    pub fn is_valid_clip_name(name: &str) -> Result<(), String> {
        if name.is_empty() || name.trim().is_empty() {
            return Err("名前を入力してください".to_string());
        }

        let trimmed = name.trim();
        if utf16_len(trimmed) > MAX_CLIP_NAME_LENGTH {
            return Err(format!(
                "名前が長すぎます（{MAX_CLIP_NAME_LENGTH}文字まで）"
            ));
        }

        for ch in name.chars() {
            if !is_allowed_char(ch) {
                return Err(format!(
                    "使用できない文字が含まれています: {}",
                    describe_char(ch)
                ));
            }
        }

        let last = name.chars().last().expect("non-empty name");
        if last == '.' || last.is_whitespace() {
            return Err("名前の末尾に '.' や空白は使えません".to_string());
        }

        if is_reserved_name(trimmed) {
            return Err("Windows で予約されている名前です".to_string());
        }

        Ok(())
    }

    /// 保存名を組み立てる。名前付きなら `元_名前.mp4`、名前なしなら `元_clipNN.mp4`。
    /// 全体が `MAX_FILE_NAME_LENGTH` を超える場合は元の名前側を切り詰める
    /// （上書きはしない）。
    ///
    /// `source_file_name` は元動画のファイル名（拡張子込み、または拡張子なし）。
    /// `ordinal` は一覧の並び順の番号（1 始まり）。
    pub fn build_file_name(
        source_file_name: &str,
        ordinal: i32,
        clip_name: Option<&str>,
    ) -> String {
        assert!(
            !source_file_name.trim().is_empty(),
            "sourceFileName must not be empty"
        );
        assert!(ordinal >= 1, "ordinal must be 1 or greater");

        let base_name = build_sanitized_base(file_name_without_extension(source_file_name));
        let sanitized_name = match clip_name {
            Some(name) if !name.is_empty() => Self::sanitize_clip_name(name),
            _ => String::new(),
        };

        let suffix = if !sanitized_name.is_empty() {
            format!("_{sanitized_name}")
        } else {
            format!("_clip{ordinal:02}")
        };

        let mut available =
            MAX_FILE_NAME_LENGTH.saturating_sub(utf16_len(DEFAULT_EXTENSION) + utf16_len(&suffix));
        if available < 1 {
            available = 1;
        }
        let mut truncated_base = truncate_utf16(&base_name, available);
        trimmed_end_dots_spaces(&mut truncated_base);
        if truncated_base.is_empty() {
            truncated_base = "clip".to_string();
        }
        format!("{truncated_base}{suffix}{DEFAULT_EXTENSION}")
    }

    /// 既存の名前集合と衝突しない名前を返す。衝突時は `_2`, `_3` … を付ける。
    /// 大文字小文字は区別しない（Windows の既定）。
    ///
    /// `MAX_UNIQUE_ATTEMPTS` を超えても一意化できない場合は C# の
    /// `InvalidOperationException` と同じく異常として panic にする。
    pub fn make_unique(candidate_file_name: &str, existing_file_names: &[String]) -> String {
        assert!(
            !candidate_file_name.trim().is_empty(),
            "candidateFileName must not be empty"
        );

        let existing: HashSet<String> = existing_file_names
            .iter()
            .filter(|n| !n.is_empty())
            .map(|n| n.to_uppercase())
            .collect();
        if !existing.contains(&candidate_file_name.to_uppercase()) {
            return candidate_file_name.to_string();
        }

        let (base_name, extension) = split_extension(candidate_file_name);
        for index in 2..=MAX_UNIQUE_ATTEMPTS {
            let suffix = format!("_{index}");
            let mut available =
                MAX_FILE_NAME_LENGTH.saturating_sub(utf16_len(extension) + utf16_len(&suffix));
            if available < 1 {
                available = 1;
            }
            let mut truncated = truncate_utf16(base_name, available);
            trimmed_end_dots_spaces(&mut truncated);
            let candidate = format!("{truncated}{suffix}{extension}");
            if !existing.contains(&candidate.to_uppercase()) {
                return candidate;
            }
        }

        panic!("空きのある保存名を作れませんでした: {candidate_file_name}");
    }

    /// 保存先フォルダー内の既存ファイル名を取得する（存在しなければ空）。
    /// 読み取れない場合も空を返し、上書きは保存側の排他 rename に任せる
    /// （technical-spec §8.6）。
    pub fn read_existing_names(directory: &str) -> Vec<String> {
        assert!(!directory.trim().is_empty(), "directory must not be empty");
        let mut names = Vec::new();
        let Ok(entries) = std::fs::read_dir(directory) else {
            return names;
        };
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                let name = entry.file_name();
                names.push(name.to_string_lossy().into_owned());
            }
        }
        // C# `names.Sort(StringComparer.OrdinalIgnoreCase)` と同じ並び。
        names.sort_by_key(|a| a.to_uppercase());
        names
    }
}

/// `.` と空白を末尾から落とす（C# `TrimEnd('.', ' ')`）。
fn trimmed_end_dots_spaces(value: &mut String) {
    let trimmed = value.trim_end_matches(['.', ' '].as_slice());
    let len = trimmed.len();
    value.truncate(len);
}

fn build_sanitized_base(source_base_name: &str) -> String {
    let sanitized: String = source_base_name
        .chars()
        .map(|ch| if is_allowed_char(ch) { ch } else { '_' })
        .collect();
    if sanitized.is_empty() {
        "clip".to_string()
    } else {
        sanitized
    }
}

fn is_allowed_char(ch: char) -> bool {
    if ch.is_control() {
        return false;
    }
    !INVALID_FILE_NAME_CHARS.contains(&ch)
}

fn is_reserved_name(name: &str) -> bool {
    let mut candidate = name.trim();
    if let Some(dot) = candidate.find('.') {
        candidate = &candidate[..dot];
    }
    let candidate = candidate.trim_end_matches(' ');
    RESERVED_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(candidate))
}

fn describe_char(ch: char) -> String {
    if ch.is_control() {
        format!("U+{:04X}", ch as u32)
    } else {
        format!("'{ch}'")
    }
}

/// UTF-16 コードユニット数（C# `string.Length` と同じ数え方）。
fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// サロゲートペアを壊さないように UTF-16 単位で切り詰める（C# `Truncate`）。
fn truncate_utf16(value: &str, max_units: usize) -> String {
    if utf16_len(value) <= max_units {
        return value.to_string();
    }
    let mut units = 0usize;
    let mut byte_end = 0usize;
    for (index, ch) in value.char_indices() {
        let char_units = ch.len_utf16();
        if units + char_units > max_units {
            break;
        }
        units += char_units;
        byte_end = index + ch.len_utf8();
    }
    value[..byte_end].to_string()
}

/// パスの最後の要素を取り、最後の拡張子を落とす
/// （.NET `Path.GetFileNameWithoutExtension` の .NET Core 規則:
/// 先頭ドットのみの名前は拡張子なしとして扱う）。
fn file_name_without_extension(path: &str) -> &str {
    split_extension(path).0
}

/// ファイル名を (拡張子なし名, 拡張子) に分ける。拡張子は最後の '.' 以降。
/// `.mp4` のように名前の先頭しかドットが無い場合は拡張子なし。
fn split_extension(path: &str) -> (&str, &str) {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}
