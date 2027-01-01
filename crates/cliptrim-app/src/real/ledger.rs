//! 保存済みの録画の控え（画面の Backend 専用。`%LOCALAPPDATA%\ClipTrim\app\saved.json`）。
//!
//! 片付け（元の録画の削除）には保存計画と実行結果が要る。C# 版はそれをメモリにしか
//! 持たず、アプリを閉じると片付けられなかった。Rust 版は保存が成功するたびに計画を
//! `app\plans\<planId>.json`（C# `PlanFile` と同じ形。cli `export --plan` でも読める）に、
//! 範囲・出力・盛り上がりの確認・照合の世代をここに控える。
//!
//! - 控えは「保存済みの印」と片付けの材料にすぎない。削除の可否は receipt（保存領域）を
//!   正本として storage の削除ゲートが決める（UI の控えは削除の根拠にしない。fail-closed）
//! - 元の録画が変わった（大きさ・更新時刻が違う）控えは無いものとして扱う
//! - 読めない控え・未知の版は読み取り専用として扱い、元のバイト列を残す（上書きしない）

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use cliptrim_storage::atomic_json;
use cliptrim_storage::paths::ClipTrimPaths;

const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedClip {
    pub range_id: String,
    pub output_path: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAttention {
    /// 映像 time_base の tick。
    pub at: i64,
    pub label: String,
    pub dismissed: bool,
}

/// 保存済みの録画 1 本の控え。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedRecord {
    pub source_path: String,
    pub size: i64,
    pub last_write_utc_ticks: i64,
    /// 映像 time_base（分子, 分母）。
    pub time_base: (i64, i64),
    pub duration_ticks: i64,
    /// 残した範囲（映像 tick、[start, end)）。
    pub ranges: Vec<(i64, i64)>,
    pub plan_id: String,
    pub plan_file: String,
    pub clips: Vec<SavedClip>,
    pub completed_at_utc_ticks: i64,
    /// 残すクリップの合計（保存結果の大きさ）。
    pub kept_bytes: i64,
    pub attention: Vec<SavedAttention>,
    /// 照合の世代。保存し直し・強検証の完了で進む。
    pub generation: u64,
    /// 再保存開始から新しい控えの確定まで、以前の計画を削除・検証に使わせない。
    #[serde(default)]
    pub pending_resave: bool,
    #[serde(default)]
    pub deleted: bool,
}

impl SavedRecord {
    /// 元の録画を消したときに空く容量。
    pub fn freed_bytes(&self) -> i64 {
        (self.size - self.kept_bytes).max(0)
    }

    pub fn attention_cleared(&self) -> bool {
        self.attention.iter().all(|a| a.dismissed)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LedgerFile {
    schema_version: i32,
    records: Vec<SavedRecord>,
}

struct LedgerState {
    records: Vec<SavedRecord>,
    by_path: HashMap<String, usize>,
}

impl LedgerState {
    fn new(records: Vec<SavedRecord>) -> Self {
        let by_path = path_index(&records);
        Self { records, by_path }
    }

    fn replace_records(&mut self, records: Vec<SavedRecord>) {
        self.by_path = path_index(&records);
        self.records = records;
    }
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_ascii_lowercase()
}

fn path_index(records: &[SavedRecord]) -> HashMap<String, usize> {
    let mut index = HashMap::with_capacity(records.len());
    for (position, record) in records.iter().enumerate() {
        index
            .entry(record.source_path.to_ascii_lowercase())
            .or_insert(position);
    }
    index
}

/// path 単位の書き込み排他を保持している印。参照できる間だけ、同じ録画の
/// `upsert` / `update` は待たされる。削除はこの印を使って、照合から削除済みの
/// 記録までを 1 つの臨界区間にする。
pub(crate) struct PathLockHeld {
    path: PathBuf,
    _private: (),
}

/// 控えの読み書き。書き込みは原子的（一時ファイル → 置き換え）。
pub struct Ledger {
    file: PathBuf,
    plans: PathBuf,
    records: Mutex<LedgerState>,
    path_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    load_problem: Option<String>,
}

fn same_path(a: &str, b: &Path) -> bool {
    a.eq_ignore_ascii_case(&b.to_string_lossy())
}

/// 読めない台帳のバイト列を別名へ控える。元の `saved.json` は動かさない。
/// 名前は内容の FNV-1a ハッシュなので、同じ破損ファイルで起動するたびに控えが増えない。
fn preserve_unreadable_copy(file: &Path) {
    let Ok(bytes) = fs::read(file) else {
        return;
    };
    let mut hash = 0xcbf29ce484222325u64;
    for byte in &bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let backup = file.with_file_name(format!("saved.unreadable-{hash:016x}.json"));
    if backup.exists() {
        return;
    }
    if fs::write(&backup, &bytes).is_ok()
        && let Ok(metadata) = fs::metadata(&backup)
    {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(true);
        let _ = fs::set_permissions(&backup, permissions);
    }
}

impl Ledger {
    pub fn open(paths: &ClipTrimPaths) -> Self {
        let dir = paths.base_directory().join("app");
        let file = dir.join("saved.json");
        let mut records = Vec::new();
        let mut load_problem = None;
        if file.exists() {
            match atomic_json::read::<LedgerFile>(&file) {
                Ok(Some(f)) if f.schema_version == SCHEMA_VERSION => records = f.records,
                Ok(Some(f)) => {
                    load_problem = Some(format!("未知の版 {} の保存履歴です", f.schema_version));
                }
                Ok(None) => {
                    load_problem = Some("保存履歴が空のファイルです".to_string());
                }
                Err(error) => {
                    load_problem = Some(format!("保存履歴を読めませんでした: {error}"));
                }
            }
            if load_problem.is_some() {
                preserve_unreadable_copy(&file);
            }
        }
        Self {
            file,
            plans: dir.join("plans"),
            records: Mutex::new(LedgerState::new(records)),
            path_locks: Mutex::new(HashMap::new()),
            load_problem,
        }
    }

    /// 開くときに読めなかった理由。Some の間は書き込まない。
    pub fn load_problem(&self) -> Option<&str> {
        self.load_problem.as_deref()
    }

    fn ensure_writable(&self) -> io::Result<()> {
        match &self.load_problem {
            None => Ok(()),
            Some(problem) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{problem}。既存の保存履歴を守るため書き込みません"),
            )),
        }
    }

    /// 計画ファイルの置き場所。
    pub fn plan_path(&self, plan_id: &str) -> PathBuf {
        self.plans.join(format!("{plan_id}.json"))
    }

    fn save(&self, records: &[SavedRecord]) -> io::Result<()> {
        let file = LedgerFile {
            schema_version: SCHEMA_VERSION,
            records: records.to_vec(),
        };
        atomic_json::write(&self.file, &file)
    }

    /// その録画の控え（元の録画が同じ大きさ・更新時刻のものだけ）。
    pub fn get(&self, path: &Path, size: i64, last_write_utc_ticks: i64) -> Option<SavedRecord> {
        self.get_including_pending(path, size, last_write_utc_ticks)
            .filter(|r| !r.pending_resave)
    }

    pub(super) fn get_including_pending(
        &self,
        path: &Path,
        size: i64,
        last_write_utc_ticks: i64,
    ) -> Option<SavedRecord> {
        let state = self.records.lock().unwrap();
        let record = state
            .by_path
            .get(&path_key(path))
            .and_then(|index| state.records.get(*index))?;
        (record.size == size && record.last_write_utc_ticks == last_write_utc_ticks)
            .then(|| record.clone())
    }

    /// パスだけで探す（削除済みの確認など）。
    pub fn get_by_path(&self, path: &Path) -> Option<SavedRecord> {
        let state = self.records.lock().unwrap();
        state
            .by_path
            .get(&path_key(path))
            .and_then(|index| state.records.get(*index))
            .filter(|r| !r.pending_resave)
            .cloned()
    }

    /// 古い強検証を先に無効化する。出力後の容量不足・異常終了でも復活させない。
    pub(super) fn begin_resave(&self, path: &Path, size: i64, mtime: i64) -> io::Result<()> {
        self.with_path_lock(path, |held| {
            let Some(record) = self.get_including_pending(path, size, mtime) else {
                return Ok(());
            };
            if record.deleted {
                return Err(io::Error::other("元の録画を削除済みです"));
            }
            if !record.pending_resave {
                self.update_while_locked(held, |r| {
                    r.pending_resave = true;
                    r.generation += 1;
                })?;
            }
            Ok(())
        })
    }

    #[cfg(test)]
    pub fn all(&self) -> Vec<SavedRecord> {
        self.records.lock().unwrap().records.clone()
    }

    fn path_mutex(&self, path: &Path) -> Arc<Mutex<()>> {
        self.path_locks
            .lock()
            .unwrap()
            .entry(path_key(path))
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// 同じ録画の書き込みを直列にする。長い待ち（削除の共有違反の再試行）は
    /// この外に置き、待っている間も他の更新を止めない。
    pub(crate) fn with_path_lock<R>(&self, path: &Path, f: impl FnOnce(&PathLockHeld) -> R) -> R {
        let lock = self.path_mutex(path);
        let _guard = lock.lock().unwrap();
        let held = PathLockHeld {
            path: path.to_path_buf(),
            _private: (),
        };
        f(&held)
    }

    pub(crate) fn update_while_locked(
        &self,
        held: &PathLockHeld,
        f: impl FnOnce(&mut SavedRecord),
    ) -> io::Result<Option<SavedRecord>> {
        self.update_inner(&held.path, f)
    }

    fn upsert_inner(&self, mut record: SavedRecord) -> io::Result<SavedRecord> {
        self.ensure_writable()?;
        let mut state = self.records.lock().unwrap();
        let mut next = state.records.clone();
        let path = PathBuf::from(&record.source_path);
        let mut prev = 0;
        let mut was_deleted = false;
        for r in next.iter().filter(|r| same_path(&r.source_path, &path)) {
            prev = prev.max(r.generation);
            was_deleted |= r.deleted
                && r.size == record.size
                && r.last_write_utc_ticks == record.last_write_utc_ticks;
        }
        record.generation = record.generation.max(prev + 1);
        record.deleted |= was_deleted;
        next.retain(|r| !same_path(&r.source_path, &path));
        next.push(record.clone());
        self.save(&next)?;
        state.replace_records(next);
        Ok(record)
    }

    fn update_inner(
        &self,
        path: &Path,
        f: impl FnOnce(&mut SavedRecord),
    ) -> io::Result<Option<SavedRecord>> {
        self.ensure_writable()?;
        let mut state = self.records.lock().unwrap();
        let mut next = state.records.clone();
        let Some(r) = next.iter_mut().find(|r| same_path(&r.source_path, path)) else {
            return Ok(None);
        };
        f(r);
        let out = r.clone();
        self.save(&next)?;
        state.replace_records(next);
        Ok(Some(out))
    }

    /// 控えを足す・置き換える（同じ録画の古い控えは消す）。世代は前の控えより必ず進める。
    /// 書き込めたときだけメモリへ反映する（画面と再起動後の履歴が食い違わないように）。
    pub fn upsert(&self, record: SavedRecord) -> io::Result<SavedRecord> {
        let path = PathBuf::from(&record.source_path);
        self.with_path_lock(&path, |_| self.upsert_inner(record))
    }

    /// 控えを書き換える。見つからなければ何もしない。
    /// 書き込めたときだけメモリへ反映する。
    pub fn update(
        &self,
        path: &Path,
        f: impl FnOnce(&mut SavedRecord),
    ) -> io::Result<Option<SavedRecord>> {
        self.with_path_lock(path, |_| self.update_inner(path, f))
    }
}

#[cfg(test)]
pub(super) static TEST_STREAM_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn record(path: &str) -> SavedRecord {
        SavedRecord {
            source_path: path.to_string(),
            size: 100,
            last_write_utc_ticks: 7,
            time_base: (1, 15360),
            duration_ticks: 15360 * 10,
            ranges: vec![(0, 15360)],
            plan_id: "p".into(),
            plan_file: "p.json".into(),
            clips: Vec::new(),
            completed_at_utc_ticks: 0,
            kept_bytes: 30,
            attention: vec![SavedAttention {
                at: 15360 * 5,
                label: "x".into(),
                dismissed: false,
            }],
            generation: 0,
            pending_resave: false,
            deleted: false,
        }
    }

    #[test]
    fn upsert_get_update_and_reload() {
        let dir = std::env::temp_dir().join(format!("cliptrim-ledger-{}", uuid::Uuid::new_v4()));
        let paths = ClipTrimPaths::from_root(&dir);
        let ledger = Ledger::open(&paths);
        let a = ledger.upsert(record(r"D:\obs\a.mp4")).unwrap();
        assert_eq!(a.generation, 1);
        let a2 = ledger.upsert(record(r"D:\OBS\A.mp4")).unwrap();
        assert_eq!(a2.generation, 2, "保存し直すと世代が進む");
        assert_eq!(ledger.all().len(), 1, "同じ録画の古い控えは消す");
        assert!(ledger.get(Path::new(r"D:\obs\a.mp4"), 100, 7).is_some());
        assert!(
            ledger.get(Path::new(r"D:\obs\a.mp4"), 101, 7).is_none(),
            "録画が変わったら無いもの"
        );
        ledger
            .update(Path::new(r"D:\obs\a.mp4"), |r| {
                r.attention[0].dismissed = true
            })
            .unwrap();
        let reopened = Ledger::open(&paths);
        let r = reopened.get_by_path(Path::new(r"D:\obs\a.mp4")).unwrap();
        assert!(r.attention_cleared());
        assert_eq!(r.freed_bytes(), 70);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_paths(tag: &str) -> (PathBuf, ClipTrimPaths) {
        let dir =
            std::env::temp_dir().join(format!("cliptrim-ledger-{tag}-{}", uuid::Uuid::new_v4()));
        let paths = ClipTrimPaths::from_root(&dir);
        std::fs::create_dir_all(paths.base_directory().join("app")).unwrap();
        (dir, paths)
    }

    #[test]
    fn upsert_after_delete_keeps_deleted_marker() {
        let (dir, paths) = temp_paths("deleted-resave");
        let ledger = Ledger::open(&paths);
        let path = Path::new(r"D:\obs\a.mp4");
        ledger.upsert(record(r"D:\obs\a.mp4")).unwrap();
        ledger.update(path, |r| r.deleted = true).unwrap();

        let mut resaved = record(r"D:\obs\a.mp4");
        resaved.plan_id = "resaved".into();
        let written = ledger.upsert(resaved).unwrap();

        assert!(written.deleted, "削除済みの実体を未削除へ戻さない");
        assert_eq!(written.generation, 2);
        assert!(ledger.get_by_path(path).unwrap().deleted);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn upsert_after_delete_with_different_entity_key_starts_undeleted() {
        for (tag, size, last_write) in [("size", 101, 7), ("mtime", 100, 8)] {
            let (dir, paths) = temp_paths(tag);
            let ledger = Ledger::open(&paths);
            let path = Path::new(r"D:\obs\a.mp4");
            ledger.upsert(record(r"D:\obs\a.mp4")).unwrap();
            ledger.update(path, |r| r.deleted = true).unwrap();

            let mut replacement = record(r"D:\obs\a.mp4");
            replacement.plan_id = format!("replacement-{tag}");
            replacement.size = size;
            replacement.last_write_utc_ticks = last_write;
            let written = ledger.upsert(replacement).unwrap();

            assert!(!written.deleted, "別実体へ削除済みを引き継がない");
            assert!(!ledger.get_by_path(path).unwrap().deleted);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn unknown_version_is_read_only_and_preserves_existing_bytes() {
        let (dir, paths) = temp_paths("unknown");
        let file = paths.base_directory().join("app").join("saved.json");
        let original = br#"{"schemaVersion":999,"records":[]}"#;
        std::fs::write(&file, original).unwrap();

        let ledger = Ledger::open(&paths);
        assert!(ledger.load_problem().is_some());
        assert!(ledger.upsert(record(r"D:\obs\a.mp4")).is_err());
        assert!(ledger.all().is_empty(), "読めない台帳を空として扱わない");
        assert_eq!(
            std::fs::read(&file).unwrap(),
            original,
            "元の台帳を上書きしない"
        );
        assert!(
            std::fs::read_dir(file.parent().unwrap())
                .unwrap()
                .flatten()
                .any(|e| e
                    .file_name()
                    .to_string_lossy()
                    .starts_with("saved.unreadable-")),
            "読めない台帳の退避を残す"
        );

        let reopened = Ledger::open(&paths);
        assert!(reopened.load_problem().is_some());
        assert_eq!(std::fs::read(&file).unwrap(), original);
        let _ = std::fs::remove_dir_all(dir);
    }

    struct FactoryReset;

    impl Drop for FactoryReset {
        fn drop(&mut self) {
            cliptrim_storage::atomic_json::set_temp_stream_factory(None);
        }
    }

    #[test]
    fn failed_write_does_not_change_memory_or_existing_file() {
        let _exclusive = TEST_STREAM_LOCK.lock().unwrap();
        let (dir, paths) = temp_paths("write-fail");
        let ledger = Ledger::open(&paths);
        ledger.upsert(record(r"D:\obs\a.mp4")).unwrap();
        let file = paths.base_directory().join("app").join("saved.json");
        let before = std::fs::read(&file).unwrap();

        let root = paths.base_directory().to_path_buf();
        let _reset = FactoryReset;
        cliptrim_storage::atomic_json::set_temp_stream_factory(Some(std::sync::Arc::new(
            move |path: &Path| {
                if path.starts_with(&root) {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::StorageFull,
                        "simulated full disk",
                    ))
                } else {
                    cliptrim_storage::atomic_json::open_exclusive_write(path)
                        .map(|f| Box::new(f) as Box<dyn cliptrim_storage::atomic_json::TempWrite>)
                }
            },
        )));

        let mut second = record(r"D:\obs\b.mp4");
        second.plan_id = "second".into();
        assert!(ledger.upsert(second).is_err(), "満杯の書き込み失敗");
        assert_eq!(ledger.all().len(), 1, "メモリだけ成功にしない");
        assert_eq!(
            std::fs::read(&file).unwrap(),
            before,
            "既存の台帳を壊さない"
        );
        drop(_reset);

        let reopened = Ledger::open(&paths);
        assert_eq!(reopened.all().len(), 1, "再起動時も書けた分だけを表示する");
        assert!(reopened.get_by_path(Path::new(r"D:\obs\b.mp4")).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn path_index_preserves_first_match_order_and_ascii_case_folding() {
        let first = record(r"D:\obs\Same.mp4");
        let mut second = record(r"D:\OBS\same.mp4");
        second.plan_id = "second".into();
        let index = path_index(&[first, second]);
        assert_eq!(index.len(), 1);
        assert_eq!(
            index[r"d:\obs\same.mp4"], 0,
            "線形 find と同じく先に入った方を返す"
        );
    }
}
