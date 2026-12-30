//! `TrainedModel` の保存 JSON（C# `ClipTrim.Storage.Learning.ModelStore.ModelFile` と
//! 同じ形式）。読みは fail-open（スキーマ不一致・壊れた値は None や既定値へ落とす）。
//!
//! 形式の要点（C# 側と同じ）:
//! - プロパティ名は PascalCase。
//! - `Mean` / `Scale` / `Weights` / `TreeWeights` / `InitialLogit` / `LearningRate` は
//!   浮動小数を「往復変換できる文字列」で持つ（"R" 相当）。
//! - `Kind` / `Anchor` は列挙名の文字列（読みは大文字小文字を見ない）。
//! - `CreatedAt` は "O"（round-trip）形式。
//! - `Decoder` / `Nodes` / `Metrics` / `BaselineMetrics` はオブジェクト。
//! - 書き込みは `DefaultIgnoreCondition.WhenWritingNull` + インデント相当だが、
//!   Rust 側は値の往復だけを保証する（空白の体裁は合わせない）。

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::datetime::DateTimeOffset;
use super::decoder::DecoderParameters;
use super::evaluation::EvaluationMetrics;
use super::models::PositionAnchor;
use super::trained_model::{
    TRAINED_MODEL_SCHEMA_VERSION, TrainedModel, TrainedModelKind, TreeSplit,
};

/// `TrainedModel` ↔ 保存 JSON の橋渡し。
impl TrainedModel {
    /// 保存 JSON（`model-*.json`）の文字列へ変換する。
    pub fn to_json_string(&self) -> serde_json::Result<String> {
        encode(self)
    }

    /// 保存 JSON から読む。スキーマ不一致・読めないときは None（fail-open）。
    pub fn from_json_str(text: &str) -> Option<Self> {
        decode(text)
    }
}

/// `Mean` などの double 配列を文字列の配列へ（"R" 相当。値が往復すればよい）。
fn double_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == f64::INFINITY {
        return "Infinity".to_string();
    }
    if value == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    format!("{value}")
}

/// 文字列から double へ（失敗したら 0。C# `ParseDouble` と同じ fail-open）。
fn string_to_double(value: &str) -> f64 {
    value.trim().parse::<f64>().unwrap_or(0.0)
}

fn serialize_double_strings<S: Serializer>(
    values: &[f64],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let strings: Vec<String> = values.iter().map(|&v| double_to_string(v)).collect();
    strings.serialize(serializer)
}

fn deserialize_double_strings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<f64>, D::Error> {
    let values = Vec::<String>::deserialize(deserializer)?;
    Ok(values.iter().map(|v| string_to_double(v)).collect())
}

fn serialize_double_string<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    double_to_string(*value).serialize(serializer)
}

fn deserialize_double_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = String::deserialize(deserializer)?;
    Ok(string_to_double(&value))
}

fn kind_as_string(kind: TrainedModelKind) -> String {
    kind.as_json().to_string()
}

fn anchor_as_string(anchor: PositionAnchor) -> String {
    anchor.as_json().to_string()
}

/// 保存形式の DTO（`ModelStore.ModelFile` 相当）。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct ModelFileDto {
    schema_version: i32,
    model_id: String,
    created_at: String,
    kind: String,
    feature_schema_version: i32,
    column_count: i32,
    anchor: String,
    example_count: i32,
    source_sha256: Vec<String>,
    #[serde(
        serialize_with = "serialize_double_strings",
        deserialize_with = "deserialize_double_strings"
    )]
    mean: Vec<f64>,
    #[serde(
        serialize_with = "serialize_double_strings",
        deserialize_with = "deserialize_double_strings"
    )]
    scale: Vec<f64>,
    #[serde(
        serialize_with = "serialize_double_strings",
        deserialize_with = "deserialize_double_strings"
    )]
    weights: Vec<f64>,
    #[serde(
        serialize_with = "serialize_double_string",
        deserialize_with = "deserialize_double_string"
    )]
    initial_logit: f64,
    #[serde(
        serialize_with = "serialize_double_string",
        deserialize_with = "deserialize_double_string"
    )]
    learning_rate: f64,
    nodes: Vec<TreeSplit>,
    tree_roots: Vec<i32>,
    #[serde(
        serialize_with = "serialize_double_strings",
        deserialize_with = "deserialize_double_strings"
    )]
    tree_weights: Vec<f64>,
    #[serde(
        default = "default_calibration_a",
        serialize_with = "serialize_double_string",
        deserialize_with = "deserialize_double_string"
    )]
    calibration_a: f64,
    #[serde(
        default,
        serialize_with = "serialize_double_string",
        deserialize_with = "deserialize_double_string"
    )]
    calibration_b: f64,
    decoder: Option<DecoderParameters>,
    metrics: Option<MetricsFileDto>,
    baseline_metrics: Option<MetricsFileDto>,
    reasons: Vec<String>,
}

impl Default for ModelFileDto {
    fn default() -> Self {
        Self {
            schema_version: 0,
            model_id: String::new(),
            created_at: String::new(),
            kind: String::new(),
            feature_schema_version: 0,
            column_count: 0,
            anchor: String::new(),
            example_count: 0,
            source_sha256: Vec::new(),
            mean: Vec::new(),
            scale: Vec::new(),
            weights: Vec::new(),
            initial_logit: 0.0,
            learning_rate: 0.0,
            nodes: Vec::new(),
            tree_roots: Vec::new(),
            tree_weights: Vec::new(),
            calibration_a: 1.0,
            calibration_b: 0.0,
            decoder: None,
            metrics: None,
            baseline_metrics: None,
            reasons: Vec::new(),
        }
    }
}

impl ModelFileDto {
    fn from_model(model: &TrainedModel) -> Self {
        Self {
            schema_version: TRAINED_MODEL_SCHEMA_VERSION,
            model_id: model.model_id.clone(),
            created_at: model.created_at.to_roundtrip_string(),
            kind: kind_as_string(model.kind),
            feature_schema_version: model.feature_schema_version,
            column_count: model.column_count as i32,
            anchor: anchor_as_string(model.anchor),
            example_count: model.example_count as i32,
            source_sha256: model.source_sha256.clone(),
            mean: model.mean.clone(),
            scale: model.scale.clone(),
            weights: model.weights.clone(),
            initial_logit: model.initial_logit,
            learning_rate: model.learning_rate,
            nodes: model.nodes.clone(),
            tree_roots: model.tree_roots.clone(),
            tree_weights: model.tree_weights.clone(),
            calibration_a: model.calibration_a,
            calibration_b: model.calibration_b,
            decoder: Some(model.decoder),
            metrics: Some(MetricsFileDto::from_metrics(&model.metrics)),
            baseline_metrics: Some(MetricsFileDto::from_metrics(&model.baseline_metrics)),
            reasons: model.reasons.clone(),
        }
    }

    fn to_model(&self) -> Option<TrainedModel> {
        if self.schema_version != TRAINED_MODEL_SCHEMA_VERSION {
            return None;
        }
        let kind = TrainedModelKind::from_json(&self.kind)?;
        let anchor = PositionAnchor::from_json(&self.anchor)?;

        Some(TrainedModel {
            model_id: self.model_id.clone(),
            created_at: DateTimeOffset::parse(&self.created_at)
                .unwrap_or_else(|| DateTimeOffset::from_utc_ticks(0)),
            kind,
            feature_schema_version: self.feature_schema_version,
            column_count: self.column_count.max(0) as usize,
            anchor,
            example_count: self.example_count.max(0) as usize,
            source_sha256: self.source_sha256.clone(),
            mean: self.mean.clone(),
            scale: self.scale.clone(),
            weights: self.weights.clone(),
            initial_logit: self.initial_logit,
            learning_rate: self.learning_rate,
            nodes: self.nodes.clone(),
            tree_roots: self.tree_roots.clone(),
            tree_weights: self.tree_weights.clone(),
            calibration_a: self.calibration_a,
            calibration_b: self.calibration_b,
            decoder: self.decoder.unwrap_or_default(),
            metrics: self
                .metrics
                .as_ref()
                .map(MetricsFileDto::to_metrics)
                .unwrap_or_else(EvaluationMetrics::empty),
            baseline_metrics: self
                .baseline_metrics
                .as_ref()
                .map(MetricsFileDto::to_metrics)
                .unwrap_or_else(EvaluationMetrics::empty),
            reasons: self.reasons.clone(),
        })
    }
}

/// 評価指標の保存形式（`ModelStore.MetricsFile` 相当）。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct MetricsFileDto {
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

impl MetricsFileDto {
    fn from_metrics(metrics: &EvaluationMetrics) -> Self {
        Self {
            clip_recall: metrics.clip_recall,
            clip_precision: metrics.clip_precision,
            second_coverage: metrics.second_coverage,
            boundary_error_median_segments: metrics.boundary_error_median_segments,
            unchanged_rate: metrics.unchanged_rate,
            recording_count: metrics.recording_count,
            true_positive: metrics.true_positive,
            false_negative: metrics.false_negative,
            false_positive: metrics.false_positive,
            f2: metrics.f2,
        }
    }

    fn to_metrics(&self) -> EvaluationMetrics {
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
fn default_calibration_a() -> f64 {
    1.0
}

fn encode(model: &TrainedModel) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&ModelFileDto::from_model(model))
}
fn decode(text: &str) -> Option<TrainedModel> {
    let file: ModelFileDto = serde_json::from_str(text).ok()?;
    file.to_model()
}
