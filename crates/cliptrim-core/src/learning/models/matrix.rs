//! 学習・推論に渡す密な入力。セグメント 1 行 × (特徴量 ＋ 層 A の対数オッズ 1 列)。
//!
//! 層 A の対数オッズは録画ごとの `PositionPrior` から作るので、`RecordingFeatures`
//! には含めない。両方を 1 つの行列にまとめてから学習器へ渡す。
//! 列の末尾が必ず層 A の対数オッズで、その手前までが 5.1 の特徴量。
//!
//! 学習器はこの型だけを見る。特徴量の列の意味を変えたら特徴量定義の版が変わり、
//! 古いモデルは使われない。
//!
//! C# `ClipTrim.Core.Learning.Models.SegmentMatrix`。

use crate::learning::features::{self, RecordingFeatures};

/// 学習・推論に渡す密な入力。
pub struct SegmentMatrix<'a> {
    /// 元の特徴量。
    features: &'a RecordingFeatures,
    /// 層 A の対数オッズ（`row_count` と同じ長さ）。
    prior_log_odds: Vec<f64>,
    values: Vec<f64>,
    row_count: usize,
}

impl<'a> SegmentMatrix<'a> {
    /// 特徴量と層 A の対数オッズから行列を作る。`prior_log_odds` が短ければ 0 で埋める。
    pub fn create(features: &'a RecordingFeatures, prior_log_odds: Option<&[f64]>) -> Self {
        let row_count = features.segment_count();
        let column_count = features::feature_count() + 1;
        let mut values = Vec::with_capacity(row_count * column_count);
        let mut prior = vec![0.0; row_count];

        for (row, source) in features
            .values
            .chunks_exact(features.column_count)
            .enumerate()
        {
            let start = values.len();
            values.resize(start + column_count, 0.0);
            for (i, &value) in source.iter().enumerate() {
                values[start + i] = f64::from(value);
            }

            let mut log_odds = prior_log_odds
                .and_then(|list| list.get(row).copied())
                .unwrap_or(0.0);
            if log_odds.is_nan() || log_odds.is_infinite() {
                log_odds = 0.0;
            }

            prior[row] = log_odds;
            values[start + column_count - 1] = log_odds;
        }

        Self {
            features,
            prior_log_odds: prior,
            values,
            row_count,
        }
    }

    /// 元の特徴量。
    pub fn features(&self) -> &'a RecordingFeatures {
        self.features
    }

    /// 層 A の対数オッズ（`row_count` と同じ長さ）。
    pub fn prior_log_odds(&self) -> &[f64] {
        &self.prior_log_odds
    }

    /// 行数（セグメント数）。
    pub fn row_count(&self) -> usize {
        self.row_count
    }

    /// 列数（特徴量 ＋ 1）。
    pub fn column_count(&self) -> usize {
        features::feature_count() + 1
    }

    /// この行列の特徴量定義の版。
    pub fn feature_schema_version(&self) -> i32 {
        features::FEATURE_SET_VERSION
    }

    /// `row` 行目の値（変更してはいけない）。
    pub fn row(&self, row: usize) -> &[f64] {
        let column_count = self.column_count();
        let start = row * column_count;
        &self.values[start..start + column_count]
    }
}
