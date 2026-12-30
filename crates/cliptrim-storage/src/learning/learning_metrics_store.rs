//! 学習がどれだけ当たっているかを見るための記録（`learning/metrics/`）。
//!
//! 学習例（`learning/examples/`）はモデルを作るための正解ラベルで、こちらは
//! 「提案と最終結果がどれだけ離れていたか」を時系列で見るための読み物。
//! 記録は端末内にだけ残し、外部へ送らない。読めない・壊れたファイルは
//! 無いものとして扱う（学習は fail-open。不変条件 I5）。

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::atomic_json;
use crate::dotnet_time::{self, DateTimeOffset};
use crate::learning_domain::LearningRange;
use crate::paths::ClipTrimPaths;

/// 指標ファイルの版。
pub const LEARNING_METRICS_SCHEMA_VERSION: i32 = 1;

/// 映像 time_base が分からない古い記録・復元データに使う固定換算（1/15360）。
/// 新しい記録では実際の映像 time_base を使い、これは後方互換のための既定値に留める。
pub const METRICS_TIME_BASE_DENOMINATOR: f64 = 15360.0;

/// PTS の差を秒へ直す（time_base が分からない場合の後方互換経路）。
pub fn pts_delta_seconds(delta_pts: i64) -> f64 {
    delta_pts as f64 / METRICS_TIME_BASE_DENOMINATOR
}

/// PTS の差を実際の映像 time_base（1 tick の秒）で秒へ直す。
/// 不正・不明な値のときだけ 1/15360 の後方互換既定へ倒す。
pub fn pts_delta_seconds_with_tick(delta_pts: i64, seconds_per_tick: Option<f64>) -> f64 {
    match seconds_per_tick {
        Some(tick) if tick.is_finite() && tick > 0.0 => delta_pts as f64 * tick,
        _ => pts_delta_seconds(delta_pts),
    }
}

/// 学習入力に入るかどうか（範囲が 2 つ以上でも指標には「対象外」として残す）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningMetricEligibility {
    /// 学習入力に入る 1 範囲の保存。
    Included,
    /// 範囲が 2 つ以上で学習対象外。
    MultipleRanges,
    /// 利用者がこの録画を学習から外している。
    ManualExclusion,
}

impl LearningMetricEligibility {
    pub fn name(self) -> &'static str {
        match self {
            Self::Included => "Included",
            Self::MultipleRanges => "MultipleRanges",
            Self::ManualExclusion => "ManualExclusion",
        }
    }

    pub fn parse(text: Option<&str>) -> Self {
        match text {
            Some(t) if t.eq_ignore_ascii_case("MultipleRanges") => Self::MultipleRanges,
            Some(t) if t.eq_ignore_ascii_case("ManualExclusion") => Self::ManualExclusion,
            _ => Self::Included,
        }
    }

    /// 集計の分母に入れるか。
    pub fn is_included(self) -> bool {
        matches!(self, Self::Included)
    }
}

/// 提案の端を手でどれだけ動かしたか。符号つき（+ は後ろへ）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndpointCorrection {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

impl EndpointCorrection {
    /// 両端のうち大きい方のずれ（中央値・棒の高さに使う 1 本あたりの修正量）。
    pub fn magnitude_seconds(self) -> f64 {
        self.start_seconds.abs().max(self.end_seconds.abs())
    }
}

/// 1 回の保存についての指標。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningMetricEntry {
    pub plan_id: String,
    pub recorded_at: DateTimeOffset,
    /// そのとき画面に出ていた提案。提案が無い保存では空。
    pub suggestion_ranges: Vec<LearningRange>,
    /// 最終的に保存に成功した範囲。
    pub final_ranges: Vec<LearningRange>,
    /// 対応付けできた提案ごとの端点ずれ。対応付けられない提案では空になることがある。
    pub corrections: Vec<EndpointCorrection>,
    /// 提案を手直しせず保存したか。
    pub accepted_as_suggested: bool,
    /// 末尾プリセットらしい範囲か。保存計画には操作の由来が残らないため、
    /// 末尾・長さからの推定。判定材料が無い過去分は None。
    pub preset_used: Option<bool>,
    /// 保存した範囲の数（2 つ以上は学習対象外だが指標には残す）。
    pub range_count: usize,
    pub eligibility: LearningMetricEligibility,
    /// 提案を出したモデルの世代 ID（`model-yyyyMMddHHmmss`）。層 A だけ・提案なしは None。
    pub model_generation: Option<String>,
    /// 既存の学習例から後付けで復元した記録か。
    pub restored: bool,
}

impl LearningMetricEntry {
    /// この保存の修正量（秒）。対応付けた複数の提案では最大値を使う。
    pub fn correction_seconds(&self) -> Option<f64> {
        self.corrections
            .iter()
            .map(|c| c.magnitude_seconds())
            .reduce(f64::max)
    }

    /// 提案があり、集計の対象になるか。
    pub fn has_suggestion(&self) -> bool {
        !self.suggestion_ranges.is_empty()
    }
}

/// 録画 1 本分の指標。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningMetricsRecord {
    /// 実体キー（パス・サイズ・更新時刻）。SHA が変わる同内容コピーを別録画として扱うため。
    pub source_key: String,
    pub source_sha256: String,
    pub file_name: String,
    pub first_recorded_at: DateTimeOffset,
    pub updated_at: DateTimeOffset,
    pub entries: Vec<LearningMetricEntry>,
}

impl LearningMetricsRecord {
    fn new(
        source_key: String,
        source_sha256: String,
        file_name: String,
        entry: LearningMetricEntry,
    ) -> Self {
        Self {
            source_key,
            source_sha256,
            file_name,
            first_recorded_at: entry.recorded_at,
            updated_at: entry.recorded_at,
            entries: vec![entry],
        }
    }

    /// 同じ計画 ID は二重に数えない（保存計画 ID は内容から決まるため再実行で同じになる）。
    fn upsert_entry(&mut self, entry: LearningMetricEntry) {
        match self
            .entries
            .iter()
            .position(|existing| existing.plan_id == entry.plan_id)
        {
            Some(index) => self.entries[index] = entry,
            None => self.entries.push(entry),
        }
        self.entries
            .sort_by_key(|entry| entry.recorded_at.utc_ticks());
        self.first_recorded_at = self
            .entries
            .first()
            .map(|entry| entry.recorded_at)
            .unwrap_or(self.first_recorded_at);
        self.updated_at = self
            .entries
            .last()
            .map(|entry| entry.recorded_at)
            .unwrap_or(self.updated_at);
    }
}

/// 学習例と同じく、ファイル名に使える SHA-256 は 16 進 64 文字だけに限定する。
fn is_usable_sha256(sha256: &str) -> bool {
    sha256.len() == 64 && sha256.chars().all(|c| c.is_ascii_hexdigit())
}

/// `learning/metrics/` 配下の指標ストア。1 録画 1 JSON。
pub struct LearningMetricsStore {
    paths: ClipTrimPaths,
    /// 読み直し→追記→書き戻しを同じプロセス内で直列化する。
    gate: Mutex<()>,
}

impl LearningMetricsStore {
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        fs::create_dir_all(paths.metrics_directory())?;
        Ok(Self {
            paths,
            gate: Mutex::new(()),
        })
    }

    /// 1 回の保存を記録する。同じ計画 ID は置き換える。
    pub fn record(
        &self,
        source_key: &str,
        source_sha256: &str,
        file_name: &str,
        entry: LearningMetricEntry,
    ) -> io::Result<()> {
        if !is_usable_sha256(source_sha256) || entry.plan_id.trim().is_empty() {
            return Ok(());
        }
        let _lock = self.gate.lock().unwrap();
        let path = self.file_path(source_sha256);
        let mut record = match self.read_path(&path) {
            Some(record) => record,
            None => LearningMetricsRecord::new(
                source_key.to_string(),
                source_sha256.to_string(),
                file_name.to_string(),
                entry.clone(),
            ),
        };
        record.upsert_entry(entry);
        if !source_key.is_empty() {
            record.source_key = source_key.to_string();
        }
        if !file_name.is_empty() {
            record.file_name = file_name.to_string();
        }
        atomic_json::write(&path, &MetricsFile::from_record(&record))
    }

    /// 1 録画分を読む。読めない・壊れているときは None。
    pub fn try_load(&self, source_sha256: &str) -> Option<LearningMetricsRecord> {
        if !is_usable_sha256(source_sha256) {
            return None;
        }
        let _lock = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        self.read_path(&self.file_path(source_sha256))
    }

    /// すべて読む。壊れたファイルは飛ばす（fail-open）。
    pub fn load_all(&self) -> Vec<LearningMetricsRecord> {
        let _lock = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(entries) = fs::read_dir(self.paths.metrics_directory()) else {
            return Vec::new();
        };
        let mut records = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Some(record) = self.read_path(&path) {
                records.push(record);
            }
        }
        records.sort_by_key(|record| record.updated_at.utc_ticks());
        records
    }

    /// すべて消す（学習データの消去に合わせる）。
    pub fn forget_all(&self) {
        let _lock = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(entries) = fs::read_dir(self.paths.metrics_directory()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }

    fn file_path(&self, source_sha256: &str) -> PathBuf {
        self.paths
            .metrics_directory()
            .join(format!("{}.json", source_sha256.to_lowercase()))
    }

    fn read_path(&self, path: &std::path::Path) -> Option<LearningMetricsRecord> {
        let file: MetricsFile = atomic_json::read(path).ok()??;
        file.into_record(path)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MetricsFile {
    schema_version: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_recorded_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entries: Option<Vec<MetricEntryFile>>,
}

impl MetricsFile {
    fn from_record(record: &LearningMetricsRecord) -> Self {
        Self {
            schema_version: LEARNING_METRICS_SCHEMA_VERSION,
            source_key: Some(record.source_key.clone()),
            source_sha256: Some(record.source_sha256.clone()),
            file_name: Some(record.file_name.clone()),
            first_recorded_at: Some(record.first_recorded_at.to_o_string()),
            updated_at: Some(record.updated_at.to_o_string()),
            entries: Some(
                record
                    .entries
                    .iter()
                    .map(MetricEntryFile::from_entry)
                    .collect(),
            ),
        }
    }

    fn into_record(self, path: &std::path::Path) -> Option<LearningMetricsRecord> {
        if self.schema_version != LEARNING_METRICS_SCHEMA_VERSION {
            return None;
        }
        let fallback_sha = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let source_sha256 = self
            .source_sha256
            .filter(|sha| !sha.trim().is_empty())
            .unwrap_or(fallback_sha);
        if !is_usable_sha256(&source_sha256) {
            return None;
        }
        let entries = self
            .entries
            .unwrap_or_default()
            .into_iter()
            .filter_map(MetricEntryFile::into_entry)
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return None;
        }
        let first_recorded_at = dotnet_time::parse_o(self.first_recorded_at.as_deref())
            .unwrap_or_else(|| {
                entries
                    .iter()
                    .map(|e| e.recorded_at)
                    .min()
                    .unwrap_or(DateTimeOffset::MIN)
            });
        let updated_at = dotnet_time::parse_o(self.updated_at.as_deref()).unwrap_or_else(|| {
            entries
                .iter()
                .map(|e| e.recorded_at)
                .max()
                .unwrap_or(DateTimeOffset::MIN)
        });
        Some(LearningMetricsRecord {
            source_key: self.source_key.unwrap_or_default(),
            source_sha256,
            file_name: self.file_name.unwrap_or_default(),
            first_recorded_at,
            updated_at,
            entries,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MetricEntryFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recorded_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    suggestion_ranges: Vec<RangeFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    final_ranges: Vec<RangeFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    corrections: Vec<CorrectionFile>,
    accepted_as_suggested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset_used: Option<bool>,
    range_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    eligibility: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_generation: Option<String>,
    #[serde(default)]
    restored: bool,
}

impl MetricEntryFile {
    fn from_entry(entry: &LearningMetricEntry) -> Self {
        Self {
            plan_id: Some(entry.plan_id.clone()),
            recorded_at: Some(entry.recorded_at.to_o_string()),
            suggestion_ranges: entry
                .suggestion_ranges
                .iter()
                .copied()
                .map(RangeFile::from_range)
                .collect(),
            final_ranges: entry
                .final_ranges
                .iter()
                .copied()
                .map(RangeFile::from_range)
                .collect(),
            corrections: entry
                .corrections
                .iter()
                .copied()
                .map(CorrectionFile::from_correction)
                .collect(),
            accepted_as_suggested: entry.accepted_as_suggested,
            preset_used: entry.preset_used,
            range_count: entry.range_count,
            eligibility: Some(entry.eligibility.name().to_string()),
            model_generation: entry.model_generation.clone(),
            restored: entry.restored,
        }
    }

    fn into_entry(self) -> Option<LearningMetricEntry> {
        let plan_id = self.plan_id?;
        if plan_id.trim().is_empty() {
            return None;
        }
        let final_ranges = self
            .final_ranges
            .into_iter()
            .map(RangeFile::to_range)
            .collect::<Vec<_>>();
        Some(LearningMetricEntry {
            plan_id,
            recorded_at: dotnet_time::parse_o(self.recorded_at.as_deref())
                .unwrap_or(DateTimeOffset::MIN),
            suggestion_ranges: self
                .suggestion_ranges
                .into_iter()
                .map(RangeFile::to_range)
                .collect(),
            range_count: if self.range_count == 0 {
                final_ranges.len()
            } else {
                self.range_count
            },
            final_ranges,
            corrections: self
                .corrections
                .into_iter()
                .map(CorrectionFile::to_correction)
                .collect(),
            accepted_as_suggested: self.accepted_as_suggested,
            preset_used: self.preset_used,
            eligibility: LearningMetricEligibility::parse(self.eligibility.as_deref()),
            model_generation: self.model_generation.filter(|id| !id.trim().is_empty()),
            restored: self.restored,
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RangeFile {
    start_pts: i64,
    end_pts: i64,
}

impl RangeFile {
    fn from_range(range: LearningRange) -> Self {
        Self {
            start_pts: range.start_pts,
            end_pts: range.end_pts,
        }
    }

    fn to_range(self) -> LearningRange {
        LearningRange::new(self.start_pts, self.end_pts)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CorrectionFile {
    start_seconds: f64,
    end_seconds: f64,
}

impl CorrectionFile {
    fn from_correction(correction: EndpointCorrection) -> Self {
        Self {
            start_seconds: correction.start_seconds,
            end_seconds: correction.end_seconds,
        }
    }

    fn to_correction(self) -> EndpointCorrection {
        EndpointCorrection {
            start_seconds: self.start_seconds,
            end_seconds: self.end_seconds,
        }
    }
}
