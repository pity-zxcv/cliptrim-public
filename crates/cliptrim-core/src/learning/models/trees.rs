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
use crate::learning::trained_model::TreeSplit;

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

    /// 1 行分の確率。
    pub fn probability(&self, row: &[f64]) -> f64 {
        let mut logit = self.initial_logit;
        let dimension = self.column_count.min(row.len());
        for (tree, &root) in self.root_per_tree.iter().enumerate() {
            let mut node = root as usize;
            while self.tree_feature[node] >= 0 {
                let feature = self.tree_feature[node] as usize;
                if feature >= dimension {
                    node = self.right_child[node] as usize;
                    continue;
                }

                let value = (row[feature] - self.mean[feature]) / self.scale[feature];
                node = if value <= self.tree_threshold[node] {
                    self.left_child[node] as usize
                } else {
                    self.right_child[node] as usize
                };
            }

            logit += self.tree_weights[tree] * self.leaf_value[node];
        }

        sigmoid(logit)
    }

    /// 保存された値から復元する（`TrainedModel` の読み込みに使う）。
    ///
    /// - `nodes`: 平坦に並べたノード。
    /// - `roots`: 木ごとの根。
    /// - `tree_weights`: 木ごとの重み。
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
        if roots
            .iter()
            .any(|&root| root < 0 || root as usize >= nodes.len())
        {
            return None;
        }
        if mean.len() < column_count || scale.len() < column_count {
            return None;
        }

        let mut feature = Vec::with_capacity(nodes.len());
        let mut threshold = Vec::with_capacity(nodes.len());
        let mut left = Vec::with_capacity(nodes.len());
        let mut right = Vec::with_capacity(nodes.len());
        let mut value = Vec::with_capacity(nodes.len());
        for node in nodes {
            // 葉（feature < 0）の子は -1 なので検査しない。以前は葉も弾いていて、
            // 保存したブースティング木を読み戻すと常に None（＝読めない）になっていた。
            if node.feature >= 0
                && (node.left < 0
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
        let mut since_improvement = 0usize;
        let mut residuals = vec![0.0; row_count];
        let mut tree_indices = vec![0i32; row_count];
        let mut tree_index_scratch = vec![0i32; row_count];
        let mut tree_scratch = TreeScratch::new(BINS);

        for _iteration in 0..maximum_trees {
            // 残差（ロジスティック損失の負の勾配）。
            for row in 0..row_count {
                residuals[row] = targets[row] - sigmoid(predictions[row]);
            }

            let mut tree = TreeBuilder::new(
                bins.as_slice(),
                &residuals,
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
            for node in 0..tree.feature.len() {
                tree_feature.push(tree.feature[node]);
                // 学習中の木はビン番号で分割している。保存・予測は「標準化した値」で比べるので、
                // ビン番号をそのビンの上端（の直前）の値へ換算して持つ。換算しないと、予測時に
                // ビン番号（0〜31）と標準化値（おおむね -3〜3）を比べてしまい、木が別物になる。
                tree_threshold.push(if tree.feature[node] >= 0 {
                    standardized_threshold(
                        tree.feature[node] as usize,
                        tree.threshold[node],
                        &feature_min,
                        &feature_width,
                    )
                } else {
                    0.0
                });
                left_child.push(if tree.left[node] >= 0 {
                    offset + tree.left[node]
                } else {
                    -1
                });
                right_child.push(if tree.right[node] >= 0 {
                    offset + tree.right[node]
                } else {
                    -1
                });
                leaf_value.push(tree.value[node]);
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
                since_improvement = 0;
            } else {
                since_improvement += 1;
                if since_improvement >= EARLY_STOPPING_ROUNDS {
                    break;
                }
            }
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

/// 木ごとに再利用する作業領域。中身は木の構築には影響しない。
#[derive(Default)]
struct TreeScratch {
    feature: Vec<i32>,
    threshold: Vec<i64>,
    bin_sums: Vec<f64>,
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
    bin_weights: Vec<f64>,
    left: Vec<i32>,
    right: Vec<i32>,
    value: Vec<f64>,
}

impl<'a> TreeBuilder<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        bins: &'a [i32],
        targets: &'a [f64],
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
            weights,
            dimension,
            bin_count,
            minimum_leaf_weight,
            feature_min,
            feature_width,
            feature: scratch.feature,
            threshold: scratch.threshold,
            bin_sums: scratch.bin_sums,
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

    /// ノードの出力（葉の値＝残差の重み付き平均）。
    fn evaluate(&self, row: &[f64], mut node: i32) -> f64 {
        while self.feature[node as usize] >= 0 {
            let feature = self.feature[node as usize] as usize;
            let value = row[feature];
            let bin = if self.feature_width[feature] > 0.0 {
                (((value - self.feature_min[feature]) / self.feature_width[feature]) as i64)
                    .clamp(0, self.bin_count as i64 - 1)
            } else {
                0
            };
            node = if bin <= self.threshold[node as usize] {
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
        let mut sum = 0.0;
        let mut weight = 0.0;
        for &index in indices.iter() {
            sum += self.weights[index as usize] * self.targets[index as usize];
            weight += self.weights[index as usize];
        }

        let leaf = self.new_node(-1, 0, -1, -1, if weight > 0.0 { sum / weight } else { 0.0 });

        if depth >= maximum_depth || indices.len() < 2 || weight < 2.0 * self.minimum_leaf_weight {
            return leaf;
        }

        let mut bin_sums = std::mem::take(&mut self.bin_sums);
        let mut bin_weights = std::mem::take(&mut self.bin_weights);
        let (best_feature, best_bin, gain) =
            self.find_split(indices, sum, weight, &mut bin_sums, &mut bin_weights);
        self.bin_sums = bin_sums;
        self.bin_weights = bin_weights;
        if best_feature < 0 || !(gain > 0.0) {
            return leaf;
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
            return leaf;
        }

        let (left, right) = indices.split_at_mut(left_len);
        let left_node = self.build_node(left, scratch, depth + 1, maximum_depth);
        let right_node = self.build_node(right, scratch, depth + 1, maximum_depth);
        self.new_node(
            best_feature,
            best_bin,
            left_node,
            right_node,
            if weight > 0.0 { sum / weight } else { 0.0 },
        )
    }

    /// ヒストグラム分割。二乗誤差の減少量が最大の分割を選ぶ（同点は列番号の小さい方）。
    fn find_split(
        &self,
        indices: &[i32],
        total_sum: f64,
        total_weight: f64,
        bin_sums: &mut [f64],
        bin_weights: &mut [f64],
    ) -> (i32, i64, f64) {
        if total_weight <= 0.0 {
            return (-1, 0, 0.0);
        }

        let mut best_feature = -1;
        let mut best_bin = 0i64;
        let mut best_gain = 0.0;
        let parent_mean = total_sum / total_weight;
        let parent_gain = total_weight * parent_mean * parent_mean;

        for feature in 0..self.dimension {
            if !(self.feature_width[feature] > 0.0) {
                continue;
            }

            bin_sums.iter_mut().for_each(|v| *v = 0.0);
            bin_weights.iter_mut().for_each(|v| *v = 0.0);
            for &index in indices {
                let bin = self.bin(index as usize, feature) as usize;
                bin_sums[bin] += self.weights[index as usize] * self.targets[index as usize];
                bin_weights[bin] += self.weights[index as usize];
            }

            let mut left_sum = 0.0;
            let mut left_weight = 0.0;
            for bin in 0..self.bin_count - 1 {
                left_sum += bin_sums[bin];
                left_weight += bin_weights[bin];
                let right_weight = total_weight - left_weight;
                if left_weight < self.minimum_leaf_weight || right_weight < self.minimum_leaf_weight
                {
                    continue;
                }

                let left_mean = left_sum / left_weight;
                let right_mean = (total_sum - left_sum) / right_weight;
                let gain = ((left_weight * left_mean * left_mean)
                    + (right_weight * right_mean * right_mean))
                    - parent_gain;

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
