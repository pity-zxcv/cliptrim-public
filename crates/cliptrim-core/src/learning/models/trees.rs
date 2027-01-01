//! 層 B-2: 小さな勾配ブースティング木（docs/auto-cut-learning-plan.md §5.3）。
//!
//! 深さ 3・最大 200 本・学習率 0.05・ヒストグラム分割・早期打ち切り。乱数は使わず、
//! 分割候補の走査順と同値の扱いを固定しているので**同じ入力なら同じ木**になる（計画書 §5.5）。
//!
//! 二乗誤差の残差に対して回帰木を当てる（ロジスティック損失の勾配 = 予測確率 − ラベル）。
//! 予測は「初期値 ＋ 学習率 × 各木の出力」をロジスティック関数へ通したもの。
//!
//! 学習例 20 本以上で学習し、交差検証の成績がロジスティック回帰を上回るときだけ採用する
//! （計画書 §5.3）。その判断は `Trainer` が行い、この型は学習と予測だけを担う。
//!
//! C# `ClipTrim.Core.Learning.Models.BoostedTrees`。

use crate::learning::features;

use super::SegmentScorer;
use super::logistic::sigmoid;
use super::matrix::SegmentMatrix;
use serde::{Deserialize, Serialize};
/// 木 1 本のうちのノード。葉は `feature` が -1。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TreeSplit {
    /// 分割に使う列。葉なら -1。
    #[serde(rename = "Feature", default)]
    pub feature: i32,
    /// しきい値（標準化後の値）。
    #[serde(rename = "Threshold", default)]
    pub threshold: f64,
    /// しきい値以下の子。
    #[serde(rename = "Left", default)]
    pub left: i32,
    /// しきい値より大きい子。
    #[serde(rename = "Right", default)]
    pub right: i32,
    /// 葉の出力。
    #[serde(rename = "Value", default)]
    pub value: f64,
}

/// 学習に必要な学習例（録画）の下限。
pub const MINIMUM_EXAMPLES: usize = 20;

/// 木の最大本数。
pub const MAXIMUM_TREES: usize = 200;

/// 学習率。
pub const DEFAULT_LEARNING_RATE: f64 = 0.05;

/// 木の深さ。
pub const MAXIMUM_DEPTH: usize = 3;

/// 葉の最小サンプル重み（これ未満は分割しない）。
pub const MINIMUM_LEAF_WEIGHT: f64 = 1.0;

/// 分割で改善が見られない状態がこの本数続いたら打ち切る。
pub const EARLY_STOPPING_ROUNDS: usize = 15;

/// これ未満の相対改善は「改善なし」とみなす（ノイズで木を増やさない）。
pub const MINIMUM_RELATIVE_IMPROVEMENT: f64 = 1e-4;

/// 葉の L2 正則化（ニュートンステップの分母に加える）。
const LEAF_L2_REGULARIZATION: f64 = 1.0;

/// 葉の出力（ロジット増分）の絶対値上限。
const MAXIMUM_LEAF_VALUE: f64 = 5.0;

/// ヒストグラムのビン数。
pub const BINS: usize = 32;

/// 層 B-2: 小さな勾配ブースティング木。
#[derive(Debug, Clone)]
pub struct BoostedTrees {
    feature_schema_version: i32,
    column_count: usize,
    initial_logit: f64,
    learning_rate: f64,
    mean: Vec<f64>,
    scale: Vec<f64>,
    tree_weights: Vec<f64>,
    tree_feature: Vec<i32>,
    tree_threshold: Vec<f64>,
    left_child: Vec<i32>,
    right_child: Vec<i32>,
    leaf_value: Vec<f64>,
    root_per_tree: Vec<i32>,
}

/// `BoostedTrees::new` の部品一式（引数が多いので構造体にまとめる）。
pub struct BoostedTreesParts {
    pub feature_schema_version: i32,
    pub column_count: usize,
    pub initial_logit: f64,
    pub learning_rate: f64,
    pub mean: Vec<f64>,
    pub scale: Vec<f64>,
    pub tree_weights: Vec<f64>,
    pub tree_feature: Vec<i32>,
    pub tree_threshold: Vec<f64>,
    pub left_child: Vec<i32>,
    pub right_child: Vec<i32>,
    pub leaf_value: Vec<f64>,
    pub root_per_tree: Vec<i32>,
}

impl BoostedTrees {
    fn new(parts: BoostedTreesParts) -> Self {
        Self {
            feature_schema_version: parts.feature_schema_version,
            column_count: parts.column_count,
            initial_logit: parts.initial_logit,
            learning_rate: parts.learning_rate,
            mean: parts.mean,
            scale: parts.scale,
            tree_weights: parts.tree_weights,
            tree_feature: parts.tree_feature,
            tree_threshold: parts.tree_threshold,
            left_child: parts.left_child,
            right_child: parts.right_child,
            leaf_value: parts.leaf_value,
            root_per_tree: parts.root_per_tree,
        }
    }

    /// 学習時の特徴量定義の版。
    pub fn feature_schema_version(&self) -> i32 {
        self.feature_schema_version
    }

    /// 入力の列数（特徴量＋層 A の 1 列）。
    pub fn column_count(&self) -> usize {
        self.column_count
    }

    /// 初期値（ロジット）。
    pub fn initial_logit(&self) -> f64 {
        self.initial_logit
    }

    /// 学習率。
    pub fn learning_rate(&self) -> f64 {
        self.learning_rate
    }

    /// 標準化の平均。
    pub fn mean(&self) -> &[f64] {
        &self.mean
    }

    /// 標準化のスケール。
    pub fn scale(&self) -> &[f64] {
        &self.scale
    }

    /// 木の本数。
    pub fn tree_count(&self) -> usize {
        self.root_per_tree.len()
    }

    /// 標準化した値での木の構造（保存形式）。木ごとの根。
    pub fn roots(&self) -> &[i32] {
        &self.root_per_tree
    }

    pub fn feature(&self) -> &[i32] {
        &self.tree_feature
    }

    pub fn threshold(&self) -> &[f64] {
        &self.tree_threshold
    }

    pub fn left_child(&self) -> &[i32] {
        &self.left_child
    }

    pub fn right_child(&self) -> &[i32] {
        &self.right_child
    }

    pub fn leaf_values(&self) -> &[f64] {
        &self.leaf_value
    }

    pub fn weights(&self) -> &[f64] {
        &self.tree_weights
    }

    /// 1 行分の確率（先頭 `max_trees` 本の木だけを使う）。
    pub fn probability_up_to(&self, row: &[f64], max_trees: usize) -> f64 {
        let mut logit = self.initial_logit;
        let dimension = self
            .column_count
            .min(row.len())
            .min(self.mean.len())
            .min(self.scale.len());
        let max_steps = self.tree_feature.len();
        let limit = max_trees.min(self.root_per_tree.len());
        for (tree, &root) in self.root_per_tree[..limit].iter().enumerate() {
            if root < 0 || (root as usize) >= self.tree_feature.len() {
                continue;
            }
            let mut node = root as usize;
            let mut steps = 0usize;
            while self.tree_feature[node] >= 0 && steps < max_steps {
                steps += 1;
                let feature = self.tree_feature[node] as usize;
                let next = if feature >= dimension {
                    self.right_child[node]
                } else {
                    let scale = self.scale[feature];
                    let value = if scale.is_finite() && scale > 0.0 {
                        (row[feature] - self.mean[feature]) / scale
                    } else {
                        0.0
                    };
                    if value <= self.tree_threshold[node] {
                        self.left_child[node]
                    } else {
                        self.right_child[node]
                    }
                };
                if next < 0 || (next as usize) >= self.tree_feature.len() {
                    break;
                }
                node = next as usize;
            }

            let contribution = self.tree_weights[tree] * self.leaf_value[node];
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

    /// 1 行分の確率。
    pub fn probability(&self, row: &[f64]) -> f64 {
        self.probability_up_to(row, self.root_per_tree.len())
    }

    /// 指定本数までの木で全行の確率を計算する（OOF 最適木本数の適用に使う）。
    pub(crate) fn score_up_to(&self, matrix: &SegmentMatrix, max_trees: usize) -> Vec<f64> {
        let mut scores = Vec::with_capacity(matrix.row_count());
        for row in 0..matrix.row_count() {
            scores.push(self.probability_up_to(matrix.row(row), max_trees));
        }
        scores
    }

    /// 各木本数 `1..=tree_count()` ごとの録画均等重み付き対数損失を `loss_by_trees` に加算する。
    pub(crate) fn accumulate_oof_tree_losses(
        &self,
        matrix: &SegmentMatrix,
        labels: &[bool],
        loss_by_trees: &mut [f64],
    ) {
        let rows = matrix.row_count().min(labels.len());
        let trees = self.root_per_tree.len().min(loss_by_trees.len());
        if rows == 0 || trees == 0 {
            return;
        }
        let dimension = self.column_count.min(self.mean.len()).min(self.scale.len());
        let max_steps = self.tree_feature.len();
        let row_weight = 1.0 / rows as f64;
        for row_idx in 0..rows {
            let row = matrix.row(row_idx);
            let dim = dimension.min(row.len());
            let target = if labels[row_idx] { 1.0 } else { 0.0 };
            let mut logit = self.initial_logit;
            for (tree, &root) in self.root_per_tree[..trees].iter().enumerate() {
                if root >= 0 && (root as usize) < self.tree_feature.len() {
                    let mut node = root as usize;
                    let mut steps = 0usize;
                    while self.tree_feature[node] >= 0 && steps < max_steps {
                        steps += 1;
                        let feature = self.tree_feature[node] as usize;
                        let next = if feature >= dim {
                            self.right_child[node]
                        } else {
                            let scale = self.scale[feature];
                            let value = if scale.is_finite() && scale > 0.0 {
                                (row[feature] - self.mean[feature]) / scale
                            } else {
                                0.0
                            };
                            if value <= self.tree_threshold[node] {
                                self.left_child[node]
                            } else {
                                self.right_child[node]
                            }
                        };
                        if next < 0 || (next as usize) >= self.tree_feature.len() {
                            break;
                        }
                        node = next as usize;
                    }
                    let contribution = self.tree_weights[tree] * self.leaf_value[node];
                    if contribution.is_finite() {
                        logit += contribution;
                    }
                }
                let p = if logit.is_finite() {
                    sigmoid(logit)
                } else {
                    0.5
                };
                loss_by_trees[tree] += row_weight * log_loss(target, p);
            }
        }
    }

    /// 保存された値から復元する（`TrainedModel` の読み込みに使う）。
    ///
    /// - `nodes`: 平坦に並べたノード。
    /// - `roots`: 木ごとの根。
    /// - `tree_weights`: 木ごとの重み。
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        feature_schema_version: i32,
        column_count: usize,
        initial_logit: f64,
        learning_rate: f64,
        mean: Vec<f64>,
        scale: Vec<f64>,
        nodes: &[TreeSplit],
        roots: &[i32],
        tree_weights: &[f64],
    ) -> Option<Self> {
        if roots.is_empty() || roots.len() != tree_weights.len() || nodes.is_empty() {
            return None;
        }
        if !initial_logit.is_finite() || !learning_rate.is_finite() {
            return None;
        }
        if tree_weights.iter().any(|w| !w.is_finite()) {
            return None;
        }
        if roots
            .iter()
            .any(|&root| root < 0 || root as usize >= nodes.len())
        {
            return None;
        }
        if mean.len() < column_count || scale.len() < column_count {
            return None;
        }
        if mean[..column_count].iter().any(|v| !v.is_finite())
            || scale[..column_count]
                .iter()
                .any(|v| !v.is_finite() || *v <= 0.0)
        {
            return None;
        }

        let mut feature = Vec::with_capacity(nodes.len());
        let mut threshold = Vec::with_capacity(nodes.len());
        let mut left = Vec::with_capacity(nodes.len());
        let mut right = Vec::with_capacity(nodes.len());
        let mut value = Vec::with_capacity(nodes.len());
        for node in nodes {
            if !node.threshold.is_finite() || !node.value.is_finite() {
                return None;
            }
            // 葉（feature < 0）の子は -1 なので検査しない。以前は葉も弾いていて、
            // 保存したブースティング木を読み戻すと常に None（＝読めない）になっていた。
            if node.feature >= 0
                && (node.feature as usize >= column_count
                    || node.left < 0
                    || node.left as usize >= nodes.len()
                    || node.right < 0
                    || node.right as usize >= nodes.len())
            {
                return None;
            }
            feature.push(node.feature);
            threshold.push(node.threshold);
            left.push(node.left);
            right.push(node.right);
            value.push(node.value);
        }

        if has_cycle(nodes, roots) {
            return None;
        }

        Some(Self::new(BoostedTreesParts {
            feature_schema_version,
            column_count,
            initial_logit,
            learning_rate,
            mean,
            scale,
            tree_weights: tree_weights.to_vec(),
            tree_feature: feature,
            tree_threshold: threshold,
            left_child: left,
            right_child: right,
            leaf_value: value,
            root_per_tree: roots.to_vec(),
        }))
    }

    /// 保存用にノードを平坦な配列で返す。
    pub fn to_nodes(&self) -> Vec<TreeSplit> {
        let mut nodes = Vec::with_capacity(self.tree_feature.len());
        for i in 0..self.tree_feature.len() {
            nodes.push(TreeSplit {
                feature: self.tree_feature[i],
                threshold: self.tree_threshold[i],
                left: self.left_child[i],
                right: self.right_child[i],
                value: self.leaf_value[i],
            });
        }

        nodes
    }

    /// 学習する。条件を満たさない（例が少ない・片方のクラスだけ）なら None。
    pub fn train(
        matrices: &[SegmentMatrix<'_>],
        labels: &[Vec<bool>],
        weights: &[Vec<f64>],
        learning_rate: f64,
        maximum_trees: usize,
        maximum_depth: usize,
    ) -> Option<Self> {
        Self::train_with_minimum(
            matrices,
            labels,
            weights,
            learning_rate,
            maximum_trees,
            maximum_depth,
            MINIMUM_EXAMPLES,
        )
    }

    /// 下限を変えて学習する。録画単位の交差検証では全体が `MINIMUM_EXAMPLES` 本あっても
    /// 各折は 1 本少ないため、折の学習だけは下限を緩めて全折を評価できるようにする
    /// （`Trainer` の LOO-CV からだけ呼ぶ。公開の `train` は `MINIMUM_EXAMPLES` 固定のまま）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn train_with_minimum(
        matrices: &[SegmentMatrix<'_>],
        labels: &[Vec<bool>],
        weights: &[Vec<f64>],
        learning_rate: f64,
        maximum_trees: usize,
        maximum_depth: usize,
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

        let mut bins = Vec::new();
        Self::train_flat(
            &mut design,
            &targets,
            &row_weights,
            &mut bins,
            learning_rate,
            maximum_trees,
            maximum_depth,
            minimum_examples,
            matrices.len(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn train_flat(
        design: &mut [f64],
        targets: &[f64],
        row_weights: &[f64],
        bins: &mut Vec<i32>,
        learning_rate: f64,
        maximum_trees: usize,
        maximum_depth: usize,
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
        let mut total = 0.0;
        for row in 0..targets.len() {
            positives += targets[row] * row_weights[row];
            total += row_weights[row];
        }

        let row_count = design.len() / dimension;
        if row_count == 0 || total <= 0.0 {
            return None;
        }
        if !(positives > 0.0) || !(total - positives > 0.0) {
            return None;
        }

        // ---- 標準化 ----
        let mut mean = vec![0.0; dimension];
        let mut scale = vec![0.0; dimension];
        for (row, vector) in design.chunks_exact(dimension).enumerate() {
            let weight = row_weights[row];
            for i in 0..dimension {
                mean[i] += vector[i] * weight;
            }
        }

        for m in mean.iter_mut() {
            *m /= total;
        }

        let mut variance = vec![0.0; dimension];
        for (row, vector) in design.chunks_exact(dimension).enumerate() {
            let weight = row_weights[row];
            for i in 0..dimension {
                let delta = vector[i] - mean[i];
                variance[i] += weight * delta * delta;
            }
        }

        for i in 0..dimension {
            let sigma = (variance[i] / total).sqrt();
            scale[i] = if sigma > 1e-9 { sigma } else { 1.0 };
        }

        for vector in design.chunks_exact_mut(dimension) {
            for i in 0..dimension {
                vector[i] = (vector[i] - mean[i]) / scale[i];
            }
        }

        // ---- ヒストグラム用のビンを 1 回だけ作る（木ごとに最小・最大を走査しない）----
        let mut feature_min = vec![0.0; dimension];
        let mut feature_width = vec![0.0; dimension];
        bins.clear();
        bins.resize(row_count * dimension, 0);
        for feature in 0..dimension {
            let mut minimum = f64::INFINITY;
            let mut maximum = f64::NEG_INFINITY;
            for vector in design.chunks_exact(dimension) {
                let value = vector[feature];
                if value < minimum {
                    minimum = value;
                }
                if value > maximum {
                    maximum = value;
                }
            }

            if !(maximum - minimum > 1e-12) {
                feature_min[feature] = 0.0;
                feature_width[feature] = 0.0;
                continue;
            }

            let width = (maximum - minimum) / BINS as f64;
            feature_min[feature] = minimum;
            feature_width[feature] = width;
            for (row, vector) in design.chunks_exact(dimension).enumerate() {
                bins[(feature * row_count) + row] =
                    (((vector[feature] - minimum) / width) as i64).clamp(0, BINS as i64 - 1) as i32;
            }
        }

        // ---- ブースティング ----
        let base_rate = (positives / total).clamp(0.01, 0.99);
        let initial_logit = (base_rate / (1.0 - base_rate)).ln();
        let mut predictions = vec![initial_logit; row_count];

        let mut tree_weights: Vec<f64> = Vec::with_capacity(maximum_trees);
        let mut tree_feature: Vec<i32> = Vec::new();
        let mut tree_threshold: Vec<f64> = Vec::new();
        let mut left_child: Vec<i32> = Vec::new();
        let mut right_child: Vec<i32> = Vec::new();
        let mut leaf_value: Vec<f64> = Vec::new();
        let mut roots: Vec<i32> = Vec::with_capacity(maximum_trees);
        let mut best_loss = f64::INFINITY;
        let mut best_tree_count = 0usize;
        let mut since_improvement = 0usize;
        let mut residuals = vec![0.0; row_count];
        let mut hessians = vec![0.0; row_count];
        let mut tree_indices = vec![0i32; row_count];
        let mut tree_index_scratch = vec![0i32; row_count];
        let mut tree_scratch = TreeScratch::new(BINS);

        for _iteration in 0..maximum_trees {
            // 1 次勾配（負の勾配＝残差）と 2 次勾配（ヘシアン p*(1-p)）。
            for row in 0..row_count {
                let p = sigmoid(predictions[row]);
                residuals[row] = targets[row] - p;
                hessians[row] = (p * (1.0 - p)).max(1e-6);
            }

            let mut tree = TreeBuilder::new(
                bins.as_slice(),
                &residuals,
                &hessians,
                row_weights,
                dimension,
                BINS,
                MINIMUM_LEAF_WEIGHT,
                &feature_min,
                &feature_width,
                std::mem::take(&mut tree_scratch),
            );
            for (position, index) in tree_indices.iter_mut().enumerate() {
                *index = position as i32;
            }
            let root = tree.build(&mut tree_indices, &mut tree_index_scratch, maximum_depth);
            if root < 0 {
                break;
            }

            // 木ごとのノード番号は 0 始まりなので、全体の配列へ足すときに先頭位置（offset）を加える。
            // 加えないと、2 本目以降の木も 1 本目のノードを指してしまう。
            let offset = tree_feature.len() as i32;
            roots.push(offset + root);
            for node in tree.standardized_nodes(offset) {
                tree_feature.push(node.feature);
                tree_threshold.push(node.threshold);
                left_child.push(node.left);
                right_child.push(node.right);
                leaf_value.push(node.value);
            }

            tree_weights.push(learning_rate);

            // 予測を更新して損失を見る。
            let mut loss = 0.0;
            for (row, vector) in design.chunks_exact(dimension).enumerate() {
                let delta = tree.evaluate(vector, root) * learning_rate;
                predictions[row] += delta;
                let probability = sigmoid(predictions[row]);
                loss += row_weights[row] * log_loss(targets[row], probability);
            }
            tree_scratch = tree.into_scratch();

            // 最初の 1 本は必ず「改善」とする（best_loss が無限大のとき inf - inf = NaN になり、
            // 比較が常に偽になって 15 本で打ち切られていた）。
            let improved = best_loss.is_infinite()
                || loss < best_loss - (best_loss * MINIMUM_RELATIVE_IMPROVEMENT);
            if improved {
                best_loss = loss;
                best_tree_count = roots.len();
                since_improvement = 0;
            } else {
                since_improvement += 1;
                if since_improvement >= EARLY_STOPPING_ROUNDS {
                    break;
                }
            }
        }

        // 早期打ち切り時に改善しなかった末尾の木と未使用ノードを両方巻き戻す。
        if best_tree_count > 0 && best_tree_count < roots.len() {
            let keep_nodes = roots[best_tree_count].max(0) as usize;
            roots.truncate(best_tree_count);
            tree_weights.truncate(best_tree_count);
            tree_feature.truncate(keep_nodes);
            tree_threshold.truncate(keep_nodes);
            left_child.truncate(keep_nodes);
            right_child.truncate(keep_nodes);
            leaf_value.truncate(keep_nodes);
        }

        if roots.is_empty() {
            return None;
        }

        Some(Self::new(BoostedTreesParts {
            feature_schema_version: features::FEATURE_SET_VERSION,
            column_count: dimension,
            initial_logit,
            learning_rate,
            mean,
            scale,
            tree_weights,
            tree_feature,
            tree_threshold,
            left_child,
            right_child,
            leaf_value,
            root_per_tree: roots,
        }))
    }
}

impl SegmentScorer for BoostedTrees {
    fn feature_schema_version(&self) -> i32 {
        self.feature_schema_version
    }

    fn column_count(&self) -> usize {
        self.column_count
    }

    fn name(&self) -> &'static str {
        "勾配ブースティング木"
    }

    fn score(&self, matrix: &SegmentMatrix) -> Vec<f64> {
        let mut scores = Vec::with_capacity(matrix.row_count());
        for row in 0..matrix.row_count() {
            scores.push(self.probability(matrix.row(row)));
        }
        scores
    }
}

fn log_loss(target: f64, probability: f64) -> f64 {
    let p = probability.clamp(1e-12, 1.0 - 1e-12);
    -((target * p.ln()) + ((1.0 - target) * (1.0 - p).ln()))
}

/// ビン番号の分割（ビン `bin` 以下は左）を、標準化した値の閾値（以下は左）へ換算する。
/// ビンの上端ちょうどの値は次のビンに入るので、上端の 1 つ手前の値を使う。
fn standardized_threshold(
    feature: usize,
    bin: i64,
    feature_min: &[f64],
    feature_width: &[f64],
) -> f64 {
    (feature_min[feature] + ((bin + 1) as f64 * feature_width[feature])).next_down()
}

/// 木のノードグラフに循環参照があるか検査する（壊れたモデル JSON で無限ループしないため）。
pub(crate) fn has_cycle(nodes: &[TreeSplit], roots: &[i32]) -> bool {
    // 0 = 未訪問, 1 = 訪問中（現在の探索経路上）, 2 = 完了
    let mut state = vec![0u8; nodes.len()];
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for &root in roots {
        if root < 0 || (root as usize) >= nodes.len() {
            return true;
        }
        let start = root as usize;
        if state[start] == 2 {
            continue;
        }
        stack.push((start, false));
        while let Some((node_index, expanded)) = stack.pop() {
            if expanded {
                state[node_index] = 2;
                continue;
            }
            if state[node_index] == 2 {
                continue;
            }
            if state[node_index] == 1 {
                return true;
            }
            state[node_index] = 1;
            stack.push((node_index, true));
            let node = nodes[node_index];
            if node.feature >= 0 {
                for child in [node.left, node.right] {
                    if child < 0 || (child as usize) >= nodes.len() {
                        return true;
                    }
                    let c = child as usize;
                    if state[c] == 1 {
                        return true;
                    }
                    if state[c] == 0 {
                        stack.push((c, false));
                    }
                }
            }
        }
    }
    false
}

/// 木ごとに再利用する作業領域。中身は木の構築には影響しない。
#[derive(Default)]
struct TreeScratch {
    feature: Vec<i32>,
    threshold: Vec<i64>,
    bin_sums: Vec<f64>,
    bin_hessians: Vec<f64>,
    bin_weights: Vec<f64>,
    left: Vec<i32>,
    right: Vec<i32>,
    value: Vec<f64>,
}

impl TreeScratch {
    fn new(bin_count: usize) -> Self {
        Self {
            feature: Vec::new(),
            threshold: Vec::new(),
            bin_sums: vec![0.0; bin_count],
            bin_hessians: vec![0.0; bin_count],
            bin_weights: vec![0.0; bin_count],
            left: Vec::new(),
            right: Vec::new(),
            value: Vec::new(),
        }
    }

    fn clear_nodes(&mut self) {
        self.feature.clear();
        self.threshold.clear();
        self.left.clear();
        self.right.clear();
        self.value.clear();
    }
}

/// 1 本の木を組み立てる。ノードは配列で持ち、葉は feature = -1 で表す。
struct TreeBuilder<'a> {
    bins: &'a [i32],
    targets: &'a [f64],
    hessians: &'a [f64],
    weights: &'a [f64],
    dimension: usize,
    bin_count: usize,
    minimum_leaf_weight: f64,
    feature_min: &'a [f64],
    feature_width: &'a [f64],

    feature: Vec<i32>,
    /// 学習中の分割はビン番号（i64 で `i32::MAX` 近くまで来ないが C# と同じ int 幅）。
    threshold: Vec<i64>,
    bin_sums: Vec<f64>,
    bin_hessians: Vec<f64>,
    bin_weights: Vec<f64>,
    left: Vec<i32>,
    right: Vec<i32>,
    value: Vec<f64>,
}

impl<'a> TreeBuilder<'a> {
    // 保存ではビン番号を標準化した境界値に戻し、子の番号を全体の配列に合わせる。
    fn standardized_nodes(&self, offset: i32) -> impl Iterator<Item = TreeSplit> + '_ {
        (0..self.feature.len()).map(move |i| {
            let feature = self.feature[i];
            let absolute = |child: i32| if child < 0 { -1 } else { offset + child };
            TreeSplit {
                feature,
                threshold: if feature < 0 {
                    0.0
                } else {
                    standardized_threshold(
                        feature as usize,
                        self.threshold[i],
                        self.feature_min,
                        self.feature_width,
                    )
                },
                left: absolute(self.left[i]),
                right: absolute(self.right[i]),
                value: self.value[i],
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        bins: &'a [i32],
        targets: &'a [f64],
        hessians: &'a [f64],
        weights: &'a [f64],
        dimension: usize,
        bin_count: usize,
        minimum_leaf_weight: f64,
        feature_min: &'a [f64],
        feature_width: &'a [f64],
        scratch: TreeScratch,
    ) -> Self {
        Self {
            bins,
            targets,
            hessians,
            weights,
            dimension,
            bin_count,
            minimum_leaf_weight,
            feature_min,
            feature_width,
            feature: scratch.feature,
            threshold: scratch.threshold,
            bin_sums: scratch.bin_sums,
            bin_hessians: scratch.bin_hessians,
            bin_weights: scratch.bin_weights,
            left: scratch.left,
            right: scratch.right,
            value: scratch.value,
        }
    }

    fn into_scratch(self) -> TreeScratch {
        let mut scratch = TreeScratch {
            feature: self.feature,
            threshold: self.threshold,
            bin_sums: self.bin_sums,
            bin_hessians: self.bin_hessians,
            bin_weights: self.bin_weights,
            left: self.left,
            right: self.right,
            value: self.value,
        };
        scratch.clear_nodes();
        scratch
    }

    fn bin(&self, row: usize, feature: usize) -> i32 {
        self.bins[(feature * self.targets.len()) + row]
    }

    fn build(&mut self, indices: &mut [i32], scratch: &mut [i32], maximum_depth: usize) -> i32 {
        self.build_node(indices, scratch, 0, maximum_depth)
    }

    /// ノードの出力（葉の値＝L2 正則化付きニュートンステップ）。
    /// 推論時（`standardized_threshold` 比較）と境界の判定を完全に一致させる。
    fn evaluate(&self, row: &[f64], mut node: i32) -> f64 {
        while self.feature[node as usize] >= 0 {
            let feature = self.feature[node as usize] as usize;
            let value = row[feature];
            let threshold = standardized_threshold(
                feature,
                self.threshold[node as usize],
                self.feature_min,
                self.feature_width,
            );
            node = if value <= threshold {
                self.left[node as usize]
            } else {
                self.right[node as usize]
            };
        }

        self.value[node as usize]
    }

    fn build_node(
        &mut self,
        indices: &mut [i32],
        scratch: &mut [i32],
        depth: usize,
        maximum_depth: usize,
    ) -> i32 {
        let mut grad_sum = 0.0;
        let mut hess_sum = 0.0;
        let mut weight = 0.0;
        for &index in indices.iter() {
            let w = self.weights[index as usize];
            grad_sum += w * self.targets[index as usize];
            hess_sum += w * self.hessians[index as usize];
            weight += w;
        }

        let leaf_val = if weight > 0.0 {
            (grad_sum / (hess_sum + LEAF_L2_REGULARIZATION))
                .clamp(-MAXIMUM_LEAF_VALUE, MAXIMUM_LEAF_VALUE)
        } else {
            0.0
        };

        if depth >= maximum_depth || indices.len() < 2 || weight < 2.0 * self.minimum_leaf_weight {
            return self.new_node(-1, 0, -1, -1, leaf_val);
        }

        let mut bin_sums = std::mem::take(&mut self.bin_sums);
        let mut bin_hessians = std::mem::take(&mut self.bin_hessians);
        let mut bin_weights = std::mem::take(&mut self.bin_weights);
        let (best_feature, best_bin, gain) = self.find_split(
            indices,
            grad_sum,
            hess_sum,
            weight,
            &mut bin_sums,
            &mut bin_hessians,
            &mut bin_weights,
        );
        self.bin_sums = bin_sums;
        self.bin_hessians = bin_hessians;
        self.bin_weights = bin_weights;
        if best_feature < 0 || !(gain > 0.0) {
            return self.new_node(-1, 0, -1, -1, leaf_val);
        }

        // 分割（同じ走査順で決まる。決定的）。左→右の順に安定分割し、
        // 再帰側が見る添字の並びを Vec を使った従来実装と同じに保つ。
        let mut left_len = 0usize;
        for &index in indices.iter() {
            let bin = self.bin(index as usize, best_feature as usize);
            if bin <= best_bin as i32 {
                scratch[left_len] = index;
                left_len += 1;
            }
        }
        let mut right_len = 0usize;
        for &index in indices.iter() {
            let bin = self.bin(index as usize, best_feature as usize);
            if bin > best_bin as i32 {
                scratch[left_len + right_len] = index;
                right_len += 1;
            }
        }
        indices.copy_from_slice(&scratch[..indices.len()]);

        if left_len == 0 || right_len == 0 {
            return self.new_node(-1, 0, -1, -1, leaf_val);
        }

        let (left, right) = indices.split_at_mut(left_len);
        let left_node = self.build_node(left, scratch, depth + 1, maximum_depth);
        let right_node = self.build_node(right, scratch, depth + 1, maximum_depth);
        self.new_node(best_feature, best_bin, left_node, right_node, leaf_val)
    }

    /// ヒストグラム分割。2 次勾配近似（L2 正則化付き）の利得が最大の分割を選ぶ（同点は列番号の小さい方）。
    #[allow(clippy::too_many_arguments)]
    fn find_split(
        &self,
        indices: &[i32],
        total_grad: f64,
        total_hess: f64,
        total_weight: f64,
        bin_sums: &mut [f64],
        bin_hessians: &mut [f64],
        bin_weights: &mut [f64],
    ) -> (i32, i64, f64) {
        if total_weight <= 0.0 {
            return (-1, 0, 0.0);
        }

        let mut best_feature = -1;
        let mut best_bin = 0i64;
        let mut best_gain = 0.0;
        let parent_score = (total_grad * total_grad) / (total_hess + LEAF_L2_REGULARIZATION);

        for feature in 0..self.dimension {
            if !(self.feature_width[feature] > 0.0) {
                continue;
            }

            bin_sums.iter_mut().for_each(|v| *v = 0.0);
            bin_hessians.iter_mut().for_each(|v| *v = 0.0);
            bin_weights.iter_mut().for_each(|v| *v = 0.0);
            for &index in indices {
                let idx = index as usize;
                let bin = self.bin(idx, feature) as usize;
                let w = self.weights[idx];
                bin_sums[bin] += w * self.targets[idx];
                bin_hessians[bin] += w * self.hessians[idx];
                bin_weights[bin] += w;
            }

            let mut left_grad = 0.0;
            let mut left_hess = 0.0;
            let mut left_weight = 0.0;
            for bin in 0..self.bin_count - 1 {
                left_grad += bin_sums[bin];
                left_hess += bin_hessians[bin];
                left_weight += bin_weights[bin];
                let right_weight = total_weight - left_weight;
                if left_weight < self.minimum_leaf_weight || right_weight < self.minimum_leaf_weight
                {
                    continue;
                }

                let right_grad = total_grad - left_grad;
                let right_hess = (total_hess - left_hess).max(0.0);
                let gain = ((left_grad * left_grad) / (left_hess + LEAF_L2_REGULARIZATION))
                    + ((right_grad * right_grad) / (right_hess + LEAF_L2_REGULARIZATION))
                    - parent_score;

                if gain > best_gain + 1e-12 {
                    best_gain = gain;
                    best_feature = feature as i32;
                    best_bin = bin as i64;
                }
            }
        }

        if best_feature < 0 || best_gain <= 0.0 {
            (-1, 0, 0.0)
        } else {
            (best_feature, best_bin, best_gain)
        }
    }

    fn new_node(&mut self, feature: i32, bin: i64, left: i32, right: i32, value: f64) -> i32 {
        self.feature.push(feature);
        self.threshold.push(bin);
        self.left.push(left);
        self.right.push(right);
        self.value.push(value);
        self.feature.len() as i32 - 1
    }
}
