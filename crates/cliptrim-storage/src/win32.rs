//! windows-rs による低レベルファイル実体・置換・プロセス間 mutex。
//! C# `Win32FileIdentityReader` / `File.Replace` / `Mutex` / `GetDiskFreeSpaceExW` の再現。

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::path::Path;

use sha2::Digest;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetFileInformationByHandle,
    MoveFileExW, OPEN_EXISTING, ReplaceFileW, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const DELETE_ACCESS: u32 = 0x0001_0000;
pub const MOVEFILE_COPY_ALLOWED: u32 = 0x0000_0002;
pub const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
/// C# `FileDispositionInfoClass = 4`。
pub const FILE_DISPOSITION_INFO_CLASS: i32 = 4;
/// `REPLACEFILE_IGNORE_MERGE_ERRORS`（C# `ignoreMetadataErrors: true` 相当）。
const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 0x0000_0002;

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x0000_0102;
const WAIT_ABANDONED: u32 = 0x0000_0080;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

fn last_win32_code() -> u32 {
    unsafe { GetLastError() }
}

/// `ReplaceFileW`（C# `File.Replace(source, destination, null, ignoreMetadataErrors: true)`）。
pub fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    let src = wide_path(source);
    let dst = wide_path(destination);
    let ok = unsafe {
        ReplaceFileW(
            dst.as_ptr(),
            src.as_ptr(),
            std::ptr::null(),
            REPLACEFILE_IGNORE_MERGE_ERRORS,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// `MoveFileExW`（C# `File.Move(source, dest)`。コピー越えも許す同ドライブ rename）。
pub fn move_file(source: &Path, destination: &Path) -> io::Result<()> {
    let src = wide_path(source);
    let dst = wide_path(destination);
    let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_COPY_ALLOWED) };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// 上書きありの rename（C# `File.Move(source, dest, overwrite: true)`）。
pub fn move_file_overwrite(source: &Path, destination: &Path) -> io::Result<()> {
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    let src = wide_path(source);
    let dst = wide_path(destination);
    let ok = unsafe {
        MoveFileExW(
            src.as_ptr(),
            dst.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// 上書き禁止の rename（C# `File.Move(source, dest, overwrite: false)`）。
pub fn move_file_no_overwrite(source: &Path, destination: &Path) -> io::Result<()> {
    let src = wide_path(source);
    let dst = wide_path(destination);
    let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// ファイル実体の識別情報（`Win32FileIdentity`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Win32FileIdentity {
    /// ボリューム通し番号（"X8" 形式の 16 進）。
    pub volume_serial: String,
    /// ファイルインデックス（"X16" 形式の 16 進）。
    pub file_id: String,
    pub size: i64,
    /// `Timestamp::utc_ticks`。
    pub last_write_utc_ticks: i64,
    /// 取得時刻（`Timestamp::utc_ticks`）。
    pub captured_at_utc_ticks: i64,
}

/// BY_HANDLE_FILE_INFORMATION から実体識別を作る。
fn identity_from_info(info: &BY_HANDLE_FILE_INFORMATION) -> (String, String, i64, i64) {
    let file_index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    let size = ((info.nFileSizeHigh as i64) << 32) | info.nFileSizeLow as i64;
    let last_write = ((info.ftLastWriteTime.dwHighDateTime as u64) << 32)
        | info.ftLastWriteTime.dwLowDateTime as u64;
    (
        format!("{:08X}", info.dwVolumeSerialNumber),
        format!("{:016X}", file_index),
        size,
        cliptrim_core::Timestamp::from_filetime(last_write).utc_ticks(),
    )
}

/// ハンドルから実体識別を読む。
/// # Safety
/// `handle` は `GetFileInformationByHandle` が使える有効なファイルハンドル。
pub unsafe fn identity_of_handle(handle: HANDLE) -> io::Result<Win32FileIdentity> {
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err(last_error());
        }
        let (volume_serial, file_id, size, last_write_utc_ticks) = identity_from_info(&info);
        Ok(Win32FileIdentity {
            volume_serial,
            file_id,
            size,
            last_write_utc_ticks,
            captured_at_utc_ticks: cliptrim_core::Timestamp::from_system_time(
                std::time::SystemTime::now(),
            )
            .utc_ticks(),
        })
    }
}

/// `Win32FileIdentityReader.Read`: 属性のみのオープン（アクセス権 0、広い共有）で実体を読む。
pub fn read_file_identity(path: &Path) -> io::Result<Win32FileIdentity> {
    let full = crate::pathutil::full_path(path);
    let wide = wide_path(&full);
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
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(last_error());
        }
        let file = File::from_raw_handle(handle as RawHandle);
        let identity = identity_of_handle(handle);
        drop(file);
        identity
    }
}

/// 識別情報の取得を試し、失敗したら None（`Win32FileIdentityReader.TryRead`）。
pub fn try_read_file_identity(path: &Path) -> Option<Win32FileIdentity> {
    read_file_identity(path).ok()
}

/// `SetFileInformationByHandle(FileDispositionInfo)` でハンドル経由の削除を予約する。
/// # Safety
/// `handle` は DELETE アクセスのある有効なファイルハンドル。
pub unsafe fn mark_handle_for_delete(handle: HANDLE) -> io::Result<()> {
    #[repr(C)]
    struct FileDispositionInfo {
        delete_file: u8,
    }
    let mut info = FileDispositionInfo { delete_file: 1 };
    let ok = unsafe {
        SetFileInformationByHandle(
            handle,
            FILE_DISPOSITION_INFO_CLASS,
            &mut info as *mut _ as *mut _,
            std::mem::size_of::<FileDispositionInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// 低レベル `CreateFileW` 呼び出し（SourceRemovalService 用）。
/// 戻り値は所有権を持つ `File`。
pub fn create_file(
    path: &Path,
    desired_access: u32,
    share_mode: u32,
    flags_and_attributes: u32,
) -> io::Result<File> {
    let wide = wide_path(path);
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            desired_access,
            share_mode,
            std::ptr::null(),
            OPEN_EXISTING,
            flags_and_attributes,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(last_error());
        }
        Ok(File::from_raw_handle(handle as RawHandle))
    }
}

/// 直近の Win32 エラーコード（共有違反判定用）。
pub fn raw_last_error_code() -> u32 {
    last_win32_code()
}

/// `io::Error` の Win32 エラーコード部分（C# の `exception.HResult & 0xFFFF` 相当）。
pub fn error_code(e: &io::Error) -> Option<u32> {
    e.raw_os_error().map(|c| c as u32)
}

/// ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33)。
pub fn is_sharing_violation(e: &io::Error) -> bool {
    matches!(error_code(e), Some(32) | Some(33))
}

/// ドライブの空き容量（`DriveInfo.AvailableFreeSpace` 相当）。
pub fn available_free_space(directory_root: &Path) -> io::Result<i64> {
    let wide = wide_path(directory_root);
    let mut free: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(free as i64)
}

/// プロセス間の名前付き mutex（C# `new Mutex(false, name)` 相当）。
pub struct CrossProcessMutex {
    handle: HANDLE,
}

// HANDLE はスレッド間で共有して使う同期オブジェクト。
unsafe impl Send for CrossProcessMutex {}
unsafe impl Sync for CrossProcessMutex {}

impl CrossProcessMutex {
    /// 名前付き mutex を作る。作れない環境では None。
    pub fn create(name: &str) -> Option<Self> {
        let wide = wide(name);
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            if handle.is_null() {
                return None;
            }
            Some(Self { handle })
        }
    }

    /// `WaitOne(timeout)` 相当。abandoned も取得扱い（C# と同じ判断）。
    pub fn try_wait(&self, timeout_ms: u32) -> WaitOutcome {
        let result = unsafe { WaitForSingleObject(self.handle, timeout_ms) };
        match result {
            WAIT_OBJECT_0 => WaitOutcome::Acquired,
            WAIT_ABANDONED => WaitOutcome::Abandoned,
            WAIT_TIMEOUT => WaitOutcome::Timeout,
            _ => WaitOutcome::Failed,
        }
    }

    pub fn release(&self) {
        unsafe {
            ReleaseMutex(self.handle);
        }
    }
}

impl Drop for CrossProcessMutex {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Acquired,
    /// 前の保持者が終了した。ロックは引き継がれているので続行する。
    Abandoned,
    Timeout,
    Failed,
}

impl WaitOutcome {
    pub fn is_acquired(self) -> bool {
        matches!(self, WaitOutcome::Acquired | WaitOutcome::Abandoned)
    }
}

/// journal / ログの mutex 名に使う SHA-256 ハッシュ（先頭 24 文字）。
pub fn mutex_name(prefix: &str, full_path: &str) -> String {
    let hash = sha2::Sha256::digest(full_path.to_lowercase().as_bytes());
    let hex = hash.iter().map(|b| format!("{b:02X}")).collect::<String>();
    format!("{prefix}{}", &hex[..24])
}

/// ハンドルの SHA-256 をファイル先頭から読んで計算する（`RandomAccess.Read` 相当）。
pub fn compute_sha256_of_file(file: &mut File) -> io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// `FileFingerprint.ComputeSha256`（パスから開いて全読み）。
pub fn compute_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    compute_sha256_of_file(&mut file)
}

/// `File` の Win32 HANDLE を取り出す。
pub fn raw_handle(file: &File) -> HANDLE {
    file.as_raw_handle() as HANDLE
}
