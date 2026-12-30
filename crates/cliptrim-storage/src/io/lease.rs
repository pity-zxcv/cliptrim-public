//! 編集中の元動画を共有読み取りで保持し、他プロセスからの書き込み・削除を防ぐ
//! （C# `SourceFileLease` / `SourceFileLeaseManager`、technical-spec §9）。
//!
//! 開くときのアクセス権は読み取りだけで、共有は `FILE_SHARE_READ`。
//! このプロセス内では 1 パスにつき 1 保持に制限する。

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::pathutil;
use crate::win32::{self, Win32FileIdentity};

/// 元動画の読み取り保持に失敗した理由（C# `SourceLeaseFailure`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLeaseFailure {
    /// 取得できた。
    None = 0,
    /// パスが空・不正。
    PathInvalid = 1,
    /// ファイルが無い。
    NotFound = 2,
    /// 他プロセスが書き込み・削除で開いている（録画中など）。
    InUse = 3,
    /// 読み取り権限が無い。
    AccessDenied = 4,
    /// このプロセスで既に同じファイルを保持している。
    AlreadyHeld = 5,
    /// その他の I/O エラー。
    Unknown = 6,
}

/// 読み取り保持の取得結果（C# `SourceLeaseResult`）。
pub struct SourceLeaseResult {
    pub lease: Option<SourceFileLease>,
    pub failure: SourceLeaseFailure,
    pub message: Option<String>,
}

impl SourceLeaseResult {
    /// 成功したか（`lease` をマネージャーに移した呼び出しでは failure で判定する）。
    pub fn succeeded(&self) -> bool {
        self.lease.is_some() || self.failure == SourceLeaseFailure::None
    }

    fn success(lease: SourceFileLease) -> Self {
        Self {
            lease: Some(lease),
            failure: SourceLeaseFailure::None,
            message: None,
        }
    }

    fn fail(failure: SourceLeaseFailure, message: String) -> Self {
        Self {
            lease: None,
            failure,
            message: Some(message),
        }
    }
}

/// プロセス内の保持レジストリ（フルパス → 保持の指標）。
fn registry() -> &'static Mutex<HashMap<String, usize>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_lease_id() -> usize {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// 元動画の共有読み取り保持（C# `SourceFileLease`）。
pub struct SourceFileLease {
    path: String,
    identity: Option<Win32FileIdentity>,
    stream: Option<File>,
    id: usize,
    disposed: AtomicBool,
}

impl SourceFileLease {
    /// 保持しているファイルのフルパス。
    pub fn path(&self) -> &str {
        &self.path
    }

    /// 取得時点のファイル実体（失敗して取れない場合は None）。
    pub fn identity(&self) -> Option<&Win32FileIdentity> {
        self.identity.as_ref()
    }

    /// 保持中か。
    pub fn is_held(&self) -> bool {
        !self.disposed.load(Ordering::SeqCst) && self.stream.is_some()
    }

    /// 元動画を共有読み取りで保持する。二重取得はせず、失敗理由を戻り値で返す。
    pub fn try_acquire(path: &str) -> SourceLeaseResult {
        if path.trim().is_empty() {
            return SourceLeaseResult::fail(
                SourceLeaseFailure::PathInvalid,
                "元動画のパスが空です".to_string(),
            );
        }
        if path.chars().any(|c| c == '\0') {
            return SourceLeaseResult::fail(
                SourceLeaseFailure::PathInvalid,
                format!("元動画のパスが不正です: {path}"),
            );
        }
        let full_path = pathutil::full_path_string(path);

        {
            let map = registry().lock().unwrap();
            if map.contains_key(&full_path.to_lowercase()) {
                return SourceLeaseResult::fail(
                    SourceLeaseFailure::AlreadyHeld,
                    format!("この元動画は既に読み取り保持しています: {full_path}"),
                );
            }
        }

        // FileAccess.Read + FileShare.Read: 他プロセスは読み取りだけ許され、
        // 書き込み・削除・切り詰めは共有違反で失敗する。
        let stream = match OpenOptions::new()
            .read(true)
            .share_mode(0x00000001)
            .open(&full_path)
        {
            Ok(stream) => stream,
            Err(e) => {
                return SourceLeaseResult::fail(
                    match e.kind() {
                        io::ErrorKind::NotFound => SourceLeaseFailure::NotFound,
                        io::ErrorKind::PermissionDenied => SourceLeaseFailure::AccessDenied,
                        _ if win32::is_sharing_violation(&e) => SourceLeaseFailure::InUse,
                        _ => SourceLeaseFailure::Unknown,
                    },
                    match e.kind() {
                        io::ErrorKind::NotFound => {
                            format!("元動画が見つかりません: {full_path}")
                        }
                        io::ErrorKind::PermissionDenied => {
                            format!("元動画を読み取る権限がありません: {full_path}（{e}）")
                        }
                        _ if win32::is_sharing_violation(&e) => format!(
                            "他のアプリが書き込み中のため開けません（録画中の可能性があります）。録画の終了を待ってから開いてください: {full_path}"
                        ),
                        _ => format!("元動画を開けません: {full_path}（{e}）"),
                    },
                );
            }
        };

        // 実体情報が取れなくても保持そのものは有効。
        let identity = win32::try_read_file_identity(std::path::Path::new(&full_path));

        let id = next_lease_id();
        registry()
            .lock()
            .unwrap()
            .insert(full_path.to_lowercase(), id);

        SourceLeaseResult::success(Self {
            path: full_path,
            identity,
            stream: Some(stream),
            id,
            disposed: AtomicBool::new(false),
        })
    }

    /// このプロセスが保持しているか。
    pub fn is_held_by_this_process(path: &str) -> bool {
        if path.trim().is_empty() {
            return false;
        }
        let full_path = pathutil::full_path_string(path);
        registry()
            .lock()
            .unwrap()
            .contains_key(&full_path.to_lowercase())
    }

    /// 保持を解除する。
    pub fn release(&mut self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        let key = self.path.to_lowercase();
        let mut map = registry().lock().unwrap();
        if map.get(&key) == Some(&self.id) {
            map.remove(&key);
        }
        drop(map);
        self.stream = None;
    }
}

impl Drop for SourceFileLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// 編集中の元動画 1 本の読み取り保持を管理する（C# `SourceFileLeaseManager`）。
/// ファイルの切り替えでは必ず前の保持を閉じてから次の保持を取る。
#[derive(Default)]
pub struct SourceFileLeaseManager {
    current: Mutex<Option<SourceFileLease>>,
}

impl SourceFileLeaseManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 現在保持しているファイルのパス（保持していないときは None）。
    pub fn current_path(&self) -> Option<String> {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .map(|l| l.path().to_string())
    }

    /// 保持中か。
    pub fn is_held(&self) -> bool {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .map(|l| l.is_held())
            .unwrap_or(false)
    }

    /// 指定の元動画を保持する。別のファイルを保持している場合は先に閉じる。
    /// 取得に失敗した場合も前の保持は閉じた状態になる。
    /// 成功した保持はマネージャーが持つ（`current_identity` で参照できる）。
    /// 戻り値の `lease` は常に None で、`failure`/`message` が成否を表す。
    pub fn acquire(&self, path: &str) -> SourceLeaseResult {
        let mut current = self.current.lock().unwrap();
        *current = None;
        let result = SourceFileLease::try_acquire(path);
        if let Some(lease) = result.lease {
            *current = Some(lease);
        }
        SourceLeaseResult {
            lease: None,
            failure: result.failure,
            message: result.message,
        }
    }

    /// 現在の保持の実体識別（保持していない・取得に失敗していたら None）。
    pub fn current_identity(&self) -> Option<Win32FileIdentity> {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|l| l.identity().cloned())
    }

    /// 現在の保持への参照で処理を行う。
    pub fn with_current<R>(&self, f: impl FnOnce(&SourceFileLease) -> R) -> Option<R> {
        self.current.lock().unwrap().as_ref().map(f)
    }

    /// 保持を解除する。保持していなくても成功する。
    pub fn release(&self) {
        *self.current.lock().unwrap() = None;
    }
}
