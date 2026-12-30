//! 過去クリップの形の統計（docs/auto-cut-learning-plan.md §5.2・§5.4）。
//! 復号の後処理（最短長・本数上限）と、理由文の生成に使う。
//!
//! 記録が無いときは安全側（短すぎるクリップを捨てない・本数を絞らない）へ倒す。
//! 「まだ分からないから何もしない」が既定で、勝手に切り捨てない。
//!
//! C# `ClipTrim.Core.Learning.Models.ClipShapeStatistics`。

use crate::learning::robust_scale;

/// 過去クリップの形の統計。
#[derive(Debug, Clone, Default)]
pub struct ClipShapeStatistics {
    /// 保存できたクリップ 1 本ずつの長さ（秒）。
    pub clip_lengths_seconds: Vec<f64>,
    /// 録画ごとのクリップ数。
    pub clip_counts_per_recording: Vec<i32>,
}

/// 最短長の分位（計画書 §5.4 の 5 パーセンタイル）。
pub const MINIMUM_LENGTH_QUANTILE: f64 = 0.05;

/// ノイズ除けの最短長を、クリップ長の中央値の何倍まで許すか。
pub const NOISE_GUARD_MEDIAN_FRACTION: f64 = 0.25;

impl ClipShapeStatistics {
    pub(crate) fn decoder_limits(&self) -> (f64, i32) {
        let minimum = if self.is_empty() {
            0.0
        } else {
            self.minimum_length_noise_guard_seconds()
        };
        let maximum = self.maximum_clip_count();
        (minimum, if maximum > 0 { maximum + 1 } else { 0 })
    }

    /// 記録が無いときの値。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 過去クリップ長の 5 パーセンタイル（秒）。記録が無ければ 0。
    pub fn minimum_clip_length_seconds(&self) -> f64 {
        quantile(&self.clip_lengths_seconds, MINIMUM_LENGTH_QUANTILE)
    }

    /// 復号の後処理で「短すぎる＝ノイズ」を捨てるための最短長（秒）。
    ///
    /// [`minimum_clip_length_seconds`][Self::minimum_clip_length_seconds]（5 パーセンタイル）を
    /// そのまま下限に使うと、**予測した範囲がわずかに短いだけで丸ごと捨てられる**。
    /// 実測では、すべての正解が同じ長さの合成データで 5 パーセンタイル = 中央値 になり、
    /// 再現率が 0.915 → 0.366 へ落ちた（フィルターが「クリップ 1 本ぶんの長さ」を要求していた）。
    ///
    /// この値の目的は「1〜2 セグメントのノイズを落とす」ことなので、中央値の
    /// [`NOISE_GUARD_MEDIAN_FRACTION`] 倍を上限にする。長さの分布が狭い録画群でも
    /// 実クリップを捨てない。
    pub fn minimum_length_noise_guard_seconds(&self) -> f64 {
        if self.is_empty() {
            return 0.0;
        }
        let percentile = self.minimum_clip_length_seconds().max(0.0);
        let capped = self.median_clip_length_seconds() * NOISE_GUARD_MEDIAN_FRACTION;
        if capped > 0.0 {
            percentile.min(capped)
        } else {
            percentile
        }
    }

    /// 1 録画あたりの最大クリップ数。記録が無ければ 0（上限なしとして扱う）。
    pub fn maximum_clip_count(&self) -> i32 {
        self.clip_counts_per_recording
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
    }

    /// 1 録画あたりのクリップ数の中央値。理由文用。
    pub fn median_clip_count(&self) -> f64 {
        if self.clip_counts_per_recording.is_empty() {
            return 0.0;
        }
        let values: Vec<f64> = self
            .clip_counts_per_recording
            .iter()
            .map(|&v| v as f64)
            .collect();
        robust_scale::median(&values)
    }

    /// クリップ長の中央値（秒）。
    pub fn median_clip_length_seconds(&self) -> f64 {
        quantile(&self.clip_lengths_seconds, 0.5)
    }

    pub fn is_empty(&self) -> bool {
        self.clip_lengths_seconds.is_empty() && self.clip_counts_per_recording.is_empty()
    }
}

/// 分位（0〜1）。空なら 0。
pub fn quantile(values: &[f64], quantile: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    if values.len() == 1 {
        return values[0];
    }

    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let position = quantile.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lower = position.floor() as usize;
    let upper = (lower + 1).min(sorted.len() - 1);
    let fraction = position - lower as f64;
    sorted[lower] + ((sorted[upper] - sorted[lower]) * fraction)
}
