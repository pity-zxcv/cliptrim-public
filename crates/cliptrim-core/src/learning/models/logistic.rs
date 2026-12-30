//! 層 B-1: L2 正則化つきロジスティック回帰（docs/auto-cut-learning-plan.md §5.3）。
//!
//! 学習は Newton 法（IRLS）＋ 対角ヘッセ近似。特徴量の列は学習時に標準化する。
//! 反復回数を固定し、乱数を使わないので**同じ入力なら同じ係数**になる（決定性。計画書 §5.5）。
//!
//! 入力は 5.1 の特徴量に層 A の対数オッズを足した `SegmentMatrix`。
//! サンプル数に対して次元が高いので正則化は必須。切片だけは正則化しない。
//!
//! 学習例 8 本以上で学習する（`MINIMUM_EXAMPLES`）。それ未満では `train` が None を返し、
//! 呼び出し側は層 A だけを使う。
//!
//! C# `ClipTrim.Core.Learning.Models.LogisticModel`。

use crate::learning::features;

use super::SegmentScorer;
use super::matrix::SegmentMatrix;

/// 学習に必要な学習例（録画）の下限。
pub const MINIMUM_EXAMPLES: usize = 8;

/// L2 正則化の強さ（既定）。
pub const DEFAULT_L2: f64 = 1.0;

/// Newton 反復の回数（固定。収束待ちをしないので決定的）。
pub const MAXIMUM_ITERATIONS: usize = 40;

/// 行探索で幅を半分にする回数（1 → 2⁻¹⁰ まで）。
pub const MAXIMUM_LINE_SEARCH_STEPS: usize = 10;

/// 係数の絶対値の上限（壊れた入力で発散させない）。
const MAXIMUM_WEIGHT: f64 = 50.0;

/// 標準化のスケールがこれ未満なら 1 とみなす（定数列で 0 除算しない）。
const MINIMUM_SCALE: f64 = 1e-9;

/// 層 B-1: L2 正則化つきロジスティック回帰。
#[derive(Debug, Clone)]
pub struct LogisticModel {
    feature_schema_version: i32,
    column_count: usize,
    mean: Vec<f64>,
    scale: Vec<f64>,
    /// 係数（末尾が切片）。
    weights: Vec<f64>,
    l2: f64,
}

impl LogisticModel {
    /// 学習済みの係数から作る（`train` と保存形式の読み込みで使う）。
    pub fn new(
        feature_schema_version: i32,
        column_count: usize,
        mean: Vec<f64>,
        scale: Vec<f64>,
        weights: Vec<f64>,
        l2: f64,
    ) -> Self {
        Self {
            feature_schema_version,
            column_count,
            mean,
            scale,
            weights,
            l2,
        }
    }

    /// L2 正則化の強さ。
    pub fn l2(&self) -> f64 {
        self.l2
    }

    /// 標準化の平均（学習時のもの）。
    pub fn mean(&self) -> &[f64] {
        &self.mean
    }

    /// 標準化のスケール（学習時のもの）。
    pub fn scale(&self) -> &[f64] {
        &self.scale
    }

    /// 係数（末尾が切片）。
    pub fn weights(&self) -> &[f64] {
        &self.weights
    }

    /// 1 行分の確率。
    pub fn probability(&self, row: &[f64]) -> f64 {
        if self.weights.is_empty() {
            return 0.5;
        }
        let mut logit = self.weights[self.weights.len() - 1];
        let dimension = self
            .column_count
            .min(row.len())
            .min(self.weights.len() - 1)
            .min(self.mean.len())
            .min(self.scale.len());
        for i in 0..dimension {
            let scale = self.scale[i];
            if !(scale.is_finite() && scale > 0.0) {
                continue;
            }
            let contribution = self.weights[i] * ((row[i] - self.mean[i]) / scale);
            if contribution.is_finite() {
                logit += contribution;
            }
        }

        if logit.is_finite() {
            sigmoid(logit)
        } else {
            0.5
        }
    }

    /// 学習する。学習例が `MINIMUM_EXAMPLES` 本未満、または片方のクラスしか無ければ None。
    pub fn train(
        matrices: &[SegmentMatrix<'_>],
        labels: &[Vec<bool>],
        weights: &[Vec<f64>],
        l2: f64,
    ) -> Option<Self> {
        Self::train_with_minimum(matrices, labels, weights, l2, MINIMUM_EXAMPLES)
    }

    /// 下限を変えて学習する。録画単位の交差検証では全体が `MINIMUM_EXAMPLES` 本あっても
    /// 各折は 1 本少ないため、折の学習だけは下限を緩めて全折を評価できるようにする
    /// （`Trainer` の LOO-CV からだけ呼ぶ。公開の `train` は `MINIMUM_EXAMPLES` 固定のまま）。
    pub(crate) fn train_with_minimum(
        matrices: &[SegmentMatrix<'_>],
        labels: &[Vec<bool>],
        weights: &[Vec<f64>],
        l2: f64,
        minimum_examples: usize,
    ) -> Option<Self> {
        if matrices.len() < minimum_examples {
            return None;
        }
        if matrices.len() != labels.len() || matrices.len() != weights.len() {
            return None;
        }

        let dimension = features::feature_count() + 1;
        let mut design: Vec<f64> = Vec::with_capacity(2048 * dimension);
        let mut targets: Vec<f64> = Vec::with_capacity(2048);
        let mut row_weights: Vec<f64> = Vec::with_capacity(2048);

        for recording in 0..matrices.len() {
            let matrix = &matrices[recording];
            let recording_labels = &labels[recording];
            let recording_weights = &weights[recording];
            let count = matrix
                .row_count()
                .min(recording_labels.len())
                .min(recording_weights.len());

            for row in 0..count {
                let weight = recording_weights[row];
                if !(weight > 0.0) {
                    continue;
                }

                let source = matrix.row(row);
                let copy = dimension.min(source.len());
                let start = design.len();
                design.resize(start + dimension, 0.0);
                design[start..start + copy].copy_from_slice(&source[..copy]);

                let target = if recording_labels[row] { 1.0 } else { 0.0 };
                targets.push(target);
                row_weights.push(weight);
            }
        }

        Self::train_flat(
            &mut design,
            &targets,
            &row_weights,
            l2,
            minimum_examples,
            matrices.len(),
        )
    }

    pub(crate) fn train_flat(
        design: &mut [f64],
        targets: &[f64],
        row_weights: &[f64],
        l2: f64,
        minimum_examples: usize,
        recording_count: usize,
    ) -> Option<Self> {
        if recording_count < minimum_examples {
            return None;
        }
        let dimension = features::feature_count() + 1;
        if targets.len() != row_weights.len() || design.len() != targets.len() * dimension {
            return None;
        }

        let mut positives = 0.0;
        let mut negatives = 0.0;
        let mut total = 0.0;
        for row in 0..targets.len() {
            let weight = row_weights[row];
            let target = targets[row];
            if target > 0.5 {
                positives += weight;
            } else {
                negatives += weight;
            }
            total += weight;
        }

        if targets.is_empty() || total <= 0.0 {
            return None;
        }
        if !(positives > 0.0) || !(negatives > 0.0) {
            return None;
        }

        // ---- 標準化（重み付き）----
        let mut mean = vec![0.0; dimension];
        let mut scale = vec![0.0; dimension];
        let mut weight_sum = 0.0;
        for (row, values) in design.chunks_exact(dimension).enumerate() {
            let weight = row_weights[row];
            weight_sum += weight;
            for i in 0..dimension {
                mean[i] += values[i] * weight;
            }
        }

        for m in mean.iter_mut() {
            *m /= weight_sum;
        }

        let mut variance = vec![0.0; dimension];
        for (row, values) in design.chunks_exact(dimension).enumerate() {
            let weight = row_weights[row];
            for i in 0..dimension {
                let delta = values[i] - mean[i];
                variance[i] += weight * delta * delta;
            }
        }

        for i in 0..dimension {
            let sigma = (variance[i] / weight_sum).sqrt();
            scale[i] = if sigma > MINIMUM_SCALE { sigma } else { 1.0 };
        }

        // 標準化した値へ置き換える（IRLS で繰り返し使う）。
        for values in design.chunks_exact_mut(dimension) {
            for i in 0..dimension {
                values[i] = (values[i] - mean[i]) / scale[i];
            }
        }

        // ---- 減衰つき Newton（対角ヘッセ近似＋行探索）----
        //
        // 素の IRLS は、特徴量が強く分離していると 1 ステップで発散し、係数が ±上限へ飛んで
        // 「すべて捨てる」に落ちる。そこで Newton 方向を対角ヘッセで近似し、
        // L2 罰則つき対数尤度が「必ず増える」幅だけ進む。
        // 乱数を使わず、同じ入力なら同じ係数になる（決定性。計画書 §5.5）。
        let mut parameters = vec![0.0; dimension + 1];
        let base_rate = (positives / total).clamp(0.01, 0.99);
        parameters[dimension] = (base_rate / (1.0 - base_rate)).ln();

        let mut hessian = vec![0.0; dimension + 1];
        let mut gradient = vec![0.0; dimension + 1];
        let mut direction = vec![0.0; dimension + 1];
        let mut trial = vec![0.0; dimension + 1];

        for _iteration in 0..MAXIMUM_ITERATIONS {
            hessian.iter_mut().for_each(|v| *v = 0.0);
            gradient.iter_mut().for_each(|v| *v = 0.0);

            for (row, values) in design.chunks_exact(dimension).enumerate() {
                let weight = row_weights[row];
                if !(weight > 0.0) {
                    continue;
                }

                let mut logit = parameters[dimension];
                for i in 0..dimension {
                    logit += parameters[i] * values[i];
                }

                let probability = sigmoid(logit);
                let residual = targets[row] - probability;
                let curvature = weight * probability * (1.0 - probability);

                for i in 0..dimension {
                    gradient[i] += weight * residual * values[i];
                    hessian[i] += curvature * values[i] * values[i];
                }

                gradient[dimension] += weight * residual;
                hessian[dimension] += curvature;
            }

            // L2（切片は正則化しない）。罰則つき対数尤度の勾配。
            for i in 0..dimension {
                gradient[i] -= l2 * parameters[i];
            }

            // Newton 方向（対角近似）: (X'WX + λ)⁻¹ ∇。
            for i in 0..=dimension {
                let denominator = hessian[i] + if i < dimension { l2 } else { 0.0 };
                direction[i] = if denominator > 1e-12 {
                    gradient[i] / denominator
                } else {
                    0.0
                };
            }

            // 行探索: 罰則つき対数尤度が増えるまで幅を半分にする。
            // direction は書き換えず、試行点は trial に作る。
            let current =
                penalized_log_likelihood(design, targets, row_weights, &parameters, l2, dimension);
            let mut step = 1.0;
            let mut improved = false;
            for _attempt in 0..MAXIMUM_LINE_SEARCH_STEPS {
                for i in 0..=dimension {
                    let value = parameters[i] + (step * direction[i]);
                    trial[i] = if value.is_nan() || value.is_infinite() {
                        parameters[i]
                    } else {
                        value
                    };
                }

                let next =
                    penalized_log_likelihood(design, targets, row_weights, &trial, l2, dimension);
                if next > current + 1e-12 {
                    parameters.copy_from_slice(&trial);
                    improved = true;
                    break;
                }

                step *= 0.5;
            }

            // これ以上良くならないなら打ち切る（決定的）。
            if !improved {
                break;
            }
        }

        for p in parameters.iter_mut() {
            if p.is_nan() || p.is_infinite() {
                *p = 0.0;
            }
            *p = p.clamp(-MAXIMUM_WEIGHT, MAXIMUM_WEIGHT);
        }

        Some(Self::new(
            features::FEATURE_SET_VERSION,
            dimension,
            mean,
            scale,
            parameters,
            l2,
        ))
    }

    /// 層 A の対数オッズを除いた「特徴量だけ」の係数（理由の説明に使う）。
    pub fn feature_weights(&self) -> Vec<f64> {
        let count = self.weights.len().saturating_sub(2);
        self.weights[..count].to_vec()
    }
}

impl SegmentScorer for LogisticModel {
    fn feature_schema_version(&self) -> i32 {
        self.feature_schema_version
    }

    fn column_count(&self) -> usize {
        self.column_count
    }

    fn name(&self) -> &'static str {
        "ロジスティック回帰"
    }

    fn score(&self, matrix: &SegmentMatrix) -> Vec<f64> {
        let mut scores = Vec::with_capacity(matrix.row_count());
        for row in 0..matrix.row_count() {
            scores.push(self.probability(matrix.row(row)));
        }
        scores
    }
}

/// L2 罰則つきの対数尤度。行探索の受理判定にだけ使う（勾配は別途計算する）。
fn penalized_log_likelihood(
    design: &[f64],
    targets: &[f64],
    row_weights: &[f64],
    parameters: &[f64],
    l2: f64,
    dimension: usize,
) -> f64 {
    let intercept = parameters[dimension];
    let mut result = 0.0;
    for (row, values) in design.chunks_exact(dimension).enumerate() {
        let weight = row_weights[row];
        if !(weight > 0.0) {
            continue;
        }

        let mut logit = intercept;
        for i in 0..dimension {
            logit += parameters[i] * values[i];
        }

        // 対数尤度: y * log σ(z) + (1 - y) * log(1 - σ(z)) = y * z - log(1 + e^z)。
        result += weight * (targets[row] * logit - log1_plus_exp(logit));
    }

    for i in 0..dimension {
        result -= 0.5 * l2 * parameters[i] * parameters[i];
    }
    result
}

/// `log(1 + e^x)` をオーバーフローさせずに計算する。
fn log1_plus_exp(x: f64) -> f64 {
    if x > 30.0 {
        return x + (-x).exp();
    }
    if x < -30.0 {
        return x.exp();
    }
    (1.0 + x.exp()).ln()
}

/// ロジスティック関数（数値的に安全な枝分かれ）。
pub(crate) fn sigmoid(value: f64) -> f64 {
    if value >= 0.0 {
        let e = (-value.min(700.0)).exp();
        1.0 / (1.0 + e)
    } else {
        let negative = value.max(-700.0).exp();
        negative / (1.0 + negative)
    }
}
