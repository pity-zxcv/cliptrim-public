//! セグメント確率の列から保存範囲を決める（docs/auto-cut-learning-plan.md §5.4）。
//!
//! 1. 2 状態（捨てる／残す）の Viterbi。コスト = −log 尤度 ＋ 切り替え罰則 λ_on / λ_off。
//!    「残すべきものを捨てる」側のコストに w_keep を掛け、**取りこぼしより取り過ぎに倒す**。
//! 2. 後処理: 最短長未満を捨て、小さい隙間を結合し、本数を上限まで絞る。
//! 3. 出力は必ず安全境界の上（`SegmentGrid` の点だけを返す）。
//!
//! 出力は保存計画の吸着規則と同じ端点になる。復号はセグメントの境界番号で範囲を作り、
//! それを `SegmentGrid` の PTS へ写すだけなので、
//! 「画面に出した範囲＝保存される範囲」が崩れない。
//!
//! C# `ClipTrim.Core.Learning.RangeDecoder`。

use serde::{Deserialize, Serialize};

use crate::learning::grid::SegmentGrid;
use crate::learning::robust_scale;

use super::features::RecordingFeatures;

/// 復号のパラメーター（交差検証の格子探索で選び、モデルと一緒に保存する）。
/// JSON の保存形式は PascalCase（C# `ModelStore` の `Decoder` オブジェクトと同じ）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DecoderParameters {
    /// 捨てる→残す の切り替え罰則 λ_on。
    #[serde(default)]
    pub on_penalty: f64,
    /// 残す→捨てる の切り替え罰則 λ_off。
    #[serde(default)]
    pub off_penalty: f64,
    /// 「残すべきものを捨てる」側のコストに掛ける係数 w_keep。2.0 で取り過ぎに倒す。
    #[serde(default)]
    pub keep_weight: f64,
    /// 残す確率のしきい値（これ未満は残さない）。
    #[serde(default)]
    pub keep_threshold: f64,
    /// 最短長（秒）。過去クリップ長の 5 パーセンタイル。
    #[serde(default)]
    pub minimum_length_seconds: f64,
    /// 本数の上限。0 なら無制限。
    #[serde(default)]
    pub maximum_clip_count: i32,
    /// この長さ以下の隙間は結合する（秒）。
    #[serde(default)]
    pub merge_gap_seconds: f64,
}

impl Default for DecoderParameters {
    /// 既定値（計画書 §5.4 の提案値）。
    fn default() -> Self {
        Self {
            on_penalty: 2.0,
            off_penalty: 1.0,
            keep_weight: 2.0,
            keep_threshold: 0.5,
            minimum_length_seconds: 0.0,
            maximum_clip_count: 0,
            merge_gap_seconds: 0.0,
        }
    }
}

/// 格子探索の候補（既定）。本番の既定値はここから選ぶ。
pub fn decoder_parameter_grid(
    minimum_length_seconds: f64,
    maximum_clip_count: i32,
    merge_gap_seconds: f64,
) -> Vec<DecoderParameters> {
    let mut grid = Vec::with_capacity(4 * 3 * 3 * 3);
    for on_penalty in [0.5, 1.0, 2.0, 3.0] {
        for off_penalty in [0.5, 1.0, 2.0] {
            for keep_weight in [1.0, 2.0, 3.0] {
                for threshold in [0.35, 0.5, 0.6] {
                    grid.push(DecoderParameters {
                        on_penalty,
                        off_penalty,
                        keep_weight,
                        keep_threshold: threshold,
                        minimum_length_seconds,
                        maximum_clip_count,
                        merge_gap_seconds,
                    });
                }
            }
        }
    }

    grid
}

/// 復号した 1 つの範囲（必ず安全境界の上）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecodedRange {
    /// 開始 PTS。
    pub start_pts: i64,
    /// 終了 PTS（排他）。
    pub end_pts_exclusive: i64,
    /// 信頼度（範囲内の平均確率 × 両端の確率の落差）。
    pub confidence: f64,
}

const EPSILON: f64 = 1e-12;

/// 確率の列を Viterbi で 2 値へ復号し、セグメントごとの「残す」マスクを返す。
/// マスクの長さは `grid.count()`（確率が短い分は false のまま）。
pub fn decode(
    features: &RecordingFeatures,
    probabilities: &[f64],
    parameters: &DecoderParameters,
) -> Vec<bool> {
    let grid = &features.context.grid;
    let count = grid.count().min(probabilities.len());
    let mut mask = vec![false; grid.count()];
    if count == 0 {
        return mask;
    }

    // Viterbi: 状態 0 = 捨てる, 1 = 残す。
    let mut cost = [0.0, parameters.on_penalty];
    let mut next = [0.0; 2];
    let mut back = vec![[0u8; 2]; count];

    for segment in 0..count {
        let p = probabilities[segment].clamp(EPSILON, 1.0 - EPSILON);
        // w_keep は「捨てる」側のコストに掛ける（計画書 §5.4「取りこぼしより取り過ぎに倒す」）。
        // 「残す」側に掛けると確率の低い区間を余計に捨てる＝意図と逆方向になる。
        let emission_discard = -(1.0 - p).ln() * parameters.keep_weight;
        let emission_keep = -p.ln();

        for state in 0..2 {
            let emission = if state == 1 {
                emission_keep
            } else {
                emission_discard
            };

            // 前の状態からの遷移（捨てる→残す: λ_on、残す→捨てる: λ_off）。
            let from_discard = cost[0] + transition_cost(0, state, parameters);
            let from_keep = cost[1] + transition_cost(1, state, parameters);
            if from_keep < from_discard {
                next[state] = from_keep + emission;
                back[segment][state] = 1;
            } else {
                next[state] = from_discard + emission;
                back[segment][state] = 0;
            }
        }

        cost = next;
    }

    // 最良の終状態から戻る。
    // keep_threshold は Viterbi 後のハードカットにすると遷移罰則や keep_weight による
    // 滑らかな連結・取り過ぎ設定と衝突するため、post_process のラン平均確率フィルタで適用する。
    let mut best = if cost[1] < cost[0] { 1usize } else { 0usize };
    let mut decoded = vec![false; count];
    for segment in (0..count).rev() {
        decoded[segment] = best == 1;
        best = back[segment][best] as usize;
    }

    mask[..count].copy_from_slice(&decoded);
    mask
}

/// 復号して後処理まで済ませた範囲を返す（必ず安全境界の上）。
pub fn decode_ranges(
    features: &RecordingFeatures,
    probabilities: &[f64],
    parameters: &DecoderParameters,
) -> Vec<DecodedRange> {
    let grid = &features.context.grid;
    let tick_seconds = seconds_per_tick(features);
    let mask = decode(features, probabilities, parameters);
    let mut runs = post_process(grid, &mask, probabilities, parameters, Some(tick_seconds));

    // Viterbi で分断されて最短長フィルタにより全滅した場合でも、
    // 確率の総和がしきい値を満たす最良の単一区間（[s, e]）があれば救済する（O(N^2) 累積和）。
    if runs.is_empty()
        && let Some(best) = best_single_span(grid, probabilities, parameters, tick_seconds)
    {
        runs.push(best);
    }

    runs.iter()
        .map(|&(start_segment, end_segment)| DecodedRange {
            start_pts: grid.start_pts(start_segment),
            end_pts_exclusive: grid.end_pts_exclusive(end_segment),
            confidence: confidence(probabilities, start_segment, end_segment),
        })
        .collect()
}

/// 累積和を用いて、最短長と平均確率しきい値を満たす最良の単一区間 `[start, end]` を探す。
fn best_single_span(
    grid: &SegmentGrid,
    probabilities: &[f64],
    parameters: &DecoderParameters,
    tick_seconds: f64,
) -> Option<(usize, usize)> {
    let count = grid.count().min(probabilities.len());
    if count == 0 {
        return None;
    }
    let min_segs = if parameters.minimum_length_seconds > 0.0 {
        minimum_segments(grid, parameters.minimum_length_seconds, Some(tick_seconds)).max(1)
    } else {
        1
    };
    if min_segs > count {
        return None;
    }
    let threshold = parameters.keep_threshold.max(0.5);
    let mut prefix_prob = vec![0.0; count + 1];
    let mut prefix_gain = vec![0.0; count + 1];
    for i in 0..count {
        let p = probabilities[i].clamp(EPSILON, 1.0 - EPSILON);
        prefix_prob[i + 1] = prefix_prob[i] + p;
        // 残す対数尤度 - 捨てる対数尤度（w_keep 込み）の区間利得
        let gain = (-p.ln()) - (-(1.0 - p).ln() * parameters.keep_weight);
        // gain は負ほど「残す」側が有利なので、符号反転して最大化対象にする
        prefix_gain[i + 1] = prefix_gain[i] - gain;
    }

    let mut best: Option<(usize, usize)> = None;
    let mut best_score = 0.0f64;
    for start in 0..=count - min_segs {
        for end in (start + min_segs - 1)..count {
            let len = (end - start + 1) as f64;
            let mean_p = (prefix_prob[end + 1] - prefix_prob[start]) / len;
            if mean_p < threshold {
                continue;
            }
            let span_gain = prefix_gain[end + 1] - prefix_gain[start];
            let penalty = parameters.on_penalty
                + if end + 1 < count {
                    parameters.off_penalty
                } else {
                    0.0
                };
            let net = span_gain - penalty;
            if net > best_score + 1e-12 {
                best_score = net;
                best = Some((start, end));
            }
        }
    }
    best
}

/// 後処理: 最短長・隙間の結合・本数上限。戻り値は (開始セグメント, 終了セグメント)（両端含む）。
///
/// `seconds_per_tick` が None のときは 1 tick = 1 秒として扱う（`default_seconds_per_tick`）。
pub fn post_process(
    grid: &SegmentGrid,
    mask: &[bool],
    probabilities: &[f64],
    parameters: &DecoderParameters,
    seconds_per_tick: Option<f64>,
) -> Vec<(usize, usize)> {
    let tick_to_seconds = seconds_per_tick.unwrap_or_else(|| default_seconds_per_tick(grid));

    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index < mask.len() {
        if !mask[index] {
            index += 1;
            continue;
        }

        let start = index;
        while index < mask.len() && mask[index] {
            index += 1;
        }
        runs.push((start, index - 1));
    }

    if runs.is_empty() {
        return runs;
    }

    // 1. 小さい隙間を先に結合する（分断された実クリップが最短長フィルタで消えるのを防ぐ）。
    if parameters.merge_gap_seconds > 0.0 && runs.len() > 1 {
        let per_segment = seconds_per_segment(grid, tick_to_seconds);
        let mut merged: Vec<(usize, usize)> = vec![runs[0]];
        for &run in &runs[1..] {
            let gap_segments = run.0 - merged[merged.len() - 1].1 - 1;
            let gap_seconds = gap_segments as f64 * per_segment;
            if gap_seconds <= parameters.merge_gap_seconds {
                let last = merged.len() - 1;
                merged[last].1 = run.1;
                continue;
            }

            merged.push(run);
        }

        runs = merged;
    }

    // 2. 最短長未満を捨てる（セグメント数へ換算。1 セグメントは必ず残す）。
    if parameters.minimum_length_seconds > 0.0 {
        let minimum_segments = minimum_segments(
            grid,
            parameters.minimum_length_seconds,
            Some(tick_to_seconds),
        );
        if minimum_segments > 1 {
            runs.retain(|run| (run.1 - run.0 + 1) >= minimum_segments);
        }
    }

    // 3. ラン全体の平均確率が keep_threshold 未満の偽陽性を落とす。
    if parameters.keep_threshold > 0.0 && !probabilities.is_empty() {
        runs.retain(|&(start, end)| {
            let last = end.min(probabilities.len() - 1);
            if last < start {
                return false;
            }
            let sum: f64 = probabilities[start..=last].iter().sum();
            let mean = sum / (last - start + 1) as f64;
            mean >= parameters.keep_threshold
        });
    }

    // 4. 本数の上限（信頼度の高い順に残す。同点は開始が早い方＝決定的）。
    if parameters.maximum_clip_count > 0 && runs.len() > parameters.maximum_clip_count as usize {
        let mut scored: Vec<((usize, usize), f64)> = runs
            .iter()
            .map(|&run| (run, confidence(probabilities, run.0, run.1)))
            .collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.0.cmp(&b.0.0))
        });
        let mut kept: Vec<(usize, usize)> = scored
            .into_iter()
            .take(parameters.maximum_clip_count as usize)
            .map(|(run, _)| run)
            .collect();
        kept.sort_by_key(|run| run.0);
        runs = kept;
    }

    runs
}

/// 復号候補の中から画面に出す 1 件を選ぶ。信頼度が最大のもの、
/// 同点は末尾寄り（終了が遅い方）。画面・交差検証・採用判定・CLI はすべて
/// この選択結果にそろえる（監査 learn#1。全候補で評価すると、見せない候補が
/// 当たっていても合格になるため、精度を過大評価してしまう）。
pub fn select_primary(ranges: &[DecodedRange]) -> Option<DecodedRange> {
    ranges.iter().copied().max_by(|a, b| {
        a.confidence
            .partial_cmp(&b.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.end_pts_exclusive.cmp(&b.end_pts_exclusive))
    })
}

/// 範囲の信頼度 = 範囲内の平均確率 × 両端の確率の落差。
pub fn confidence(probabilities: &[f64], start_segment: usize, end_segment: usize) -> f64 {
    if end_segment < start_segment {
        return 0.0;
    }

    if probabilities.is_empty() {
        return 0.0;
    }
    let last = end_segment.min(probabilities.len() - 1);
    if last < start_segment {
        return 0.0;
    }

    let mut sum = 0.0;
    for &p in &probabilities[start_segment..=last] {
        sum += p;
    }
    let mean = sum / (last - start_segment + 1) as f64;

    // 両端の落差: 開始の手前・終了の直後と、範囲内の平均との差（境界がはっきりしているほど高い）。
    // 録画端に接する側は外側の確率が無いため、存在する側だけで平均を取る（先頭バイアスを避ける）。
    let mut drop_sum = 0.0;
    let mut drop_count = 0usize;
    if start_segment > 0 {
        drop_sum += (mean - probabilities[start_segment - 1]).max(0.0);
        drop_count += 1;
    }
    if last + 1 < probabilities.len() {
        drop_sum += (mean - probabilities[last + 1]).max(0.0);
        drop_count += 1;
    }
    let drop = if drop_count > 0 {
        drop_sum / drop_count as f64
    } else {
        0.0
    };

    (mean * (0.5 + drop)).clamp(0.0, 1.0)
}

/// 最短長（秒）をセグメント数へ換算する（1 以上）。
pub fn minimum_segments(
    grid: &SegmentGrid,
    minimum_length_seconds: f64,
    seconds_per_tick: Option<f64>,
) -> usize {
    if grid.count() == 0 || !(minimum_length_seconds > 0.0) {
        return 1;
    }

    let tick_to_seconds = seconds_per_tick.unwrap_or_else(|| default_seconds_per_tick(grid));
    let per_segment = seconds_per_segment(grid, tick_to_seconds);
    if !(per_segment > 0.0) {
        return 1;
    }
    ((minimum_length_seconds / per_segment).ceil() as i64).max(1) as usize
}

/// セグメント長の中央値（**秒**）。
///
/// 以前は tick の中央値をそのまま返していたため、隙間の秒数
/// （`gap_segments * seconds_per_segment`）が tick のまま扱われ、`merge_gap_seconds`
/// が少しでも正の値ならすべての隙間が「しきい値より長い」と判定されて結合されていた。
fn seconds_per_segment(grid: &SegmentGrid, seconds_per_tick: f64) -> f64 {
    if grid.count() == 0 || !(seconds_per_tick > 0.0) {
        return 0.0;
    }

    let total_ticks = grid.span_ticks();
    if total_ticks <= 0 {
        return 0.0;
    }

    let lengths: Vec<f64> = (0..grid.count())
        .map(|i| grid.length_ticks(i) as f64)
        .collect();

    // 中央値を tick→秒 の比で換算する。
    robust_scale::median(&lengths) * seconds_per_tick
}

/// 秒/tick が分からないときの既定（1 tick = 1 秒として扱う）。
fn default_seconds_per_tick(grid: &SegmentGrid) -> f64 {
    if grid.span_ticks() > 0 { 1.0 } else { 0.0 }
}

/// 特徴量から秒/tick を求める（録画全体の tick と秒から）。
fn seconds_per_tick(features: &RecordingFeatures) -> f64 {
    let grid = &features.context.grid;
    if grid.count() == 0 {
        return 0.0;
    }
    let span = grid.span_ticks();
    if span > 0 {
        features.context.duration_seconds / span as f64
    } else {
        0.0
    }
}

fn transition_cost(from: usize, to: usize, parameters: &DecoderParameters) -> f64 {
    if from == to {
        return 0.0;
    }
    if to == 1 {
        parameters.on_penalty
    } else {
        parameters.off_penalty
    }
}
