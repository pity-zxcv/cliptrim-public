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
//! - 読めない控えは空として開く（学習・編集を止めない）

use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

/// 控えの読み書き。書き込みは原子的（一時ファイル → 置き換え）。
pub struct Ledger {
    file: PathBuf,
    plans: PathBuf,
    records: Mutex<Vec<SavedRecord>>,
}

fn same_path(a: &str, b: &Path) -> bool {
    a.eq_ignore_ascii_case(&b.to_string_lossy())
}

impl Ledger {
    pub fn open(paths: &ClipTrimPaths) -> Self {
        let dir = paths.base_directory().join("app");
        let file = dir.join("saved.json");
        let records = atomic_json::read::<LedgerFile>(&file)
            .ok()
            .flatten()
            .filter(|f| f.schema_version == SCHEMA_VERSION)
            .map(|f| f.records)
            .unwrap_or_default();
        Self {
            file,
            plans: dir.join("plans"),
            records: Mutex::new(records),
        }
    }

    /// 計画ファイルの置き場所。
    pub fn plan_path(&self, plan_id: &str) -> PathBuf {
        self.plans.join(format!("{plan_id}.json"))
    }

    fn save(&self, records: &[SavedRecord]) {
        let file = LedgerFile {
            schema_version: SCHEMA_VERSION,
            records: records.to_vec(),
        };
        if let Err(e) = atomic_json::write(&self.file, &file) {
            eprintln!("saved.json を書けませんでした: {e}");
        }
    }

    /// その録画の控え（元の録画が同じ大きさ・更新時刻のものだけ）。
    pub fn get(&self, path: &Path, size: i64, last_write_utc_ticks: i64) -> Option<SavedRecord> {
        self.records
            .lock()
            .unwrap()
            .iter()
            .find(|r| {
                same_path(&r.source_path, path)
                    && r.size == size
                    && r.last_write_utc_ticks == last_write_utc_ticks
            })
            .cloned()
    }

    /// パスだけで探す（削除済みの確認など）。
    pub fn get_by_path(&self, path: &Path) -> Option<SavedRecord> {
        self.records
            .lock()
            .unwrap()
            .iter()
            .find(|r| same_path(&r.source_path, path))
            .cloned()
    }

    #[cfg(test)]
    pub fn all(&self) -> Vec<SavedRecord> {
        self.records.lock().unwrap().clone()
    }

    /// 控えを足す・置き換える（同じ録画の古い控えは消す）。世代は前の控えより必ず進める。
    pub fn upsert(&self, mut record: SavedRecord) -> SavedRecord {
        let mut records = self.records.lock().unwrap();
        let path = PathBuf::from(&record.source_path);
        let prev = records
            .iter()
            .filter(|r| same_path(&r.source_path, &path))
            .map(|r| r.generation)
            .max()
            .unwrap_or(0);
        record.generation = record.generation.max(prev + 1);
        records.retain(|r| !same_path(&r.source_path, &path));
        records.push(record.clone());
        self.save(&records);
        record
    }

    /// 控えを書き換える。見つからなければ何もしない。
    pub fn update(&self, path: &Path, f: impl FnOnce(&mut SavedRecord)) -> Option<SavedRecord> {
        let mut records = self.records.lock().unwrap();
        let r = records
            .iter_mut()
            .find(|r| same_path(&r.source_path, path))?;
        f(r);
        let out = r.clone();
        self.save(&records);
        Some(out)
    }
}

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
            deleted: false,
        }
    }

    #[test]
    fn upsert_get_update_and_reload() {
        let dir = std::env::temp_dir().join(format!("cliptrim-ledger-{}", uuid::Uuid::new_v4()));
        let paths = ClipTrimPaths::from_root(&dir);
        let ledger = Ledger::open(&paths);
        let a = ledger.upsert(record(r"D:\obs\a.mp4"));
        assert_eq!(a.generation, 1);
        let a2 = ledger.upsert(record(r"D:\OBS\A.mp4"));
        assert_eq!(a2.generation, 2, "保存し直すと世代が進む");
        assert_eq!(ledger.all().len(), 1, "同じ録画の古い控えは消す");
        assert!(ledger.get(Path::new(r"D:\obs\a.mp4"), 100, 7).is_some());
        assert!(
            ledger.get(Path::new(r"D:\obs\a.mp4"), 101, 7).is_none(),
            "録画が変わったら無いもの"
        );
        ledger.update(Path::new(r"D:\obs\a.mp4"), |r| {
            r.attention[0].dismissed = true
        });
        let reopened = Ledger::open(&paths);
        let r = reopened.get_by_path(Path::new(r"D:\obs\a.mp4")).unwrap();
        assert!(r.attention_cleared());
        assert_eq!(r.freed_bytes(), 70);
        let _ = std::fs::remove_dir_all(dir);
    }
}
