//! 同じフォルダーの録画一覧（C# `ClipTrim.Media.Library.RecordingFolderService`）。
//!
//! ui-spec §3: 開いている動画と同じフォルダーの対応拡張子を更新日時順に並べる。
//! 書き込み中（OBS が録画中・保存中）のファイルは「録画中」として一覧に出す。
//! フォルダーの監視・自動巡回・コピーはしない（その場で読むだけ）。
//!
//! 書き込み中の判定は2つを併用する。1つは共有違反の検出で、読み取り用に
//! `FILE_SHARE_READ` だけで開き、他プロセスが書き込み権限を持っている場合に失敗させる。
//! もう1つは直近の更新時刻で、書き込みハンドルを共有している録画ツールでも
//! 「今まさに書いている」と分かるようにする。

use std::path::Path;
use std::time::Duration;

use cliptrim_core::{RecordingListItem, Timestamp};

use crate::error::{MediaError, MediaResult};
use crate::tools::full_path;

/// 一覧に出す拡張子。初版の受け入れ対象（MP4 系）に合わせる。
pub const SUPPORTED_EXTENSIONS: &[&str] = &[".mp4", ".mov", ".m4v"];

/// 録画フォルダー一覧サービス。
pub struct RecordingFolderService {
    recent_write_window: Duration,
}

impl Default for RecordingFolderService {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RecordingFolderService {
    pub fn new(recent_write_window: Option<Duration>) -> Self {
        Self {
            recent_write_window: recent_write_window.unwrap_or_else(|| Duration::from_secs(3)),
        }
    }

    /// `ListAsync` 相当。同フォルダーの対応拡張子を更新日時順に並べる。
    pub fn list(&self, current_path: &str) -> MediaResult<Vec<RecordingListItem>> {
        if current_path.trim().is_empty() {
            return Err(MediaError::input("パスが空です"));
        }
        let full = full_path(current_path).map_err(MediaError::Io)?;
        let Some(directory) = full.parent().map(Path::to_path_buf) else {
            return Ok(Vec::new());
        };
        if !directory.is_dir() {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        let now = Timestamp::now();

        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => return Ok(items),
        };

        for entry in entries.flatten() {
            let file = entry.path();
            if !file.is_file() {
                continue;
            }
            let extension = file
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            if !SUPPORTED_EXTENSIONS
                .iter()
                .any(|accepted| extension.eq_ignore_ascii_case(accepted))
            {
                continue;
            }

            let Ok(metadata) = file.metadata() else {
                continue;
            };

            let last_write = metadata
                .modified()
                .ok()
                .map(Timestamp::from_system_time)
                .unwrap_or_else(|| Timestamp::from_utc_ticks(0));

            items.push(RecordingListItem {
                path: file.to_string_lossy().into_owned(),
                file_name: file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                size: metadata.len() as i64,
                last_write_time: last_write,
                is_writing: is_write_in_progress(&file, last_write, now, self.recent_write_window),
            });
        }

        items.sort_by(|left, right| {
            left.last_write_time
                .utc_ticks()
                .cmp(&right.last_write_time.utc_ticks())
                .then_with(|| left.file_name.cmp(&right.file_name))
        });

        Ok(items)
    }
}

/// 書き込み中かどうか。直近の更新、または他プロセスが書き込み権限を持つハンドルを
/// 開いている場合に真。判定できない場合も「書き込み中」として安全側に倒す。
pub fn is_write_in_progress(
    path: &Path,
    last_write_time: Timestamp,
    now: Timestamp,
    recent_write_window: Duration,
) -> bool {
    let window_ticks = (recent_write_window.as_nanos() / 100) as i64;
    if now.utc_ticks() - last_write_time.utc_ticks() < window_ticks {
        return true;
    }
    !can_open_read_share(path)
}

/// `FileShare.Read` だけで開けるか。他プロセスが書き込み権限を持つハンドルを
/// 開いている場合、あるいは権限不足で判定できない場合は false（= 書き込み中）。
#[cfg(windows)]
fn can_open_read_share(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, OPEN_EXISTING};

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            0x8000_0000, // GENERIC_READ
            FILE_SHARE_READ,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return false;
        }
        CloseHandle(handle);
        true
    }
}

#[cfg(not(windows))]
fn can_open_read_share(path: &Path) -> bool {
    std::fs::File::open(path).is_ok()
}

/// C# の `FileShare.Read` オープンに失敗する種類を区別しない簡易版
/// （ディレクトリパスを除外するための補助。判定は常にファイルパスへ行う）。
pub fn is_recording_file(path: &Path) -> bool {
    path.extension()
        .map(|e| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|accepted| format!(".{}", e.to_string_lossy()).eq_ignore_ascii_case(accepted))
        })
        .unwrap_or(false)
}
