//! 一時ファイルで既存ファイルを原子的に置き換える（同時置換・スキャナーの一時的な掴みにはやり直しで耐える）。

use std::path::Path;

#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
pub(crate) fn replace_file_overwrite(source: &Path, destination: &Path) -> std::io::Result<()> {
    // A concurrent replace of the same destination, or a scanner (Defender,
    // indexer) briefly holding the freshly written file, makes ReplaceFileW /
    // MoveFileExW fail transiently. Retry for up to ~2 s with a capped backoff.
    const MOVE_RETRY_ATTEMPTS: u32 = 25;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_UNABLE_TO_REMOVE_REPLACED: i32 = 1175;
    const ERROR_UNABLE_TO_MOVE_REPLACEMENT: i32 = 1176;
    const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;

    for attempt in 1..=MOVE_RETRY_ATTEMPTS {
        match replace_file_overwrite_once(source, destination) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(
                        ERROR_ACCESS_DENIED
                            | ERROR_SHARING_VIOLATION
                            | ERROR_UNABLE_TO_REMOVE_REPLACED
                            | ERROR_UNABLE_TO_MOVE_REPLACEMENT
                            | ERROR_UNABLE_TO_MOVE_REPLACEMENT_2
                    )
                ) && attempt < MOVE_RETRY_ATTEMPTS =>
            {
                let wait_ms = (10 * attempt as u64).min(100);
                std::thread::sleep(std::time::Duration::from_millis(wait_ms));
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

#[cfg(windows)]
fn replace_file_overwrite_once(source: &Path, destination: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, ReplaceFileW};

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 0x0000_0002;
    let source_wide = wide_path(source);
    let destination_wide = wide_path(destination);
    let ok = if destination.exists() {
        unsafe {
            ReplaceFileW(
                destination_wide.as_ptr(),
                source_wide.as_ptr(),
                std::ptr::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        }
    } else {
        unsafe {
            MoveFileExW(
                source_wide.as_ptr(),
                destination_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING,
            )
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn replace_file_overwrite(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(source, destination)
}
