//! logs 配下のローテーションログ（C# `RotatingLogWriter`、technical-spec §10
//! 「logs/ ローテーションログ、合計最大 20 MiB」）。
//!
//! - 現在のファイル（desktop.log）が 1 ファイル分の上限に達したら
//!   desktop.1.log（直近の退避）〜 desktop.N.log（最も古い）へずらす
//! - 合計が上限を超える分は古い退避から削除する
//! - 1 ファイル分の上限 = 合計上限 ÷ (退避数 + 1)（既定 20 MiB ÷ 5 = 4 MiB）
//! - プロセス内は lock で直列化。プロセス間は退避・整理のときだけ名前付き mutex
//! - 追記は 1 行ごとに開いて閉じる（FileShare.ReadWrite | Delete）
//! - ログ失敗はアプリの動作を止めない（`last_error` に残す）

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use crate::dotnet_time::DateTimeOffset;
use crate::pathutil;
use crate::win32::{self, CrossProcessMutex};

/// ログ 1 ファイル分の情報（C# `LogFileInfo`）。
#[derive(Debug, Clone, PartialEq)]
pub struct LogFileInfo {
    pub path: String,
    pub size: i64,
    pub is_current: bool,
}

/// 既定のログファイル名。
pub const DEFAULT_FILE_NAME: &str = "desktop.log";
/// logs 合計の上限（20 MiB、technical-spec §10）。
pub const DEFAULT_MAX_TOTAL_BYTES: i64 = 20 * 1024 * 1024;
/// 既定の退避ファイル数。
pub const DEFAULT_ROTATED_FILE_COUNT: i32 = 4;
/// 1 件のログの上限（既定 1 MiB）。
pub const DEFAULT_MAX_ENTRY_BYTES: i64 = 1024 * 1024;

const MUTEX_NAME_PREFIX: &str = "Local\\ClipTrim.Log.";
const CROSS_PROCESS_WAIT_MS: u32 = 5000;

/// ローテーションログの書き出し先（C# `RotatingLogWriter`）。
pub struct RotatingLogWriter {
    directory_path: String,
    file_name: String,
    base_name: String,
    extension: String,
    max_total_bytes: i64,
    max_file_bytes: i64,
    rotated_file_count: i32,
    max_entry_bytes: i64,
    process_lock: Mutex<()>,
    cross_process_mutex: Option<CrossProcessMutex>,
    last_error: RwLock<Option<String>>,
    state: Mutex<WriterState>,
    disposed: AtomicBool,
}

#[derive(Default)]
struct WriterState {
    startup_limit_checked: bool,
    directory_verified: bool,
    approx_length: i64,
    writes_since_stat: i32,
}

impl RotatingLogWriter {
    /// ログの書き出し先を作る。ディレクトリは最初の書き込み時に作る。
    pub fn new(
        directory: &str,
        file_name: &str,
        max_total_bytes: i64,
        rotated_file_count: i32,
        max_entry_bytes: i64,
    ) -> io::Result<Self> {
        if directory.trim().is_empty() {
            return Err(invalid_input("directory が空です"));
        }
        if file_name.trim().is_empty() {
            return Err(invalid_input("fileName が空です"));
        }
        if file_name.contains('\\') || file_name.contains('/') {
            return Err(invalid_input("fileName にはディレクトリを含められません"));
        }
        if max_total_bytes <= 0 {
            return Err(invalid_input("maxTotalBytes は正の値が必要です"));
        }
        if rotated_file_count < 1 {
            return Err(invalid_input("rotatedFileCount は 1 以上が必要です"));
        }
        if max_entry_bytes <= 0 {
            return Err(invalid_input("maxEntryBytes は正の値が必要です"));
        }

        let directory_path = pathutil::full_path_string(directory);
        let base_name = pathutil::file_name_without_extension(file_name);
        let extension = pathutil::extension(file_name);
        let max_file_bytes = (max_total_bytes / (rotated_file_count as i64 + 1)).max(1);
        let cross_process_mutex = CrossProcessMutex::create(&win32::mutex_name(
            MUTEX_NAME_PREFIX,
            &Path::new(&directory_path).join(file_name).to_string_lossy(),
        ));

        Ok(Self {
            directory_path,
            file_name: file_name.to_string(),
            base_name,
            extension,
            max_total_bytes,
            max_file_bytes,
            rotated_file_count,
            max_entry_bytes,
            process_lock: Mutex::new(()),
            cross_process_mutex,
            last_error: RwLock::new(None),
            state: Mutex::new(WriterState {
                approx_length: -1,
                ..WriterState::default()
            }),
            disposed: AtomicBool::new(false),
        })
    }

    /// ログの書き出し先を既定値で作る。
    pub fn with_defaults(directory: &str) -> io::Result<Self> {
        Self::new(
            directory,
            DEFAULT_FILE_NAME,
            DEFAULT_MAX_TOTAL_BYTES,
            DEFAULT_ROTATED_FILE_COUNT,
            DEFAULT_MAX_ENTRY_BYTES,
        )
    }

    pub fn directory_path(&self) -> &str {
        &self.directory_path
    }

    /// 現在書き込んでいるログファイルのフルパス。
    pub fn current_file_path(&self) -> String {
        Path::new(&self.directory_path)
            .join(&self.file_name)
            .to_string_lossy()
            .into_owned()
    }

    pub fn max_total_bytes(&self) -> i64 {
        self.max_total_bytes
    }

    /// 1 ファイル分の上限（バイト）。
    pub fn max_file_bytes(&self) -> i64 {
        self.max_file_bytes
    }

    pub fn rotated_file_count(&self) -> i32 {
        self.rotated_file_count
    }

    pub fn max_entry_bytes(&self) -> i64 {
        self.max_entry_bytes
    }

    /// 直近の書き込みで起きた例外の説明。成功したら None に戻る。
    pub fn last_error(&self) -> Option<String> {
        self.last_error.read().unwrap().clone()
    }

    /// 退避ファイルのパス（index は 1 が直近、`rotated_file_count` が最も古い）。
    pub fn get_rotated_path(&self, index: i32) -> io::Result<String> {
        if index < 1 || index > self.rotated_file_count {
            return Err(invalid_input("退避番号が範囲外です"));
        }
        Ok(Path::new(&self.directory_path)
            .join(format!("{}.{}{}", self.base_name, index, self.extension))
            .to_string_lossy()
            .into_owned())
    }

    /// 現在のログに 1 行（複数行可）追記する。失敗しても例外は投げない。
    pub fn write(&self, message: &str) {
        self.write_at(message, DateTimeOffset::now());
    }

    /// 呼び出し側が確定した時刻で 1 行追記する（`AsyncLogWriter` 用）。
    pub fn write_at(&self, message: &str, timestamp: DateTimeOffset) {
        let mut line = format!("{} {}", timestamp.to_log_stamp(), message);
        if !line.ends_with('\n') {
            line.push_str("\r\n");
        }
        let bytes = self.encode(&line);

        let _lock = self.process_lock.lock().unwrap();
        match self.append_core(&bytes) {
            Ok(()) => *self.last_error.write().unwrap() = None,
            Err(e) => *self.last_error.write().unwrap() = Some(format!("{}: {}", name_of(&e), e)),
        }
    }

    /// 合計が上限を超えている分を古い退避から削除する。削除した件数を返す。
    /// 失敗しても例外は投げない。
    pub fn ensure_within_limits(&self) -> i32 {
        let _lock = self.process_lock.lock().unwrap();
        let taken = self.try_enter_cross_process();
        let removed = match self.enforce_total_limit_core(true) {
            Ok(removed) => {
                *self.last_error.write().unwrap() = None;
                removed
            }
            Err(e) => {
                *self.last_error.write().unwrap() = Some(format!("{}: {}", name_of(&e), e));
                0
            }
        };
        self.release_cross_process(taken);
        removed
    }

    /// logs 配下のこのライターが管理するファイル（現在のファイルが先頭）。
    pub fn get_log_files(&self) -> Vec<LogFileInfo> {
        let mut files = Vec::with_capacity(self.rotated_file_count as usize + 1);
        files.push(create_info(&self.current_file_path(), true));
        for index in 1..=self.rotated_file_count {
            if let Ok(path) = self.get_rotated_path(index) {
                files.push(create_info(&path, false));
            }
        }
        files.retain(|f| f.size >= 0);
        files
    }

    /// このライターが管理するファイルの合計サイズ。
    pub fn get_total_bytes(&self) -> i64 {
        self.get_log_files().iter().map(|f| f.size.max(0)).sum()
    }

    fn encode(&self, line: &str) -> Vec<u8> {
        let bytes = line.as_bytes();
        if bytes.len() as i64 <= self.max_entry_bytes {
            return bytes.to_vec();
        }
        // 1 件が上限を超える極端な長文は切る（UTF-8 境界で）。
        let keep = (self.max_entry_bytes - 64).max(1) as usize;
        let mut head_end = keep.min(bytes.len());
        while head_end > 0 && !line.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let suffix = "…（長すぎるため省略）\r\n";
        let mut out = line.as_bytes()[..head_end].to_vec();
        out.extend_from_slice(suffix.as_bytes());
        out
    }

    fn append_core(&self, bytes: &[u8]) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        // ディレクトリ作成も初回だけ。
        if !state.directory_verified {
            fs::create_dir_all(&self.directory_path)?;
            state.directory_verified = true;
        }

        if !state.startup_limit_checked {
            // 起動直後の最初の書き込みで、前回終了時の超過分を片付ける。
            state.startup_limit_checked = true;
            drop(state);
            self.with_cross_process_mutex(|s| {
                let _ = s.enforce_total_limit_core(true);
                s.state.lock().unwrap().approx_length = get_length(&s.current_file_path());
            });
            state = self.state.lock().unwrap();
        }

        if state.approx_length < 0 {
            state.approx_length = get_length(&self.current_file_path());
        } else {
            state.writes_since_stat += 1;
            if state.writes_since_stat >= 64 {
                // 他プロセスが同じログへ追記している場合に備え、64 行ごとに実サイズで補正する。
                state.writes_since_stat = 0;
                state.approx_length = get_length(&self.current_file_path());
            }
        }

        let needs_rotate = state.approx_length > 0
            && state.approx_length + bytes.len() as i64 > self.max_file_bytes;
        drop(state);

        if needs_rotate {
            // 退避はプロセス間 mutex の中で行い、実サイズで判断し直す。
            self.with_cross_process_mutex(|s| {
                let actual = get_length(&s.current_file_path());
                let mut inner = s.state.lock().unwrap();
                if actual > 0 && actual + bytes.len() as i64 > s.max_file_bytes {
                    let _ = s.rotate_core();
                    inner.approx_length = 0;
                } else {
                    inner.approx_length = actual;
                }
            });
        }

        // 追記は開いて閉じるだけにし、他プロセスの読み取り/追記を長時間妨げない
        // （FileShare.ReadWrite | Delete）。
        let mut stream = OpenOptions::new()
            .append(true)
            .create(true)
            .share_mode(0x00000001 | 0x00000002 | 0x00000004)
            .open(self.current_file_path())?;
        stream.write_all(bytes)?;
        self.state.lock().unwrap().approx_length += bytes.len() as i64;
        Ok(())
    }

    fn with_cross_process_mutex(&self, action: impl FnOnce(&Self)) {
        let taken = self.try_enter_cross_process();
        action(self);
        self.release_cross_process(taken);
    }

    /// 現在のログを退避し、番号を 1 つずつ繰り上げる。最も古い退避は削除する。
    fn rotate_core(&self) -> io::Result<()> {
        fs::create_dir_all(&self.directory_path)?;
        let oldest = self.get_rotated_path(self.rotated_file_count)?;
        if Path::new(&oldest).exists() {
            fs::remove_file(&oldest)?;
        }
        for index in (1..self.rotated_file_count).rev() {
            let from = self.get_rotated_path(index)?;
            if !Path::new(&from).exists() {
                continue;
            }
            let to = self.get_rotated_path(index + 1)?;
            win32::move_file_overwrite(Path::new(&from), Path::new(&to))?;
        }
        let current = self.current_file_path();
        if Path::new(&current).exists() {
            win32::move_file_overwrite(Path::new(&current), Path::new(&self.get_rotated_path(1)?))?;
        }
        Ok(())
    }

    /// 合計が上限を超える分を古い退避から削除する（起動時・ローテーション後）。
    /// `allow_rotate` が true のときは、現在のログ 1 本だけで上限を超えている
    /// 古い状態も退避してから削除する。
    fn enforce_total_limit_core(&self, allow_rotate: bool) -> io::Result<i32> {
        fs::create_dir_all(&self.directory_path)?;
        let mut removed = 0;
        let mut total = self.get_total_bytes();
        if total <= self.max_total_bytes {
            return Ok(0);
        }

        for index in (1..=self.rotated_file_count).rev() {
            if total <= self.max_total_bytes {
                break;
            }
            let path = self.get_rotated_path(index)?;
            let size = get_length(&path);
            if size <= 0 || !Path::new(&path).exists() {
                continue;
            }
            if fs::remove_file(&path).is_err() {
                continue;
            }
            total -= size;
            removed += 1;
        }

        if total <= self.max_total_bytes || !allow_rotate {
            return Ok(removed);
        }

        // 「現在のログ 1 本だけで上限を超えている」場合だけここに来る。
        let current_length = get_length(&self.current_file_path());
        if current_length <= 0 {
            return Ok(removed);
        }
        self.rotate_core()?;
        let newest = self.get_rotated_path(1)?;
        let newest_size = get_length(&newest);
        if newest_size > 0 && fs::remove_file(&newest).is_ok() {
            removed += 1;
        }
        Ok(removed)
    }

    fn try_enter_cross_process(&self) -> bool {
        let Some(mutex) = &self.cross_process_mutex else {
            return false;
        };
        if self.disposed.load(Ordering::SeqCst) {
            return false;
        }
        mutex.try_wait(CROSS_PROCESS_WAIT_MS).is_acquired()
    }

    fn release_cross_process(&self, taken: bool) {
        if !taken {
            return;
        }
        if let Some(mutex) = &self.cross_process_mutex {
            mutex.release();
        }
    }
}

impl Drop for RotatingLogWriter {
    fn drop(&mut self) {
        self.disposed.store(true, Ordering::SeqCst);
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

fn create_info(path: &str, is_current: bool) -> LogFileInfo {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => LogFileInfo {
            path: path.to_string(),
            size: meta.len() as i64,
            is_current,
        },
        _ => LogFileInfo {
            path: path.to_string(),
            size: -1,
            is_current,
        },
    }
}

fn get_length(path: &str) -> i64 {
    fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0)
}

fn name_of(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::PermissionDenied => "UnauthorizedAccessException",
        _ => "IOException",
    }
}
