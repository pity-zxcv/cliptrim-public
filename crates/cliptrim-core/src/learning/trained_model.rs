//! 学習済みモデルの保存形式（docs/auto-cut-learning-plan.md §4.1 の `models/model-*.json`）。
//!
//! ファイル IO は持たない（core は IO を持たない方針）。ストア層がこの型を
//! そのまま JSON へ書いて読む。`SCHEMA_VERSION` と `FeatureSchemaVersion` が
//! 合わないモデルは使わない（列の意味が違うため）。`created_at` は ISO 8601 文字列。
//!
//! 保存する値は**標準化前の係数・しきい値**ではなく、`mean` / `scale` と組にした
//! 標準化後の値。推論は平均とスケールで割ってから評価する（`score`）。
//!
//! 復号パラメーター（`decoder`）も一緒に保存する。しきい値は CV で選んだものなので、
//! モデルと別に管理すると噛み合わなくなる。
//!
//! C# `ClipTrim.Core.Learning.TrainedModel` / `TrainedModelKind` / `TreeSplit`。

use super::decoder::DecoderParameters;
use super::evaluation::EvaluationMetrics;
use super::features::{self, RecordingFeatures};
use super::models::{BoostedTrees, LogisticModel};
use super::models::{PositionAnchor, PositionPrior, Scorer, SegmentMatrix};

/// モデルの種類（保存形式の判別子）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainedModelKind {
    /// 層 A のみ（位置の癖）。学習例が少ないとき。
    PositionPrior,
    /// 層 A ＋ ロジスティック回帰（B-1）。
    Logistic,
    /// 層 A ＋ 勾配ブースティング木（B-2）。B-1 を CV で上回ったときだけ。
    BoostedTrees,
}

impl TrainedModelKind {
    /// 保存 JSON の値（"PositionPrior" / "Logistic" / "BoostedTrees"）。
    pub fn as_json(self) -> &'static str {
        match self {
            TrainedModelKind::PositionPrior => "PositionPrior",
            TrainedModelKind::Logistic => "Logistic",
            TrainedModelKind::BoostedTrees => "BoostedTrees",
        }
    }

    /// 保存 JSON から読む（大文字小文字は見ない。知らない値は None）。
    pub fn from_json(text: &str) -> Option<Self> {
        if text.eq_ignore_ascii_case("PositionPrior") {
            Some(TrainedModelKind::PositionPrior)
        } else if text.eq_ignore_ascii_case("Logistic") {
            Some(TrainedModelKind::Logistic)
        } else if text.eq_ignore_ascii_case("BoostedTrees") {
            Some(TrainedModelKind::BoostedTrees)
        } else {
            None
        }
    }
}

pub use super::models::trees::TreeSplit;

/// 学習済みモデル。
#[derive(Debug, Clone)]
pub struct TrainedModel {
    /// モデル ID（`model-yyyyMMddHHmmss`）。
    pub model_id: String,
    /// 作成時刻。
    pub created_at: super::datetime::DateTimeOffset,
    /// モデルの種類。
    pub kind: TrainedModelKind,
    /// 特徴量の版。合わないモデルは使わない。
    pub feature_schema_version: i32,
    /// 列数（特徴量 ＋ 層 A の対数オッズ）。
    pub column_count: usize,
    /// 層 A の基準（末尾／先頭）。
    pub anchor: PositionAnchor,
    /// 学習に使った録画の数。
    pub example_count: usize,
    /// 学習に使った録画の SHA-256（同一 SHA を評価側と分けないための記録）。
    pub source_sha256: Vec<String>,
    /// 標準化の平均。
    pub mean: Vec<f64>,
    /// 標準化のスケール。
    pub scale: Vec<f64>,
    /// 係数（末尾が切片）。層 A のみなら空。
    pub weights: Vec<f64>,
    /// ブースティングの初期値（ロジット）。層 A・ロジスティックなら 0。
    pub initial_logit: f64,
    /// 学習率。層 A・ロジスティックなら 0。
    pub learning_rate: f64,
    /// 木のノード（全木を平坦に並べる）。`tree_roots` で根を指す。
    pub nodes: Vec<TreeSplit>,
    /// 木ごとの根のノード番号。
    pub tree_roots: Vec<i32>,
    /// 木ごとの重み（学習率 × 木）。
    pub tree_weights: Vec<f64>,
    /// Platt スケーリングの傾き（既定 1.0、必ず正）。
    pub calibration_a: f64,
    /// Platt スケーリングの切片（既定 0.0）。
    pub calibration_b: f64,
    /// 復号パラメーター（CV で選んだ値）。
    pub decoder: DecoderParameters,
    /// 学習時の交差検証の成績。
    pub metrics: EvaluationMetrics,
    /// 素朴な基準（層 A のみ／末尾オフセットの複写）の成績。層 B はこれを上回るときだけ採用する。
    pub baseline_metrics: EvaluationMetrics,
    /// 学習時の層 A の説明（「いつもの位置: …」）。
    pub reasons: Vec<String>,
}

/// この保存形式の版。
pub const TRAINED_MODEL_SCHEMA_VERSION: i32 = 1;

impl TrainedModel {
    /// 説明用の名前。
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            TrainedModelKind::PositionPrior => "層A（位置の癖）",
            TrainedModelKind::Logistic => "層B-1（ロジスティック回帰）",
            TrainedModelKind::BoostedTrees => "層B-2（勾配ブースティング木）",
        }
    }

    /// 層 B を使っているか（層 A だけでないか）。
    pub fn uses_supervised_model(&self) -> bool {
        self.kind != TrainedModelKind::PositionPrior
    }

    /// このモデルでセグメントごとの「残す」確率を出す。
    ///
    /// - `features`: 特徴量。
    /// - `prior`: 層 A。モデルと同じ `anchor` を使う。
    /// - `seconds_per_tick`: 映像 time_base の 1 tick の秒。
    pub fn score(
        &self,
        features: &RecordingFeatures,
        prior: &PositionPrior,
        seconds_per_tick: f64,
    ) -> Vec<f64> {
        let prior_probabilities =
            prior.scores(&features.context.grid, seconds_per_tick, Some(self.anchor));
        if prior.is_insufficient() {
            // 学習不足なら層 A だけ（それも無ければ一様）。
            return prior_probabilities;
        }

        if !self.uses_supervised_model() {
            return prior_probabilities;
        }

        let Some(scorer) = self.to_scorer() else {
            return prior_probabilities;
        };

        let raw = scorer.score(&SegmentMatrix::create(
            features,
            Some(&PositionPrior::to_log_odds(&prior_probabilities)),
        ));
        Self::apply_calibration(&raw, self.calibration_a, self.calibration_b)
    }

    /// Platt スケーリング（`sigmoid(a * logit(p) + b)`）を確率列に適用する。
    /// `a == 1.0 && b == 0.0` または不正値なら恒等変換。
    pub fn apply_calibration(probabilities: &[f64], a: f64, b: f64) -> Vec<f64> {
        if !(a.is_finite() && a > 0.0 && b.is_finite())
            || ((a - 1.0).abs() <= 1e-12 && b.abs() <= 1e-12)
        {
            return probabilities.to_vec();
        }
        probabilities
            .iter()
            .map(|&p| {
                let clamped = if p.is_finite() {
                    p.clamp(1e-6, 1.0 - 1e-6)
                } else {
                    0.5
                };
                let logit = (clamped / (1.0 - clamped)).ln();
                super::models::logistic::sigmoid(a * logit + b)
            })
            .collect()
    }

    /// 保存された値から推論器を組み立てる。使えない（版が違う・破損）なら None。
    pub fn to_scorer(&self) -> Option<Scorer> {
        if !self.is_valid() {
            return None;
        }

        match self.kind {
            TrainedModelKind::Logistic => Some(Scorer::Logistic(LogisticModel::new(
                self.feature_schema_version,
                self.column_count,
                self.mean.clone(),
                self.scale.clone(),
                self.weights.clone(),
                0.0,
            ))),
            TrainedModelKind::BoostedTrees => self.boosted_trees_from_parts().map(Scorer::Trees),
            TrainedModelKind::PositionPrior => None,
        }
    }

    /// 保存形式の妥当性を検査する。壊れたモデルは使わずに捨てる（学習は fail-open）。
    pub fn is_valid(&self) -> bool {
        if self.model_id.trim().is_empty() {
            return false;
        }
        if self.feature_schema_version != features::FEATURE_SET_VERSION {
            return false;
        }
        if self.column_count != features::feature_count() + 1 {
            return false;
        }
        if !(self.calibration_a.is_finite()
            && self.calibration_a > 0.0
            && self.calibration_b.is_finite())
        {
            return false;
        }

        match self.kind {
            TrainedModelKind::PositionPrior => true,
            TrainedModelKind::Logistic => {
                self.weights.len() == self.column_count + 1
                    && self.mean.len() >= self.column_count
                    && self.scale.len() >= self.column_count
                    && self.weights.iter().all(|v| v.is_finite())
                    && self.mean[..self.column_count].iter().all(|v| v.is_finite())
                    && self.scale[..self.column_count]
                        .iter()
                        .all(|v| v.is_finite() && *v > 0.0)
            }
            TrainedModelKind::BoostedTrees => {
                if !self.initial_logit.is_finite() || !self.learning_rate.is_finite() {
                    return false;
                }
                if self.mean.len() < self.column_count || self.scale.len() < self.column_count {
                    return false;
                }
                if self.mean[..self.column_count]
                    .iter()
                    .any(|v| !v.is_finite())
                    || self.scale[..self.column_count]
                        .iter()
                        .any(|v| !v.is_finite() || *v <= 0.0)
                {
                    return false;
                }
                if self.tree_roots.is_empty()
                    || self.tree_weights.len() != self.tree_roots.len()
                    || self.tree_weights.iter().any(|v| !v.is_finite())
                {
                    return false;
                }
                for &root in &self.tree_roots {
                    if root < 0 || root as usize >= self.nodes.len() {
                        return false;
                    }
                }

                for node in &self.nodes {
                    if !node.threshold.is_finite() || !node.value.is_finite() {
                        return false;
                    }
                    if node.feature < 0 {
                        continue;
                    }
                    if node.feature as usize >= self.column_count {
                        return false;
                    }
                    if node.left < 0 || node.left as usize >= self.nodes.len() {
                        return false;
                    }
                    if node.right < 0 || node.right as usize >= self.nodes.len() {
                        return false;
                    }
                }

                !super::models::trees::has_cycle(&self.nodes, &self.tree_roots)
            }
        }
    }

    fn boosted_trees_from_parts(&self) -> Option<BoostedTrees> {
        BoostedTrees::from_parts(
            self.feature_schema_version,
            self.column_count,
            self.initial_logit,
            self.learning_rate,
            self.mean.clone(),
            self.scale.clone(),
            &self.nodes,
            &self.tree_roots,
            &self.tree_weights,
        )
    }
}
