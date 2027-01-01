//! 層 A: 「いつも同じ位置を残す」癖だけを使う予測器（docs/auto-cut-learning-plan.md §5.2）。
//!
//! 3〜5 本の時点で信頼できるのは位置の癖だけ（計画書 §1）。そのため層 A は特徴量も信号も
//! 使わず、「録画の端から何秒のところを残したか」だけを見る。過去の全セグメントについて
//! 「端からの秒が同じ帯（2 秒刻み）に入ったセグメントのうち、残された割合」を事前確率にする。
//!
//! 帯は 2 秒刻みで、加法平滑化（`SMOOTHING`）を入れる。平滑化が無いと
//! 見たことの無い帯の確率が 0 になり、1 セグメントも残せなくなる。
//!
//! 末尾基準と先頭基準の両方を作り、検証成績の良い方を `preferred_anchor` に持つ。
//! 学習例が `MINIMUM_EXAMPLES` 本未満なら `is_insufficient` を立て、
//! 呼び出し側は層 A を使わない判断をする。
//!
//! `reasons` は人に説明できる文（「いつもの位置: 終わりの 35 秒前 〜 5 秒前」）を返す。
//! 提案の根拠表示と学習パネルでそのまま使う。
//!
//! C# `ClipTrim.Core.Learning.Models.PositionPrior`。

use crate::learning::base_signals::BaseSignals;
use crate::learning::examples::LearningExample;
use crate::learning::grid::SegmentGrid;
use crate::learning::weighting::SegmentWeighting;

use super::shape::ClipShapeStatistics;

/// 層 A（位置の癖）の基準にする端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionAnchor {
    /// 録画の末尾から測る（リプレイバッファーの典型。既定）。
    FromEnd,
    /// 録画の先頭から測る。
    FromStart,
}

impl PositionAnchor {
    /// 保存 JSON の値（"FromEnd" / "FromStart"）。
    pub fn as_json(self) -> &'static str {
        match self {
            PositionAnchor::FromEnd => "FromEnd",
            PositionAnchor::FromStart => "FromStart",
        }
    }

    /// 保存 JSON から読む（知らない値は None）。
    pub fn from_json(text: &str) -> Option<Self> {
        match text {
            "FromEnd" => Some(PositionAnchor::FromEnd),
            "FromStart" => Some(PositionAnchor::FromStart),
            _ => None,
        }
    }
}

/// 層 A を使うのに必要な学習例の下限。
pub const MINIMUM_EXAMPLES: usize = 3;

/// 帯の幅（秒）。
pub const BAND_SECONDS: f64 = 2.0;

/// 平滑化の強さ（その帯の全セグメント数に加える仮想カウント）。
pub const SMOOTHING: f64 = 8.0;

/// 確率の下限・上限（0 と 1 に張り付かせない）。
pub const MINIMUM_PROBABILITY: f64 = 0.01;

/// 層 A の予測器。
#[derive(Debug, Clone)]
pub struct PositionPrior {
    example_count: usize,
    preferred_anchor: PositionAnchor,
    shape: ClipShapeStatistics,
    from_end_keep: Vec<f64>,
    from_end_total: Vec<f64>,
    from_start_keep: Vec<f64>,
    from_start_total: Vec<f64>,
    start_offset_from_end: Vec<f64>,
    end_offset_from_end: Vec<f64>,
    start_offset_from_start: Vec<f64>,
    end_offset_from_start: Vec<f64>,
}

impl PositionPrior {
    pub(crate) fn decoder_limits(&self) -> (f64, i32) {
        self.shape.decoder_limits()
    }
    pub(crate) fn length_guard(&self) -> f64 {
        self.shape.minimum_length_noise_guard_seconds()
    }
    pub(crate) fn clip_limit(&self) -> i32 {
        let count = self.shape.maximum_clip_count();
        if count > 0 { count + 1 } else { 0 }
    }

    /// 層 A を作った学習例の数。
    pub fn example_count(&self) -> usize {
        self.example_count
    }

    /// 既定で使う基準（検証で選ぶまでは末尾基準）。
    pub fn preferred_anchor(&self) -> PositionAnchor {
        self.preferred_anchor
    }

    /// 過去クリップの形の統計（復号の後処理に使う）。
    pub fn shape(&self) -> &ClipShapeStatistics {
        &self.shape
    }

    /// 学習不足か（`MINIMUM_EXAMPLES` 未満）。
    pub fn is_insufficient(&self) -> bool {
        self.example_count < MINIMUM_EXAMPLES
    }

    /// 何も学んでいない状態（学習例 0 本）。
    pub fn empty() -> Self {
        Self {
            example_count: 0,
            preferred_anchor: PositionAnchor::FromEnd,
            shape: ClipShapeStatistics::empty(),
            from_end_keep: Vec::new(),
            from_end_total: Vec::new(),
            from_start_keep: Vec::new(),
            from_start_total: Vec::new(),
            start_offset_from_end: Vec::new(),
            end_offset_from_end: Vec::new(),
            start_offset_from_start: Vec::new(),
            end_offset_from_start: Vec::new(),
        }
    }

    /// 学習例から層 A を作る。録画ごとの秒換算は `BaseSignals::header` の time_base を使う。
    ///
    /// `examples` と `signals` は同じ並び。`is_trainable` が真のものだけが「層 A を作った例」に数えられる。
    pub fn train(examples: &[LearningExample], signals: &[BaseSignals]) -> Self {
        let example_refs: Vec<&LearningExample> = examples.iter().collect();
        let signal_refs: Vec<&BaseSignals> = signals.iter().collect();
        Self::train_refs(&example_refs, &signal_refs)
    }

    pub(crate) fn train_refs(examples: &[&LearningExample], signals: &[&BaseSignals]) -> Self {
        let length = examples.len().min(signals.len());
        let mut usable: Vec<usize> = Vec::with_capacity(length);
        for index in 0..length {
            let example = &examples[index];
            if !example.is_trainable() {
                continue;
            }
            let grid = &signals[index].grid;
            if grid.is_empty() {
                continue;
            }
            let seconds_per_tick = signals[index].header.seconds_per_tick();
            let duration_seconds = ((grid.end_pts_exclusive(grid.count() - 1) - grid.start_pts(0))
                as f64)
                * seconds_per_tick;
            if !(duration_seconds > 0.0) {
                continue;
            }
            usable.push(index);
        }

        // 層 B と同じく新しい録画ほど重く扱う（半減期 30 本）。
        let mut order = usable.clone();
        order.sort_by(|&a, &b| {
            let ta = {
                let c = signals[a].header.captured_at;
                if c.utc_ticks() > 0 {
                    c
                } else {
                    examples[a].updated_at
                }
            };
            let tb = {
                let c = signals[b].header.captured_at;
                if c.utc_ticks() > 0 {
                    c
                } else {
                    examples[b].updated_at
                }
            };
            tb.cmp(&ta).then(a.cmp(&b))
        });
        let mut rank_of = std::collections::HashMap::with_capacity(order.len());
        for (rank, &idx) in order.iter().enumerate() {
            rank_of.insert(idx, rank);
        }
        let weighting = SegmentWeighting::default();

        let mut from_end_keep: Vec<f64> = Vec::new();
        let mut from_end_total: Vec<f64> = Vec::new();
        let mut from_start_keep: Vec<f64> = Vec::new();
        let mut from_start_total: Vec<f64> = Vec::new();
        let mut start_offset_from_end: Vec<f64> = Vec::new();
        let mut end_offset_from_end: Vec<f64> = Vec::new();
        let mut start_offset_from_start: Vec<f64> = Vec::new();
        let mut end_offset_from_start: Vec<f64> = Vec::new();
        let mut clip_lengths: Vec<f64> = Vec::new();
        let mut clip_counts: Vec<i32> = Vec::new();
        let used = usable.len();

        for &index in &usable {
            let example = &examples[index];
            let signals1 = &signals[index];
            let grid = &signals1.grid;
            let seconds_per_tick = signals1.header.seconds_per_tick();
            let grid_start = grid.start_pts(0);
            let duration_seconds =
                ((grid.end_pts_exclusive(grid.count() - 1) - grid_start) as f64) * seconds_per_tick;
            let rec_weight = weighting.newness_weight(rank_of[&index], used);

            let band_count = band_count_of_duration(duration_seconds);
            ensure_size_f64(&mut from_end_keep, band_count);
            ensure_size_f64(&mut from_end_total, band_count);
            ensure_size_f64(&mut from_start_keep, band_count);
            ensure_size_f64(&mut from_start_total, band_count);

            let ranges: Vec<(i64, i64)> = example
                .kept_ranges
                .iter()
                .map(|range| (range.start_pts, range.end_pts))
                .collect();
            let keep_mask = grid.build_keep_mask(&ranges);

            // 分母: 全セグメントの「端からの秒」を新しさ重み付きで帯に数える。
            for segment in 0..grid.count() {
                let start_seconds =
                    ((grid.start_pts(segment) - grid_start) as f64) * seconds_per_tick;
                from_end_total[band_of(duration_seconds - start_seconds)] += rec_weight;
                from_start_total[band_of(start_seconds)] += rec_weight;
            }

            // 分子: 残されたセグメントだけを数える。
            for segment in 0..grid.count() {
                if !keep_mask[segment] {
                    continue;
                }
                let start_seconds =
                    ((grid.start_pts(segment) - grid_start) as f64) * seconds_per_tick;
                from_end_keep[band_of(duration_seconds - start_seconds)] += rec_weight;
                from_start_keep[band_of(start_seconds)] += rec_weight;
            }

            // 理由文用: クリップの端の分布。
            for range in &example.kept_ranges {
                let start = ((range.start_pts - grid_start) as f64) * seconds_per_tick;
                let end = ((range.end_pts - grid_start) as f64) * seconds_per_tick;
                start_offset_from_end.push((duration_seconds - start).max(0.0));
                end_offset_from_end.push((duration_seconds - end).max(0.0));
                start_offset_from_start.push(start.max(0.0));
                end_offset_from_start.push(end.max(0.0));
                clip_lengths.push((range.length_ticks() as f64) * seconds_per_tick);
            }

            clip_counts.push(example.kept_ranges.len() as i32);
        }

        Self {
            example_count: used,
            preferred_anchor: PositionAnchor::FromEnd,
            shape: ClipShapeStatistics {
                clip_lengths_seconds: clip_lengths,
                clip_counts_per_recording: clip_counts,
            },
            from_end_keep,
            from_end_total,
            from_start_keep,
            from_start_total,
            start_offset_from_end,
            end_offset_from_end,
            start_offset_from_start,
            end_offset_from_start,
        }
    }

    /// 検証で選んだ基準を差し替えた複製を返す。
    pub fn with_preferred_anchor(&self, anchor: PositionAnchor) -> Self {
        let mut clone = self.clone();
        clone.preferred_anchor = anchor;
        clone
    }

    /// この録画のセグメントごとの事前確率（0〜1）。
    ///
    /// - `grid`: 対象の録画のセグメント列。
    /// - `seconds_per_tick`: 映像 time_base の 1 tick の秒。
    /// - `anchor`: 測る端。None なら `preferred_anchor`。
    pub fn scores(
        &self,
        grid: &SegmentGrid,
        seconds_per_tick: f64,
        anchor: Option<PositionAnchor>,
    ) -> Vec<f64> {
        let mut scores = Vec::with_capacity(grid.count());
        for segment in 0..grid.count() {
            scores.push(self.probability(grid, segment, seconds_per_tick, anchor));
        }
        scores
    }

    /// セグメント 1 個の事前確率。
    pub fn probability(
        &self,
        grid: &SegmentGrid,
        segment: usize,
        seconds_per_tick: f64,
        anchor: Option<PositionAnchor>,
    ) -> f64 {
        let use_anchor = anchor.unwrap_or(self.preferred_anchor);
        if grid.is_empty() {
            return 0.5;
        }

        let grid_start = grid.start_pts(0);
        let duration_seconds =
            ((grid.end_pts_exclusive(grid.count() - 1) - grid_start) as f64) * seconds_per_tick;
        if !(duration_seconds > 0.0) {
            return 0.5;
        }

        let start_seconds = ((grid.start_pts(segment) - grid_start) as f64) * seconds_per_tick;
        let from_end_seconds = (duration_seconds - start_seconds).max(0.0);

        let (keep, total) = match use_anchor {
            PositionAnchor::FromEnd => (&self.from_end_keep, &self.from_end_total),
            PositionAnchor::FromStart => (&self.from_start_keep, &self.from_start_total),
        };
        if keep.is_empty() {
            return 0.5;
        }

        let band = band_of(match use_anchor {
            PositionAnchor::FromEnd => from_end_seconds,
            PositionAnchor::FromStart => start_seconds,
        })
        .min(keep.len() - 1);
        // 隣接帯（±2 帯 = ±4 秒）をガウスカーネル（σ = 1 帯）で滑らかに集計し、
        // 初期 3〜7 本でも境界がガタつかない事前確率にする。
        const KERNEL: [(isize, f64); 5] = [
            (-2, 0.1353352832366127),
            (-1, 0.6065306597126334),
            (0, 1.0),
            (1, 0.6065306597126334),
            (2, 0.1353352832366127),
        ];
        let mut smooth_keep = 0.0;
        let mut smooth_total = 0.0;
        for &(offset, kw) in &KERNEL {
            let idx = band as isize + offset;
            if idx >= 0 && (idx as usize) < keep.len() {
                smooth_keep += kw * keep[idx as usize];
                smooth_total += kw * total[idx as usize];
            }
        }
        let probability =
            (smooth_keep + SMOOTHING * prior_mean(keep, total)) / (smooth_total + SMOOTHING);
        probability.clamp(MINIMUM_PROBABILITY, 1.0 - MINIMUM_PROBABILITY)
    }

    /// セグメントごとの事前確率を、層 B の入力用の対数オッズへ変換する
    /// （`SegmentMatrix` の契約）。
    ///
    /// 確率のまま渡すと 0〜1 に張り付いてしまい、層 B の係数が層 A を上書きできない。
    /// 学習（`Trainer`）と推論（`TrainedModel::score`）で必ず同じ変換を通すこと。
    pub fn to_log_odds(probabilities: &[f64]) -> Vec<f64> {
        probabilities
            .iter()
            .map(|&p| {
                let probability = p.clamp(1e-6, 1.0 - 1e-6);
                (probability / (1.0 - probability)).ln()
            })
            .collect()
    }

    /// 層 B-1 の入力に使う対数オッズ。
    pub fn log_odds(
        &self,
        grid: &SegmentGrid,
        segment: usize,
        seconds_per_tick: f64,
        anchor: Option<PositionAnchor>,
    ) -> f64 {
        let probability = self.probability(grid, segment, seconds_per_tick, anchor);
        (probability / (1.0 - probability)).ln()
    }

    /// 人に見せる理由文（計画書 §5.2 の「いつもの位置」）。
    ///
    /// `anchor`: 説明に使う端。None なら `preferred_anchor`。
    pub fn reasons(&self, anchor: Option<PositionAnchor>) -> Vec<String> {
        let mut reasons = Vec::with_capacity(3);
        let use_anchor = anchor.unwrap_or(self.preferred_anchor);

        if self.is_insufficient() {
            reasons.push(format!(
                "学習中: 位置の癖を使うにはあと {} 本",
                MINIMUM_EXAMPLES - self.example_count
            ));
            return reasons;
        }

        let start_offsets = match use_anchor {
            PositionAnchor::FromEnd => &self.start_offset_from_end,
            PositionAnchor::FromStart => &self.start_offset_from_start,
        };
        let end_offsets = match use_anchor {
            PositionAnchor::FromEnd => &self.end_offset_from_end,
            PositionAnchor::FromStart => &self.end_offset_from_start,
        };
        if let (Some(start), Some(end)) = (typical_range(start_offsets), typical_range(end_offsets))
        {
            let where_ = match use_anchor {
                PositionAnchor::FromEnd => "終わりの",
                PositionAnchor::FromStart => "先頭の",
            };
            reasons.push(format!(
                "いつもの位置: {where_} {}〜{} 秒 から {}〜{} 秒 まで",
                format_seconds(start.0),
                format_seconds(start.1),
                format_seconds(end.0),
                format_seconds(end.1)
            ));
        }

        if !self.shape.is_empty() {
            let count = if self.shape.maximum_clip_count() > 0 {
                self.shape.maximum_clip_count().to_string()
            } else {
                "?".to_string()
            };
            reasons.push(format!(
                "習慣: 1 録画あたり最大 {count} 本 / クリップ長の中央値 {} 秒",
                format_seconds(self.shape.median_clip_length_seconds())
            ));
        }

        reasons
    }

    /// 先頭基準と末尾基準のどちらが良いか（検証の再現率で選ぶ）。
    pub fn better_anchor(from_end_recall: f64, from_start_recall: f64) -> PositionAnchor {
        if from_start_recall > from_end_recall {
            PositionAnchor::FromStart
        } else {
            PositionAnchor::FromEnd
        }
    }
}

fn band_count_of_duration(duration_seconds: f64) -> usize {
    ((duration_seconds / BAND_SECONDS).ceil() as i64 + 1).max(1) as usize
}

fn band_of(seconds: f64) -> usize {
    (seconds.max(0.0) / BAND_SECONDS).floor().max(0.0) as usize
}

fn ensure_size_f64(values: &mut Vec<f64>, size: usize) {
    values.resize(size.max(values.len()), 0.0);
}

/// 平滑化の中心にする全体平均（観測が無ければ 0.5）。
fn prior_mean(keep: &[f64], total: &[f64]) -> f64 {
    let keep_sum: f64 = keep.iter().sum();
    let total_sum: f64 = total.iter().sum();
    if total_sum > 0.0 {
        (keep_sum / total_sum).clamp(MINIMUM_PROBABILITY, 1.0 - MINIMUM_PROBABILITY)
    } else {
        0.5
    }
}

/// 2 秒刻みのヒストグラムで、最も多い帯を中心に広がりを持たせた範囲。
fn typical_range(offsets: &[f64]) -> Option<(f64, f64)> {
    if offsets.is_empty() {
        return None;
    }

    let max_offset = offsets.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut bins = vec![0i64; band_count_of_duration(max_offset).max(1)];
    for &offset in offsets {
        let band = band_of(offset).min(bins.len() - 1);
        bins[band] += 1;
    }

    let mut best = 0usize;
    for i in 1..bins.len() {
        if bins[i] > bins[best] {
            best = i;
        }
    }

    if bins[best] == 0 {
        return None;
    }

    // 最頻の帯の 30% 以上の帯を連続して含める（単峰でなくても説明できる幅にする）。
    let threshold = (bins[best] as f64 * 0.3).max(1.0);
    let mut from = best;
    let mut to = best;
    while from > 0 && bins[from - 1] as f64 >= threshold {
        from -= 1;
    }
    while to + 1 < bins.len() && bins[to + 1] as f64 >= threshold {
        to += 1;
    }

    Some((from as f64 * BAND_SECONDS, (to + 1) as f64 * BAND_SECONDS))
}

/// "0.#"（小数 1 桁、0 なら省略）。
fn format_seconds(seconds: f64) -> String {
    let rounded = (seconds * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{:.0}", rounded)
    } else {
        format!("{rounded:.1}")
    }
}
