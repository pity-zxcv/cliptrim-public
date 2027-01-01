//! 未完成 partial の記録（C# `ExportJournal`、technical-spec §8）。
//!
//! 一時ファイル名を作った直後に記録し、commit か中止で消す。起動時の残骸検出は
//! この記録とファイル実体（volume serial / file id）が一致するものだけを対象にする。
//!
//! 読み込みは 2 系統。参照用（`load` / `try_load` / `find_residual`）は失敗しても
//! 空として扱う。更新用（`add` / `remove` / `prune`）は厳格で、記録が存在するのに
//! 読めない・壊れているときは書き込まずに中止する（空リストで既存の記録を失わない）。
//!
//! 更新系はプロセス間 mutex を取得できたときだけ実行する。`add` は取得できなければ
//! `ExportJournalUnavailableError` を返し、`remove` / `prune` / 書き戻しは更新を
//! あきらめて `last_error` に理由を残す。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use serde::{Deserialize, Serialize};

use crate::atomic_json;
use crate::dotnet_time::{self, DateTimeOffset};
use crate::paths::ClipTrimPaths;
use crate::pathutil;
use crate::win32::{self, CrossProcessMutex, WaitOutcome};

/// 未完成 partial の記録 1 件（C# `ExportJournalEntry`）。
/// `created_at` は "O" 形式の文字列のまま保持する（C# と同じ保存形式）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ExportJournalEntry {
    pub plan_id: String,
    pub range_id: String,
    #[serde(default)]
    pub output_directory: String,
    #[serde(default)]
    pub partial_path: Option<String>,
    #[serde(default)]
    pub desired_file_name: String,
    #[serde(default)]
    pub volume_serial: String,
    #[serde(default)]
    pub file_id: String,
    #[serde(default)]
    pub size_at_begin: i64,
    #[serde(default)]
    pub created_at: String,
}

/// 未完成出力の記録を更新できなかった理由（C# `ExportJournalUnavailableReason`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportJournalUnavailableReason {
    /// 他プロセスが更新中で、待ち時間内に mutex を取得できなかった。
    MutexTimeout = 0,
    /// mutex 自体が使えない。
    MutexUnavailable = 1,
    /// 記録ファイルは存在するが読めない。
    ReadFailed = 2,
    /// 記録ファイルの JSON・構造が壊れている。
    Corrupt = 3,
    /// 記録ファイルへ書き込めない。
    WriteFailed = 4,
}

/// 未完成出力の記録を安全に更新できなかった（C# `ExportJournalUnavailableException`）。
#[derive(Debug)]
pub struct ExportJournalUnavailableError {
    pub reason: ExportJournalUnavailableReason,
    pub message: String,
    pub journal_path: String,
}

impl std::fmt::Display for ExportJournalUnavailableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ExportJournalUnavailableError {}

type JournalResult<T> = Result<T, ExportJournalUnavailableError>;

fn unavailable(
    reason: ExportJournalUnavailableReason,
    message: String,
    journal_path: &str,
) -> ExportJournalUnavailableError {
    ExportJournalUnavailableError {
        reason,
        message,
        journal_path: journal_path.to_string(),
    }
}

/// プロセス間 mutex の接頭辞（C# `MutexNamePrefix`）。
pub const MUTEX_NAME_PREFIX: &str = "Local\\ClipTrim.Journal.";

/// mutex の既定の待ち時間（ミリ秒。C# `DefaultMutexTimeout` = 5 秒）。
pub const DEFAULT_MUTEX_TIMEOUT_MS: u32 = 5000;

/// journal ファイルのパスからプロセス間 mutex の名前を作る（C# `GetMutexName`）。
pub fn get_mutex_name(journal_path: &Path) -> String {
    let full = pathutil::full_path_string(journal_path);
    win32::mutex_name(MUTEX_NAME_PREFIX, &full)
}

/// 未完成 partial の記録ファイル（C# `ExportJournal`）。
pub struct ExportJournal {
    paths: ClipTrimPaths,
    journal_path: PathBuf,
    mutex_timeout_ms: u32,
    sync: Mutex<()>,
    cross_process_mutex: Option<CrossProcessMutex>,
    last_error: RwLock<Option<String>>,
    /// テスト用: 読み込み系で使う寛容経路を強制しないフラグは持たない。
    disposed: AtomicBool,
}

impl ExportJournal {
    /// `mutex_timeout_ms` は 0 より大きい値が必要（C# と同じ検査）。
    pub fn new(paths: ClipTrimPaths, mutex_timeout_ms: Option<u32>) -> io::Result<Self> {
        let timeout = mutex_timeout_ms.unwrap_or(DEFAULT_MUTEX_TIMEOUT_MS);
        if timeout == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "mutexTimeout は 0 より大きい値が必要です",
            ));
        }
        let journal_path = paths.journal_file_path();
        let mutex = CrossProcessMutex::create(&get_mutex_name(&journal_path));
        Ok(Self {
            paths,
            journal_path,
            mutex_timeout_ms: timeout,
            sync: Mutex::new(()),
            cross_process_mutex: mutex,
            last_error: RwLock::new(None),
            disposed: AtomicBool::new(false),
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    pub fn journal_path(&self) -> &Path {
        &self.journal_path
    }

    pub fn mutex_timeout_ms(&self) -> u32 {
        self.mutex_timeout_ms
    }

    /// プロセス間 mutex を作れたか。false のときはプロセス内の lock だけで更新する。
    pub fn has_cross_process_mutex(&self) -> bool {
        self.cross_process_mutex.is_some()
    }

    /// 直近の更新・読み込みで起きた失敗の説明。成功した更新のあとは None に戻る。
    pub fn last_error(&self) -> Option<String> {
        self.last_error.read().unwrap().clone()
    }

    /// 参照用の寛容な読み込み。読めない場合は空として扱う。
    pub fn load(&self) -> Vec<ExportJournalEntry> {
        self.try_load().0
    }

    /// 参照用の寛容な読み込み。理由を (entries, error) で返す。
    pub fn try_load(&self) -> (Vec<ExportJournalEntry>, Option<String>) {
        let _lock = self.sync.lock().unwrap();
        self.try_load_core()
    }

    /// 記録を追加する。mutex を取得できない・既存の記録を安全に読めない場合は
    /// 何も書き換えずに `ExportJournalUnavailableError` を返す。
    pub fn add(&self, entry: ExportJournalEntry) -> JournalResult<()> {
        let _lock = self.sync.lock().unwrap();
        let owned = self.acquire_update_lock_or_throw()?;
        let result = (|| {
            let mut entries = self.load_for_update()?;
            entries.retain(|existing| !eq_opt_path(&existing.partial_path, &entry.partial_path));
            entries.push(entry);
            self.save_for_update(&entries)
        })();
        self.release_update_lock(owned);
        result
    }

    /// 記録を消す。mutex を取得できない・記録を読めない場合は何もせず last_error に残す。
    /// 書き込み自体に失敗した場合は `Err(WriteFailed)` として返す。
    pub fn remove(&self, partial_path: &str) -> JournalResult<()> {
        if partial_path.trim().is_empty() {
            return Ok(());
        }
        let _lock = self.sync.lock().unwrap();
        let owned = match self.try_acquire_update_lock() {
            Ok(owned) => owned,
            Err(failure) => {
                self.record_last_error_text(&failure);
                return Ok(());
            }
        };
        let result = (|| {
            let mut entries = match self.load_for_update() {
                Ok(entries) => entries,
                Err(e) => {
                    // 読めない記録を推測で消さない。
                    self.record_last_error(&e);
                    return Ok(());
                }
            };
            let before = entries.len();
            entries.retain(|existing| !eq_str_path(existing.partial_path.as_deref(), partial_path));
            if entries.len() == before {
                return Ok(());
            }
            self.save_for_update(&entries)
        })();
        self.release_update_lock(owned);
        result
    }

    /// アプリが作ったと確認できる残骸 partial を返す。記録と実体が一致しないものは記録から外す。
    /// 参照用の経路なのでエラーは返さない。書き戻しができるときだけ記録を整える。
    pub fn find_residual(&self, output_directory: &str) -> Vec<String> {
        if output_directory.trim().is_empty() {
            return Vec::new();
        }
        let full_directory = pathutil::full_path_string(output_directory);
        let _lock = self.sync.lock().unwrap();
        let mut residuals = Vec::new();
        let mut owned = false;
        let mut can_write_back = false;
        let mut entries;

        match self.try_acquire_update_lock() {
            Ok(o) => {
                owned = o;
                match self.load_for_update() {
                    Ok(e) => {
                        entries = e;
                        can_write_back = true;
                    }
                    Err(err) => {
                        self.record_last_error(&err);
                        entries = self.try_load_core().0;
                    }
                }
            }
            Err(failure) => {
                self.record_last_error_text(&failure);
                entries = self.try_load_core().0;
            }
        }

        let mut changed = false;
        entries.retain(|entry| {
            let Some(partial) = entry.partial_path.as_deref() else {
                changed = true;
                return false;
            };
            if partial.trim().is_empty() {
                changed = true;
                return false;
            }
            if !Self::is_in_directory(&entry.output_directory, &full_directory) {
                // 他のディレクトリの記録は、そのドライブが一時的に見えなくても
                // ここでは存在確認しない（記録を恒久に失わない）。
                return true;
            }
            match std::fs::metadata(partial) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    changed = true;
                    return false;
                }
                // 権限・共有違反・一時切断などで確認できないときは記録を残す。
                Err(_) => return true,
            }
            let keep = match win32::try_read_file_identity(Path::new(partial)) {
                Some(identity) => {
                    pathutil::eq_ignore_case(&identity.volume_serial, &entry.volume_serial)
                        && pathutil::eq_ignore_case(&identity.file_id, &entry.file_id)
                }
                None => false,
            };
            if keep {
                residuals.push(partial.to_string());
            } else {
                // 記録したファイル実体と違う（差し替え・アプリ外の作成物）。整理対象にしない。
                changed = true;
            }
            keep
        });

        if changed && can_write_back {
            match self.save_core(&entries) {
                Ok(()) => self.clear_last_error(),
                Err(e) => self.record_last_error_io(&e),
            }
        }

        self.release_update_lock(owned);
        residuals
    }

    /// 古い記録を落とす。存在しないファイルの記録も同時に片付ける。
    /// 更新できないときは 0 を返し last_error に残す。
    pub fn prune(&self, max_age_ms: i64) -> i32 {
        let _lock = self.sync.lock().unwrap();
        let owned = match self.try_acquire_update_lock() {
            Ok(owned) => owned,
            Err(failure) => {
                self.record_last_error_text(&failure);
                return 0;
            }
        };
        let result = (|| {
            let mut entries = match self.load_for_update() {
                Ok(entries) => entries,
                Err(e) => {
                    self.record_last_error(&e);
                    return 0;
                }
            };
            let threshold = DateTimeOffset::utc_now().add_ms(-max_age_ms);
            let before = entries.len();
            entries.retain(|entry| {
                let Some(partial) = entry.partial_path.as_deref() else {
                    return false;
                };
                match std::fs::metadata(partial) {
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
                    // 一時的にアクセスできない場合でも、下の max_age_ms による期限切れは適用する。
                    Err(_) => {}
                }
                match dotnet_time::parse_o(Some(&entry.created_at)) {
                    Some(created) => created >= threshold,
                    None => false,
                }
            });
            let removed = before - entries.len();
            if removed == 0 {
                return 0;
            }
            match self.save_core(&entries) {
                Ok(()) => {
                    self.clear_last_error();
                    removed as i32
                }
                Err(e) => {
                    // 書き戻せていないので「消した」とは報告しない。
                    self.record_last_error_io(&e);
                    0
                }
            }
        })();
        self.release_update_lock(owned);
        result
    }

    fn try_load_core(&self) -> (Vec<ExportJournalEntry>, Option<String>) {
        if !self.journal_path.exists() {
            return (Vec::new(), None);
        }
        match atomic_json::read::<Vec<ExportJournalEntry>>(&self.journal_path) {
            Ok(Some(entries)) => (entries, None),
            Ok(None) => {
                let error = format!("記録ファイルが空です: {}", self.journal_path.display());
                self.record_last_error_text(&error);
                (Vec::new(), Some(error))
            }
            Err(e) => {
                let error = format!("{}: {}", io_error_name(&e), e);
                self.record_last_error_text(&error);
                (Vec::new(), Some(error))
            }
        }
    }

    /// 更新用の厳格な読み込み。ファイルが無ければ空でよい。
    fn load_for_update(&self) -> JournalResult<Vec<ExportJournalEntry>> {
        if !self.journal_path.exists() {
            return Ok(Vec::new());
        }
        let entries = match atomic_json::read::<Vec<ExportJournalEntry>>(&self.journal_path) {
            Ok(entries) => entries,
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData {
                    return Err(unavailable(
                        ExportJournalUnavailableReason::Corrupt,
                        format!(
                            "未完成出力の記録が壊れているため、既存の記録を上書きしません: {}（{}）",
                            self.journal_path.display(),
                            e
                        ),
                        &self.journal_path.to_string_lossy(),
                    ));
                }
                if !self.journal_path.exists() {
                    return Ok(Vec::new());
                }
                return Err(unavailable(
                    ExportJournalUnavailableReason::ReadFailed,
                    format!(
                        "未完成出力の記録を読めないため、既存の記録を上書きしません: {}（{}）",
                        self.journal_path.display(),
                        e
                    ),
                    &self.journal_path.to_string_lossy(),
                ));
            }
        };
        let Some(entries) = entries else {
            return Err(unavailable(
                ExportJournalUnavailableReason::Corrupt,
                format!(
                    "未完成出力の記録が空のため、既存の記録を上書きしません: {}",
                    self.journal_path.display()
                ),
                &self.journal_path.to_string_lossy(),
            ));
        };
        for (index, entry) in entries.iter().enumerate() {
            // PartialPath は残骸を片付けるための必須項目。
            if entry
                .partial_path
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(unavailable(
                    ExportJournalUnavailableReason::Corrupt,
                    format!(
                        "未完成出力の記録 {} 件目が不完全なため、既存の記録を上書きしません: {}",
                        index + 1,
                        self.journal_path.display()
                    ),
                    &self.journal_path.to_string_lossy(),
                ));
            }
        }
        Ok(entries)
    }

    fn save_for_update(&self, entries: &[ExportJournalEntry]) -> JournalResult<()> {
        match self.save_core(entries) {
            Ok(()) => {
                self.clear_last_error();
                Ok(())
            }
            Err(e) => Err(unavailable(
                ExportJournalUnavailableReason::WriteFailed,
                format!(
                    "未完成出力の記録を書き込めませんでした: {}（{}）",
                    self.journal_path.display(),
                    e
                ),
                &self.journal_path.to_string_lossy(),
            )),
        }
    }

    fn save_core(&self, entries: &[ExportJournalEntry]) -> io::Result<()> {
        if entries.is_empty() {
            if self.journal_path.exists() {
                fs::remove_file(&self.journal_path)?;
            }
            return Ok(());
        }
        atomic_json::write(&self.journal_path, &entries.to_vec())
    }

    fn is_in_directory(output_directory: &str, full_directory: &str) -> bool {
        if output_directory.trim().is_empty() {
            return false;
        }
        pathutil::eq_ignore_case(
            &pathutil::full_path_string(output_directory),
            full_directory,
        )
    }

    /// 更新用の mutex を取得する。Ok(owned) が true のときだけ解放が必要。
    /// mutex を作れない環境ではプロセス内の lock だけで続行する（取得扱い）。
    fn try_acquire_update_lock(&self) -> Result<bool, String> {
        let Some(mutex) = &self.cross_process_mutex else {
            return Ok(false);
        };
        if self.disposed.load(Ordering::SeqCst) {
            return Err("未完成出力の記録の mutex が使用できません: disposed".to_string());
        }
        match mutex.try_wait(self.mutex_timeout_ms) {
            WaitOutcome::Acquired | WaitOutcome::Abandoned => Ok(true),
            WaitOutcome::Timeout => Err(format!(
                "他の処理が未完成出力の記録を更新中のため、更新を中止しました（待機 {} ms）。既存の記録は変更していません。",
                self.mutex_timeout_ms
            )),
            WaitOutcome::Failed => Err("未完成出力の記録の mutex が使用できません".to_string()),
        }
    }

    fn acquire_update_lock_or_throw(&self) -> JournalResult<bool> {
        match self.try_acquire_update_lock() {
            Ok(owned) => Ok(owned),
            Err(message) => {
                let reason = if message.contains("中止") {
                    ExportJournalUnavailableReason::MutexTimeout
                } else {
                    ExportJournalUnavailableReason::MutexUnavailable
                };
                Err(unavailable(
                    reason,
                    message,
                    &self.journal_path.to_string_lossy(),
                ))
            }
        }
    }

    fn release_update_lock(&self, owned: bool) {
        if !owned {
            return;
        }
        if let Some(mutex) = &self.cross_process_mutex {
            mutex.release();
        }
    }

    fn record_last_error(&self, e: &ExportJournalUnavailableError) {
        self.record_last_error_text(&format!("ExportJournalUnavailableException: {e}"));
    }

    fn record_last_error_io(&self, e: &io::Error) {
        self.record_last_error_text(&format!("{}: {}", io_error_name(e), e));
    }

    fn record_last_error_text(&self, message: &str) {
        *self.last_error.write().unwrap() = Some(message.to_string());
    }

    fn clear_last_error(&self) {
        *self.last_error.write().unwrap() = None;
    }
}

impl Drop for ExportJournal {
    fn drop(&mut self) {
        self.disposed.store(true, Ordering::SeqCst);
    }
}

fn io_error_name(e: &io::Error) -> &'static str {
    // C# の LastError は例外型名を含める（"IOException: ..." など）。
    match e.kind() {
        io::ErrorKind::InvalidData => "JsonException",
        io::ErrorKind::PermissionDenied => "UnauthorizedAccessException",
        _ => "IOException",
    }
}

fn eq_opt_path(a: &Option<String>, b: &Option<String>) -> bool {
    match (a.as_deref(), b.as_deref()) {
        (Some(x), Some(y)) => pathutil::eq_ignore_case(x, y),
        (None, None) => true,
        _ => false,
    }
}

fn eq_str_path(a: Option<&str>, b: &str) -> bool {
    a.map(|x| pathutil::eq_ignore_case(x, b)).unwrap_or(false)
}
