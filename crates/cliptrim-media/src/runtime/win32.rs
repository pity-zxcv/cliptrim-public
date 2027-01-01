//! パスではなくファイルシステム上の実体（ボリューム通し番号＋ファイルインデックス）で
//! ファイルを識別する（C# `ClipTrim.Media.Win32.Win32FileIdentityReader`）。
//!
//! design §8 の「パス・サイズ・更新時刻だけで同じ内容と判定しない」に対応。
//! GetFileInformationByHandle の FILE_INDEX は NTFS / ReFS いずれでも 64bit の実体 ID
//! として使える。取得は読み取り権限を必要としない属性のみのオープンで行うため、
//! 読み取り不能なファイルでも識別できる。

use cliptrim_core::Timestamp;

use crate::error::{MediaError, MediaResult};
use crate::tools::full_path;

/// ファイルの実体識別情報（C# `Win32FileIdentity`）。
#[derive(Debug, Clone)]
pub struct Win32FileIdentity {
    pub volume_serial: String,
    pub file_id: String,
    pub size: i64,
    pub last_write_utc_ticks: i64,
    pub captured_at_utc_ticks: i64,
}

impl Win32FileIdentity {
    pub fn last_write_time(&self) -> Timestamp {
        Timestamp::from_utc_ticks(self.last_write_utc_ticks)
    }

    /// 同一内容の判定（索引のメモリ内再利用。C# `CacheEntry.Matches`）。
    pub fn matches(&self, other: &Win32FileIdentity) -> bool {
        self.volume_serial
            .eq_ignore_ascii_case(&other.volume_serial)
            && self.file_id.eq_ignore_ascii_case(&other.file_id)
            && self.size == other.size
            && self.last_write_utc_ticks == other.last_write_utc_ticks
    }
}

/// 識別情報を読む。失敗は日本語メッセージの `MediaInputException` 相当。
pub fn read(path: &str) -> MediaResult<Win32FileIdentity> {
    if path.trim().is_empty() {
        return Err(MediaError::input("パスが空です"));
    }
    let full = full_path(path).map_err(MediaError::Io)?;
    read_impl(&full)
}

/// 識別情報の取得を試し、失敗したら None を返す（C# `TryRead`）。
pub fn try_read(path: &str) -> Option<Win32FileIdentity> {
    read(path).ok()
}

#[cfg(windows)]
fn read_impl(full_path: &std::path::Path) -> MediaResult<Win32FileIdentity> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let wide: Vec<u16> = full_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            let error = GetLastError();
            return Err(MediaError::input(format!(
                "ファイルの識別情報を取得できませんでした: {}（Win32 エラー {error}）",
                full_path.display()
            )));
        }

        // SAFETY: CreateFileW が返した有効なハンドルの所有権を一度だけ渡す。
        read_file(&std::fs::File::from_raw_handle(handle))
    }
}

#[cfg(windows)]
pub(crate) fn read_file(file: &std::fs::File) -> MediaResult<Win32FileIdentity> {
    let info = file_information(file)?;
    Ok(identity_from_info(&info))
}

#[cfg(windows)]
fn file_information(
    file: &std::fs::File,
) -> MediaResult<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    // SAFETY: file は呼び出し中生存し、成功時のみ初期化された情報を読む。
    unsafe {
        let mut info = std::mem::MaybeUninit::uninit();
        if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
            return Err(MediaError::Io(std::io::Error::last_os_error()));
        }
        Ok(info.assume_init())
    }
}

#[cfg(windows)]
fn identity_from_info(
    info: &windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION,
) -> Win32FileIdentity {
    let file_index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    let size = ((info.nFileSizeHigh as i64) << 32) | info.nFileSizeLow as i64;
    let last_write = ((info.ftLastWriteTime.dwHighDateTime as u64) << 32)
        | info.ftLastWriteTime.dwLowDateTime as u64;

    Win32FileIdentity {
        volume_serial: format!("{:08X}", info.dwVolumeSerialNumber),
        file_id: format!("{:016X}", file_index),
        size,
        last_write_utc_ticks: Timestamp::from_filetime(last_write).utc_ticks(),
        captured_at_utc_ticks: Timestamp::now().utc_ticks(),
    }
}

#[cfg(not(windows))]
fn read_impl(full_path: &std::path::Path) -> MediaResult<Win32FileIdentity> {
    // Windows 以外では実体 ID を取れないため、metadata から近似値を作る。
    // 本製品は Windows 専用だが、開発機でのビルドを通すために置く。
    let metadata = std::fs::metadata(full_path).map_err(|_| {
        MediaError::input(format!(
            "ファイルの識別情報を取得できませんでした: {}",
            full_path.display()
        ))
    })?;
    let modified = metadata
        .modified()
        .map(Timestamp::from_system_time)
        .unwrap_or_else(|_| Timestamp::from_utc_ticks(0));
    Ok(Win32FileIdentity {
        volume_serial: String::new(),
        file_id: String::new(),
        size: metadata.len() as i64,
        last_write_utc_ticks: modified.utc_ticks(),
        captured_at_utc_ticks: Timestamp::now().utc_ticks(),
    })
}
