//! 学習器と予測器（C# `ClipTrim.Core.Learning.Models`）。

pub mod logistic;
mod matrix;
pub mod prior;
pub mod shape;
pub mod trees;

pub use logistic::LogisticModel;
pub use matrix::SegmentMatrix;
pub use prior::{PositionAnchor, PositionPrior};
pub use shape::ClipShapeStatistics;
pub use trees::BoostedTrees;

/// セグメントごとの「残す」確率を出すもの（docs/auto-cut-learning-plan.md §5.3）。
///
/// 層 A・B-1・B-2 を同じ形で扱えるようにする。外部ライブラリーを入れずに差し替えられるよう、
/// 学習器はこの抽象だけに依存する（計画書 §5.3 の `ISegmentScorer`）。
///
/// 学習済みモデルは [`SegmentScorer::feature_schema_version`] と [`SegmentScorer::column_count`]
/// を持ち、特徴量の定義が変わったら使わない（列の意味が違うモデルは当てにならない）。
pub trait SegmentScorer {
    /// このモデルが期待する特徴量の版。
    fn feature_schema_version(&self) -> i32;

    /// このモデルが期待する 1 行の列数（特徴量 ＋ 層 A の対数オッズ）。
    fn column_count(&self) -> usize;

    /// 説明用の名前（「層A」「ロジスティック回帰」など）。
    fn name(&self) -> &'static str;

    /// セグメントごとの「残す」確率（0〜1）を返す。
    fn score(&self, matrix: &SegmentMatrix) -> Vec<f64>;
}

/// モデルの種類（`TrainedModel.kind`）に対応するスコアラーの列挙。
#[derive(Debug, Clone)]
pub enum Scorer {
    Logistic(LogisticModel),
    Trees(BoostedTrees),
}

impl Scorer {
    /// セグメントごとの「残す」確率（0〜1）を返す。
    pub fn score(&self, matrix: &SegmentMatrix) -> Vec<f64> {
        match self {
            Scorer::Logistic(model) => model.score(matrix),
            Scorer::Trees(model) => model.score(matrix),
        }
    }
}
