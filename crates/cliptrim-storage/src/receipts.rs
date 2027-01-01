//! 保存・検証の記録（`OutputReceipt`）の永続化（C# `OutputReceiptStore` /
//! `ReceiptMaintenanceService`）。64bit 整数は JSON 文字列で保存する。
//!
//! 元動画のパスは `OutputReceipt` の公開契約に無いため、保存側で任意の追加情報として
//! 記録する（schemaVersion 1 のまま、無い記録は null として読める）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::atomic_json;
use crate::domain::{OutputReceipt, VerificationLevel};
use crate::dotnet_time::{self, DateTimeOffset};
use crate::paths::ClipTrimPaths;
use crate::pathutil;

const SCHEMA_VERSION: i32 = 1;

/// receipt 整理の結果（C# `ReceiptCleanupReport`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptCleanupReport {
    pub scanned: i32,
    pub removed: i32,
    pub kept_output_exists: i32,
    pub kept_source_exists: i32,
    pub kept_too_new: i32,
    pub kept_unreadable: i32,
    pub removed_receipts: Vec<String>,
    pub older_than: DateTimeOffset,
}

impl ReceiptCleanupReport {
    /// ログ用の 1 行説明（C# `Summary` と同じ文）。
    pub fn summary(&self) -> String {
        format!(
            "receipt 整理: 走査 {} 件 / 削除 {} 件 / 保持（出力あり {}・元動画あり {}・新しい {}・判断不能 {}）",
            self.scanned,
            self.removed,
            self.kept_output_exists,
            self.kept_source_exists,
            self.kept_too_new,
            self.kept_unreadable
        )
    }
}

/// receipt の保存先（C# `OutputReceiptStore`）。
pub struct OutputReceiptStore {
    paths: ClipTrimPaths,
    /// 記録の読み書きを直列化する（読んで → 書く の間に別の読み書きが挟まらないように）。
    gate: Mutex<()>,
}

impl OutputReceiptStore {
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        fs::create_dir_all(paths.receipts_directory())?;
        Ok(Self {
            paths,
            gate: Mutex::new(()),
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    /// receipt のファイルパス（`receipts/{sanitize(planId)}_{rangeId:N}.json`）。
    pub fn get_path(&self, plan_id: &str, range_id: Uuid) -> PathBuf {
        let safe_plan = pathutil::sanitize_file_name(plan_id);
        self.paths
            .receipts_directory()
            .join(format!("{safe_plan}_{}.json", range_id.simple()))
    }

    /// receipt を保存する（元動画パスは既存の記録から引き継ぐ）。
    pub fn save(&self, receipt: &OutputReceipt) -> io::Result<()> {
        self.save_core(receipt, None)
    }

    /// 元動画のパスも一緒に記録する（強検証後の更新など、元動画が分かる場面で使う）。
    pub fn save_with_source(
        &self,
        receipt: &OutputReceipt,
        source_path: Option<&str>,
    ) -> io::Result<()> {
        self.save_core(receipt, source_path)
    }

    /// 記録が `expected` と同一のままなら Strong へ引き上げる（比較と書き込みを
    /// 同じロック内で行う）。強検証の開始後に同じ計画・範囲で保存し直された
    /// 別出力の receipt を、古い検証結果で Strong にしてしまう競合を防ぐ。
    pub fn promote_to_strong(
        &self,
        expected: &OutputReceipt,
        source_path: Option<&str>,
    ) -> io::Result<()> {
        let _lock = self.gate.lock().unwrap();
        let path = self.get_path(&expected.plan_id, expected.range_id);
        let record: OutputReceiptFile = atomic_json::read(&path)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "strong verification target receipt is missing",
            )
        })?;
        if !Self::record_matches_key(&record, &expected.plan_id, expected.range_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "receipt key does not match its file name",
            ));
        }
        let current = Self::to_receipt(&record);
        if !same_receipt_snapshot(&current, expected) {
            return Err(io::Error::other(
                "receipt changed after strong verification started",
            ));
        }
        let upgraded = OutputReceipt {
            verified_level: VerificationLevel::Strong,
            verified: true,
            ..current
        };
        let resolved_source = match source_path {
            Some(p) if !p.trim().is_empty() => {
                Some(pathutil::full_path(p).to_string_lossy().into_owned())
            }
            _ => Self::read_existing_source_path(&path),
        };
        atomic_json::write(&path, &Self::to_file(&upgraded, resolved_source))
    }

    /// receipt を読む。読めない記録は「無いもの」として扱う（ファイルは消さない。
    /// 削除判定側は記録不足として拒否する fail-closed）。
    pub fn try_load(&self, plan_id: &str, range_id: Uuid) -> Option<OutputReceipt> {
        let _lock = self.gate.lock().unwrap();
        let path = self.get_path(plan_id, range_id);
        let record: OutputReceiptFile = atomic_json::read(&path).ok()??;
        Self::record_matches_key(&record, plan_id, range_id).then(|| Self::to_receipt(&record))
    }

    /// 記録に残した元動画のパスを返す（記録が無い・旧形式のときは None）。
    pub fn try_get_source_path(&self, plan_id: &str, range_id: Uuid) -> Option<String> {
        let _lock = self.gate.lock().unwrap();
        let path = self.get_path(plan_id, range_id);
        let record: OutputReceiptFile = atomic_json::read(&path).ok()??;
        if !Self::record_matches_key(&record, plan_id, range_id) {
            return None;
        }
        record.source_path.filter(|p| !p.trim().is_empty())
    }

    /// すべての receipt。読めない記録は無視する。
    pub fn load_all(&self) -> Vec<OutputReceipt> {
        let _lock = self.gate.lock().unwrap();
        let mut receipts = Vec::new();
        let dir = self.paths.receipts_directory();
        if !dir.exists() {
            return receipts;
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false)
                    && let Ok(Some(record)) = atomic_json::read::<OutputReceiptFile>(&path)
                    && self.matches_path(&record, &path)
                {
                    receipts.push(Self::to_receipt(&record));
                }
            }
        }
        receipts
    }

    /// 元動画と出力の両方が存在しない古い記録を整理する。削除件数を返す。
    pub fn cleanup(&self, older_than: DateTimeOffset) -> i32 {
        self.cleanup_with_report(older_than).removed
    }

    /// 整理の判断材料まで返す版。削除するのは次のすべてを満たす記録だけ:
    /// 1. CommittedAt が読めて基準時刻より前（新しい記録は消さない）
    /// 2. CommittedAt が未来でない
    /// 3. 出力パスが存在しない
    /// 4. 元動画パスが記録されている場合は、その元動画も存在しない
    ///
    /// 壊れた JSON・必須項目が読めない記録は消さない。削除に失敗した記録も残す。
    pub fn cleanup_with_report(&self, older_than: DateTimeOffset) -> ReceiptCleanupReport {
        let _lock = self.gate.lock().unwrap();
        let mut removed_paths = Vec::new();
        let mut scanned = 0;
        let mut kept_output_exists = 0;
        let mut kept_source_exists = 0;
        let mut kept_too_new = 0;
        let mut kept_unreadable = 0;
        let dir = self.paths.receipts_directory();
        if !dir.exists() {
            return ReceiptCleanupReport {
                scanned: 0,
                removed: 0,
                kept_output_exists: 0,
                kept_source_exists: 0,
                kept_too_new: 0,
                kept_unreadable: 0,
                removed_receipts: removed_paths,
                older_than,
            };
        }

        let now = DateTimeOffset::now();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.extension().map(|e| e == "json").unwrap_or(false) {
                    continue;
                }
                scanned += 1;
                let record: Option<OutputReceiptFile> = match atomic_json::read(&path) {
                    Ok(record) => record,
                    Err(_) => {
                        kept_unreadable += 1;
                        continue;
                    }
                };

                let Some(record) = record.filter(|r| self.matches_path(r, &path)) else {
                    kept_unreadable += 1;
                    continue;
                };
                let committed = dotnet_time::parse_o(record.committed_at.as_deref());
                if record
                    .output_path
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                    || committed.is_none()
                {
                    kept_unreadable += 1;
                    continue;
                }
                let committed = committed.unwrap();
                let output_path = record.output_path.unwrap();

                if committed > now {
                    // 時計ずれ・改変。判断できない記録は残す。
                    kept_unreadable += 1;
                    continue;
                }
                if committed >= older_than {
                    kept_too_new += 1;
                    continue;
                }
                let output = Path::new(&output_path);
                if output.is_file() || output.is_dir() {
                    kept_output_exists += 1;
                    continue;
                }
                if let Some(source) = record.source_path.as_deref()
                    && !source.trim().is_empty()
                    && Path::new(source).exists()
                {
                    kept_source_exists += 1;
                    continue;
                }

                if fs::remove_file(&path).is_ok() {
                    removed_paths.push(path.to_string_lossy().into_owned());
                }
            }
        }

        ReceiptCleanupReport {
            scanned,
            removed: removed_paths.len() as i32,
            kept_output_exists,
            kept_source_exists,
            kept_too_new,
            kept_unreadable,
            removed_receipts: removed_paths,
            older_than,
        }
    }

    fn save_core(&self, receipt: &OutputReceipt, source_path: Option<&str>) -> io::Result<()> {
        let _lock = self.gate.lock().unwrap();
        let path = self.get_path(&receipt.plan_id, receipt.range_id);
        let resolved_source = match source_path {
            Some(p) if !p.trim().is_empty() => {
                Some(pathutil::full_path(p).to_string_lossy().into_owned())
            }
            _ => Self::read_existing_source_path(&path),
        };
        atomic_json::write(&path, &Self::to_file(receipt, resolved_source))
    }

    fn read_existing_source_path(path: &Path) -> Option<String> {
        let record: OutputReceiptFile = atomic_json::read(path).ok()??;
        record.source_path.filter(|p| !p.trim().is_empty())
    }

    fn matches_path(&self, record: &OutputReceiptFile, path: &Path) -> bool {
        let Some(plan_id) = record.plan_id.as_deref() else {
            return false;
        };
        let Some(range_id) = record
            .range_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return false;
        };
        Self::record_matches_key(record, plan_id, range_id)
            && self.get_path(plan_id, range_id) == path
    }

    fn record_matches_key(record: &OutputReceiptFile, plan_id: &str, range_id: Uuid) -> bool {
        record.schema_version == SCHEMA_VERSION
            && !plan_id.trim().is_empty()
            && record.plan_id.as_deref() == Some(plan_id)
            && record
                .range_id
                .as_deref()
                .and_then(|value| Uuid::parse_str(value).ok())
                == Some(range_id)
    }

    fn to_file(receipt: &OutputReceipt, source_path: Option<String>) -> OutputReceiptFile {
        OutputReceiptFile {
            schema_version: SCHEMA_VERSION,
            range_id: Some(format_uuid_d_local(receipt.range_id)),
            output_path: Some(receipt.output_path.clone()),
            volume_serial: Some(receipt.volume_serial.clone()),
            file_id: Some(receipt.file_id.clone()),
            sha256: Some(receipt.sha256.clone()),
            size: Some(receipt.size.to_string()),
            plan_id: Some(receipt.plan_id.clone()),
            edit_revision: receipt.edit_revision,
            committed_at: Some(receipt.committed_at.to_o_string()),
            verified_level: Some(receipt.verified_level.name().to_string()),
            verified: receipt.verified,
            source_sha256: Some(receipt.source_sha256.clone()),
            source_path,
        }
    }

    fn to_receipt(file: &OutputReceiptFile) -> OutputReceipt {
        OutputReceipt {
            range_id: file
                .range_id
                .as_deref()
                .and_then(|t| Uuid::parse_str(t).ok())
                .unwrap_or_default(),
            output_path: file.output_path.clone().unwrap_or_default(),
            volume_serial: file.volume_serial.clone().unwrap_or_default(),
            file_id: file.file_id.clone().unwrap_or_default(),
            sha256: file.sha256.clone().unwrap_or_default(),
            size: parse_long(file.size.as_deref()),
            plan_id: file.plan_id.clone().unwrap_or_default(),
            edit_revision: file.edit_revision,
            committed_at: dotnet_time::parse_o(file.committed_at.as_deref())
                .unwrap_or(DateTimeOffset::MIN),
            verified_level: VerificationLevel::parse(file.verified_level.as_deref()),
            verified: file.verified,
            source_sha256: file.source_sha256.clone().unwrap_or_default(),
        }
    }
}

fn same_receipt_snapshot(current: &OutputReceipt, expected: &OutputReceipt) -> bool {
    current.plan_id == expected.plan_id
        && current.range_id == expected.range_id
        && current.output_path == expected.output_path
        && current.volume_serial == expected.volume_serial
        && current.file_id == expected.file_id
        && current.sha256 == expected.sha256
        && current.size == expected.size
        && current.edit_revision == expected.edit_revision
        && current.committed_at == expected.committed_at
        && current.source_sha256 == expected.source_sha256
}

fn format_uuid_d_local(id: Uuid) -> String {
    cliptrim_core::editing::format_uuid_d(id)
}

fn parse_long(text: Option<&str>) -> i64 {
    text.and_then(|t| t.trim().parse::<i64>().ok()).unwrap_or(0)
}

/// 起動時の receipt 整理の導線（C# `ReceiptMaintenanceService`、technical-spec §10）。
pub struct ReceiptMaintenanceService {
    store: OutputReceiptStore,
    /// 整理までの保持期間（初期値 30 日）。
    pub retention_ms: i64,
}

impl ReceiptMaintenanceService {
    /// 整理までの保持期間（初期値 30 日）。
    pub const DEFAULT_RETENTION_MS: i64 = 30 * 86_400_000;

    pub fn new(store: OutputReceiptStore) -> Self {
        Self {
            store,
            retention_ms: Self::DEFAULT_RETENTION_MS,
        }
    }

    /// 現在時刻を基準に保持期間を過ぎた記録だけを整理する。
    pub fn cleanup(&self) -> ReceiptCleanupReport {
        let older_than = DateTimeOffset::now().add_ms(-self.retention_ms);
        self.cleanup_at(older_than)
    }

    /// 基準時刻を明示して整理する（試験・診断用）。
    pub fn cleanup_at(&self, older_than: DateTimeOffset) -> ReceiptCleanupReport {
        self.store.cleanup_with_report(older_than)
    }
}

/// receipt の保存形式（C# `OutputReceiptFile`。`SourcePath` は後から足した任意項目）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct OutputReceiptFile {
    schema_version: i32,
    #[serde(default)]
    range_id: Option<String>,
    #[serde(default)]
    output_path: Option<String>,
    #[serde(default)]
    volume_serial: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    edit_revision: i32,
    #[serde(default)]
    committed_at: Option<String>,
    #[serde(default)]
    verified_level: Option<String>,
    #[serde(default)]
    verified: bool,
    #[serde(default)]
    source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_path: Option<String>,
}
