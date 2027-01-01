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

        // ---- L-BFGS（履歴 m=8、完全決定的）----
        //
        // 99 次元の相関の強い特徴量では対角ヘッセ近似だと収束が遅い。
        // L-BFGS の 2-loop recursion で準ニュートン方向を求め、罰則つき対数尤度が
        // 必ず増える幅だけバックトラッキング行探索で進む（乱数なし・完全決定的）。
        let param_len = dimension + 1;
        let mut parameters = vec![0.0; param_len];
        let base_rate = (positives / total).clamp(0.01, 0.99);
        parameters[dimension] = (base_rate / (1.0 - base_rate)).ln();

        const LBFGS_HISTORY: usize = 8;
        let mut s_hist: std::collections::VecDeque<Vec<f64>> =
            std::collections::VecDeque::with_capacity(LBFGS_HISTORY);
        let mut y_hist: std::collections::VecDeque<Vec<f64>> =
            std::collections::VecDeque::with_capacity(LBFGS_HISTORY);
        let mut rho_hist: std::collections::VecDeque<f64> =
            std::collections::VecDeque::with_capacity(LBFGS_HISTORY);

        let compute_grad_hess = |params: &[f64], grad: &mut [f64], hess: &mut [f64]| {
            grad.fill(0.0);
            hess.fill(0.0);
            for (row, values) in design.chunks_exact(dimension).enumerate() {
                let weight = row_weights[row];
                if !(weight > 0.0) {
                    continue;
                }
                let mut logit = params[dimension];
                for i in 0..dimension {
                    logit += params[i] * values[i];
                }
                let probability = sigmoid(logit);
                let residual = targets[row] - probability;
                let curvature = weight * probability * (1.0 - probability);
                for i in 0..dimension {
                    grad[i] += weight * residual * values[i];
                    hess[i] += curvature * values[i] * values[i];
                }
                grad[dimension] += weight * residual;
                hess[dimension] += curvature;
            }
            // L2（切片は正則化しない）。最大化したい目的関数の勾配。
            for i in 0..dimension {
                grad[i] -= l2 * params[i];
            }
        };

        let mut gradient = vec![0.0; param_len];
        let mut hessian = vec![0.0; param_len];
        let mut direction = vec![0.0; param_len];
        let mut trial = vec![0.0; param_len];
        let mut next_gradient = vec![0.0; param_len];
        let mut next_hessian = vec![0.0; param_len];

        compute_grad_hess(&parameters, &mut gradient, &mut hessian);
        let mut current =
            penalized_log_likelihood(design, targets, row_weights, &parameters, l2, dimension);

        for _iteration in 0..MAXIMUM_ITERATIONS {
            let grad_norm_sq: f64 = gradient.iter().map(|g| g * g).sum();
            if !(grad_norm_sq > 1e-18) {
                break;
            }

            // 最小化対象の負の勾配 q = -∇f に対して L-BFGS 2-loop recursion を適用し、
            // 上昇方向 direction = -H_k * q を得る。
            let mut q: Vec<f64> = gradient.iter().map(|g| -g).collect();
            let hist_len = s_hist.len();
            let mut alphas = vec![0.0; hist_len];
            for i in (0..hist_len).rev() {
                let dot: f64 = s_hist[i].iter().zip(&q).map(|(s, qi)| s * qi).sum();
                let alpha = rho_hist[i] * dot;
                alphas[i] = alpha;
                for j in 0..param_len {
                    q[j] -= alpha * y_hist[i][j];
                }
            }

            // 初期逆ヘッセ近似: 履歴があれば γ I、無ければ対角ヘッセ逆数。
            if let (Some(last_s), Some(last_y)) = (s_hist.back(), y_hist.back()) {
                let sy: f64 = last_s.iter().zip(last_y).map(|(s, y)| s * y).sum();
                let yy: f64 = last_y.iter().map(|y| y * y).sum();
                let gamma = if yy > 1e-12 && sy > 1e-12 {
                    (sy / yy).clamp(1e-6, 1e6)
                } else {
                    1.0
                };
                for j in 0..param_len {
                    direction[j] = gamma * q[j];
                }
            } else {
                for j in 0..param_len {
                    let denom = hessian[j] + if j < dimension { l2 } else { 0.0 };
                    direction[j] = if denom > 1e-12 { q[j] / denom } else { 0.0 };
                }
            }

            for i in 0..hist_len {
                let dot: f64 = y_hist[i].iter().zip(&direction).map(|(y, d)| y * d).sum();
                let beta = rho_hist[i] * dot;
                let coeff = alphas[i] - beta;
                for j in 0..param_len {
                    direction[j] += s_hist[i][j] * coeff;
                }
            }

            // 上昇方向へ反転。上昇方向でなければ対角ヘッセ方向へ安全フォールバック。
            for d in direction.iter_mut() {
                *d = -*d;
            }
            let dir_dot: f64 = direction.iter().zip(&gradient).map(|(d, g)| d * g).sum();
            if !(dir_dot > 0.0) || !dir_dot.is_finite() {
                s_hist.clear();
                y_hist.clear();
                rho_hist.clear();
                for j in 0..param_len {
                    let denom = hessian[j] + if j < dimension { l2 } else { 0.0 };
                    direction[j] = if denom > 1e-12 {
                        gradient[j] / denom
                    } else {
                        0.0
                    };
                }
            }

            let mut step = 1.0;
            let mut improved = false;
            let mut next_obj = current;
            for _attempt in 0..MAXIMUM_LINE_SEARCH_STEPS {
                for i in 0..param_len {
                    let value = parameters[i] + (step * direction[i]);
                    trial[i] = if value.is_finite() {
                        value
                    } else {
                        parameters[i]
                    };
                }
                let candidate =
                    penalized_log_likelihood(design, targets, row_weights, &trial, l2, dimension);
                if candidate > current + 1e-12 {
                    next_obj = candidate;
                    improved = true;
                    break;
                }
                step *= 0.5;
            }

            if !improved {
                break;
            }

            compute_grad_hess(&trial, &mut next_gradient, &mut next_hessian);
            let s_vec: Vec<f64> = trial.iter().zip(&parameters).map(|(n, o)| n - o).collect();
            // 最小化対象の勾配差 y = (-∇f_next) - (-∇f_cur) = ∇f_cur - ∇f_next
            let y_vec: Vec<f64> = gradient
                .iter()
                .zip(&next_gradient)
                .map(|(g_old, g_new)| g_old - g_new)
                .collect();
            let sy: f64 = s_vec.iter().zip(&y_vec).map(|(s, y)| s * y).sum();
            if sy > 1e-12 && sy.is_finite() {
                if s_hist.len() == LBFGS_HISTORY {
                    s_hist.pop_front();
                    y_hist.pop_front();
                    rho_hist.pop_front();
                }
                s_hist.push_back(s_vec);
                y_hist.push_back(y_vec);
                rho_hist.push_back(1.0 / sy);
            }

            parameters.copy_from_slice(&trial);
            gradient.copy_from_slice(&next_gradient);
            hessian.copy_from_slice(&next_hessian);
            current = next_obj;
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
