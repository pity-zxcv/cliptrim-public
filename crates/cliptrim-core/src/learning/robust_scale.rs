//! 録画内正規化に使う頑健統計（C# `ClipTrim.Core.Learning.RobustScale`、
//! docs/auto-cut-learning-plan.md §5.1）。
//!
//! 音量・ビットレートは録画ごとに水準が違う。生の値をそのまま学習すると
//! 「録画の違い」を覚えてしまうので、中央値と MAD による頑健 z 値と
//! 録画内順位へ変換して水準差を吸収する。すべて決定的。

/// MAD を標準偏差へ換算する係数（正規分布のとき 1.4826）。
pub const MAD_TO_SIGMA: f64 = 1.4826;

/// z 値の上限。外れ値 1 個で列全体が潰れるのを防ぐ。
pub const MAXIMUM_Z: f64 = 8.0;

/// MAD がこれ未満なら「ばらつきが無い」とみなし、標準偏差で代用する。
const MINIMUM_SPREAD: f64 = 1e-9;

/// 中央値。空なら 0。
pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[middle]
    } else {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    }
}

/// 中央値絶対偏差（MAD）。
pub fn mad(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let center = median(values);
    let deviations: Vec<f64> = values.iter().map(|v| (v - center).abs()).collect();
    median(&deviations)
}

/// 頑健 z 値へ変換する。中央値 0・スケール 1 が基準。`MAXIMUM_Z` で頭打ち。
///
/// ばらつき（MAD）が 0 の信号では標準偏差で代用し、それも 0 なら全部 0（情報なし）。
pub fn normalize(values: &[f64]) -> Vec<f64> {
    let count = values.len();
    let mut result = vec![0.0; count];
    if count == 0 {
        return result;
    }

    let center = median(values);
    let mut scale = mad(values) * MAD_TO_SIGMA;
    if !(scale > MINIMUM_SPREAD) {
        scale = standard_deviation(values, center);
    }
    if !(scale > MINIMUM_SPREAD) {
        return result;
    }

    for (i, value) in values.iter().enumerate() {
        let mut z = (value - center) / scale;
        if z.is_nan() || z.is_infinite() {
            z = 0.0;
        }
        result[i] = z.clamp(-MAXIMUM_Z, MAXIMUM_Z);
    }

    result
}

/// 録画内順位を 0〜1 へ写す（同値は平均順位）。セグメントが 1 個、または全要素同値なら全 0（情報なし）。
pub fn ranks(values: &[f64]) -> Vec<f64> {
    let count = values.len();
    let mut result = vec![0.0; count];
    if count <= 1 {
        return result;
    }

    // 非有限値は 0.0 に潰してソート・タイ判定の破綻を防ぐ。
    let clean: Vec<f64> = values
        .iter()
        .map(|&v| if v.is_finite() { v } else { 0.0 })
        .collect();

    // (値, 元の添字) で安定ソート。同値の並びは結果に影響しない
    // （同値グループは全員に同じ平均順位を割り当てるため）。
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by(|&a, &b| clean[a].total_cmp(&clean[b]));

    // 全要素同値（音声なしの全 0 など）は情報なしとして全 0 を返す。
    // 0.5 を返すと文脈窓のエッジ（空窓 0.0）との段差で偽のスパイク特徴が生まれる。
    if (clean[order[count - 1]] - clean[order[0]]).abs() <= MINIMUM_SPREAD {
        return result;
    }

    let mut index = 0usize;
    while index < count {
        let mut group_end = index;
        while group_end + 1 < count && clean[order[group_end + 1]] == clean[order[index]] {
            group_end += 1;
        }

        let average_rank = (index + group_end) as f64 / 2.0;
        for i in index..=group_end {
            result[order[i]] = average_rank / (count - 1) as f64;
        }

        index = group_end + 1;
    }

    result
}

fn standard_deviation(values: &[f64], center: f64) -> f64 {
    let max_abs = values
        .iter()
        .filter(|v| v.is_finite())
        .map(|v| (v - center).abs())
        .fold(0.0f64, f64::max);
    if !(max_abs > 0.0) {
        return 0.0;
    }
    let mut sum = 0.0;
    for &value in values {
        if !value.is_finite() {
            continue;
        }
        let scaled = (value - center) / max_abs;
        sum += scaled * scaled;
    }
    max_abs * (sum / values.len() as f64).sqrt()
}
