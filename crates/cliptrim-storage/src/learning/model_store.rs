//! 学習済みモデルの保存（`learning/models/{modelId}.json`）と世代管理
//! （`generations.json`）（C# `ModelStore`）。
//!
//! 1 モデル 1 ファイル＋世代の鎖。巻き戻しは鎖を 1 つ戻すだけ。
//! 読めないモデルは消さずに「無いもの」として扱う（I5: 学習は fail-open）。
//! 保存形式は C# `ModelFile`: 64bit 相当の倍精度値は "R" 書式の文字列、
//! `Decoder` など null は書かない、列挙は名前の文字列。

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::atomic_json;
use crate::dotnet_time::{self, DateTimeOffset};
use crate::model::{
    DecoderParameters, EvaluationMetrics, PositionAnchor, TrainedModel, TrainedModelKind, TreeSplit,
};
use crate::paths::ClipTrimPaths;

/// 世代の鎖のファイル名（C# `GenerationsFileName`）。
pub const GENERATIONS_FILE_NAME: &str = "generations.json";

/// モデル ID として使える文字列か（文字・数字・ハイフン・アンダースコアのみ。
/// パストラバーサルを防ぐ）（C# `IsSafeModelId`。char.IsLetterOrDigit 相当で Unicode 文字も可）。
pub fn is_safe_model_id(model_id: Option<&str>) -> bool {
    match model_id {
        Some(id) => {
            !id.trim().is_empty()
                && id.chars().count() <= 128
                && id
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        }
        None => false,
    }
}

/// 学習済みモデルの保存先（C# `ModelStore`）。
pub struct ModelStore {
    paths: ClipTrimPaths,
    gate: Mutex<()>,
}

impl ModelStore {
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        fs::create_dir_all(paths.models_directory())?;
        Ok(Self {
            paths,
            gate: Mutex::new(()),
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    fn generations_path(&self) -> PathBuf {
        self.paths.models_directory().join(GENERATIONS_FILE_NAME)
    }

    /// モデル ID からファイルパスを引く。ID が保存に使えないときは None。
    pub fn get_path(&self, model_id: &str) -> Option<PathBuf> {
        if !is_safe_model_id(Some(model_id)) {
            return None;
        }
        Some(
            self.paths
                .models_directory()
                .join(format!("{model_id}.json")),
        )
    }

    /// モデルを保存する（同じ ID なら置き換える）。世代の鎖には触らない
    /// （採用は `append_generation` ＝ C# `AppendGeneration`）。
    pub fn save(&self, model: &TrainedModel) -> io::Result<()> {
        let path = self.get_path(&model.model_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "モデル ID が保存に使えません")
        })?;
        let _lock = self.gate.lock().unwrap();
        atomic_json::write(&path, &ModelFile::from_model(model))
    }

    /// モデルを読む。無い・壊れている・版が合わないときは None。
    pub fn try_load(&self, model_id: &str) -> Option<TrainedModel> {
        let path = self.get_path(model_id)?;
        if !path.exists() {
            return None;
        }
        let _lock = self.gate.lock().unwrap();
        let file: ModelFile = atomic_json::read(&path).ok()??;
        file.to_model()
    }

    /// モデルを採用して世代の鎖へ積む。同じ ID が既にあれば末尾へ移すだけ（重複を作らない）。
    pub fn append_generation(&self, model_id: &str) -> io::Result<()> {
        if !is_safe_model_id(Some(model_id)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "モデル ID が不正です",
            ));
        }
        let _lock = self.gate.lock().unwrap();
        let mut generations = self.read_generations();
        generations.retain(|id| id != model_id);
        generations.push(model_id.to_string());
        self.write_generations(&generations)
    }

    /// 1 つ前のモデルへ戻す。現在のモデルを鎖から外し、直前のモデル ID を返す。
    /// 戻せるものが無ければ None（呼び出し側は現状維持）。
    pub fn try_rollback(&self) -> Option<String> {
        let _lock = self.gate.lock().unwrap();
        let mut generations = self.read_generations();
        if generations.len() < 2 {
            return None;
        }
        // 末尾（現在）を外し、新しい末尾を返す。モデルファイルは消さない（再採用できる）。
        generations.pop();
        if self.write_generations(&generations).is_err() {
            return None;
        }
        generations.last().cloned()
    }

    /// 採用モデルの ID（鎖の末尾）。無ければ None。
    pub fn current_model_id(&self) -> Option<String> {
        let _lock = self.gate.lock().unwrap();
        self.read_generations().last().cloned()
    }

    /// 採用モデルの履歴（古い順）。壊れた・使えない ID は読み飛ばす。
    pub fn generations(&self) -> Vec<String> {
        let _lock = self.gate.lock().unwrap();
        self.read_generations()
    }

    /// 保持する世代数（古いモデルファイルごと消す）。既定は 10。
    pub fn prune(&self, keep: i32) {
        let keep = keep.max(1) as usize;
        let _lock = self.gate.lock().unwrap();
        let mut generations = self.read_generations();
        if generations.len() <= keep {
            return;
        }
        // 古い順に、採用履歴から外れたモデルファイルを消す。
        let removed: Vec<String> = generations.drain(..generations.len() - keep).collect();
        let _ = self.write_generations(&generations);
        for model_id in removed {
            if let Some(path) = self.get_path(&model_id) {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// モデルと鎖をすべて消す（学習パネルの「学習データを消去」）。
    pub fn forget_all(&self) {
        let _lock = self.gate.lock().unwrap();
        let dir = self.paths.models_directory();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false) {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }

    /// 世代の鎖を読む。壊れた鎖は空として扱う（学習は fail-open）。
    /// 使えない ID・重複は読み飛ばす。
    fn read_generations(&self) -> Vec<String> {
        let path = self.generations_path();
        let mut result: Vec<String> = Vec::new();
        if !path.exists() {
            return result;
        }
        if let Ok(Some(file)) = atomic_json::read::<GenerationsFile>(&path) {
            for id in file.model_ids.unwrap_or_default() {
                if is_safe_model_id(Some(&id)) && !result.contains(&id) {
                    result.push(id);
                }
            }
        }
        result
    }

    fn write_generations(&self, generations: &[String]) -> io::Result<()> {
        atomic_json::write(
            &self.generations_path(),
            &GenerationsFile {
                model_ids: Some(generations.to_vec()),
            },
        )
    }
}

// ---- 保存形式（C# `ModelFile` / `MetricsFile` / `GenerationsFile`） ----

/// .NET `double.ToString("R")` 相当の往復可能な表現。
fn fmt_double_r(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "∞" } else { "-∞" }.to_string();
    }
    format!("{value}")
}

/// `double.TryParse(..., NumberStyles.Float)` 相当。解釈できなければ 0。
fn parse_double(value: Option<&str>) -> f64 {
    value
        .and_then(|t| t.trim().parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn fmt_double_list(values: &[f64]) -> Vec<String> {
    values.iter().map(|&v| fmt_double_r(v)).collect()
}

fn parse_double_list(values: Option<Vec<String>>) -> Vec<f64> {
    values
        .unwrap_or_default()
        .iter()
        .map(|s| parse_double(Some(s)))
        .collect()
}

/// `ModelFile`: 読み書きの 1 か所に集約する（64bit 整数と大きな配列は文字列）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ModelFile {
    schema_version: i32,
    #[serde(default)]
    model_id: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    feature_schema_version: i32,
    #[serde(default)]
    column_count: i32,
    #[serde(default)]
    anchor: String,
    #[serde(default)]
    example_count: i32,
    #[serde(default)]
    source_sha256: Vec<String>,
    #[serde(default)]
    mean: Vec<String>,
    #[serde(default)]
    scale: Vec<String>,
    #[serde(default)]
    weights: Vec<String>,
    #[serde(default)]
    initial_logit: String,
    #[serde(default)]
    learning_rate: String,
    #[serde(default)]
    nodes: Vec<TreeSplit>,
    #[serde(default)]
    tree_roots: Vec<i32>,
    #[serde(default)]
    tree_weights: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calibration_a: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calibration_b: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decoder: Option<DecoderParameters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metrics: Option<MetricsFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline_metrics: Option<MetricsFile>,
    #[serde(default)]
    reasons: Vec<String>,
}

impl ModelFile {
    fn from_model(model: &TrainedModel) -> Self {
        Self {
            schema_version: TrainedModel::SCHEMA_VERSION,
            model_id: model.model_id.clone(),
            created_at: model.created_at.to_o_string(),
            kind: model.kind.name().to_string(),
            feature_schema_version: model.feature_schema_version,
            column_count: model.column_count,
            anchor: model.anchor.name().to_string(),
            example_count: model.example_count,
            source_sha256: model.source_sha256.clone(),
            mean: fmt_double_list(&model.mean),
            scale: fmt_double_list(&model.scale),
            weights: fmt_double_list(&model.weights),
            initial_logit: fmt_double_r(model.initial_logit),
            learning_rate: fmt_double_r(model.learning_rate),
            nodes: model.nodes.clone(),
            tree_roots: model.tree_roots.clone(),
            tree_weights: fmt_double_list(&model.tree_weights),
            calibration_a: Some(fmt_double_r(model.calibration_a)),
            calibration_b: Some(fmt_double_r(model.calibration_b)),
            decoder: Some(model.decoder),
            metrics: Some(MetricsFile::from_metrics(&model.metrics)),
            baseline_metrics: Some(MetricsFile::from_metrics(&model.baseline_metrics)),
            reasons: model.reasons.clone(),
        }
    }

    fn to_model(&self) -> Option<TrainedModel> {
        if self.schema_version != TrainedModel::SCHEMA_VERSION {
            return None;
        }
        let kind = TrainedModelKind::parse(Some(&self.kind))?;
        let anchor = PositionAnchor::parse(Some(&self.anchor))?;
        Some(TrainedModel {
            model_id: self.model_id.clone(),
            created_at: dotnet_time::parse_o(Some(&self.created_at)).unwrap_or(DateTimeOffset::MIN),
            kind,
            feature_schema_version: self.feature_schema_version,
            column_count: self.column_count,
            anchor,
            example_count: self.example_count,
            source_sha256: self.source_sha256.clone(),
            mean: parse_double_list(Some(self.mean.clone())),
            scale: parse_double_list(Some(self.scale.clone())),
            weights: parse_double_list(Some(self.weights.clone())),
            initial_logit: parse_double(Some(&self.initial_logit)),
            learning_rate: parse_double(Some(&self.learning_rate)),
            nodes: self.nodes.clone(),
            tree_roots: self.tree_roots.clone(),
            tree_weights: parse_double_list(Some(self.tree_weights.clone())),
            calibration_a: self
                .calibration_a
                .as_deref()
                .map(|s| parse_double(Some(s)))
                .unwrap_or(1.0),
            calibration_b: self
                .calibration_b
                .as_deref()
                .map(|s| parse_double(Some(s)))
                .unwrap_or(0.0),
            decoder: self.decoder.unwrap_or_default(),
            metrics: self
                .metrics
                .map(MetricsFile::to_metrics)
                .unwrap_or_default(),
            baseline_metrics: self
                .baseline_metrics
                .map(MetricsFile::to_metrics)
                .unwrap_or_default(),
            reasons: self.reasons.clone(),
        })
    }
}

/// 評価指標の保存形式（C# `MetricsFile`）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MetricsFile {
    clip_recall: f64,
    clip_precision: f64,
    second_coverage: f64,
    boundary_error_median_segments: f64,
    unchanged_rate: f64,
    recording_count: i32,
    true_positive: i32,
    false_negative: i32,
    false_positive: i32,
    f2: f64,
}

impl MetricsFile {
    fn from_metrics(m: &EvaluationMetrics) -> Self {
        Self {
            clip_recall: m.clip_recall,
            clip_precision: m.clip_precision,
            second_coverage: m.second_coverage,
            boundary_error_median_segments: m.boundary_error_median_segments,
            unchanged_rate: m.unchanged_rate,
            recording_count: m.recording_count,
            true_positive: m.true_positive,
            false_negative: m.false_negative,
            false_positive: m.false_positive,
            f2: m.f2,
        }
    }

    fn to_metrics(self) -> EvaluationMetrics {
        EvaluationMetrics {
            clip_recall: self.clip_recall,
            clip_precision: self.clip_precision,
            second_coverage: self.second_coverage,
            boundary_error_median_segments: self.boundary_error_median_segments,
            unchanged_rate: self.unchanged_rate,
            recording_count: self.recording_count,
            true_positive: self.true_positive,
            false_negative: self.false_negative,
            false_positive: self.false_positive,
            f2: self.f2,
        }
    }
}

/// 世代の鎖（C# `GenerationsFile`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GenerationsFile {
    #[serde(default)]
    model_ids: Option<Vec<String>>,
}
