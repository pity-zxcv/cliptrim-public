//! 録画単位の交差検証と指標（docs/auto-cut-learning-plan.md §5.6）。
//!
//! **分割は必ず録画単位**（leave-one-recording-out。同一 SHA の重複は同じ側）。
//! セグメント単位で混ぜると、同じ録画の似た区間が学習側と評価側に分かれて
//! 成績が実力より高く出る。
//!
//! 比較対象として「層 A のみ」「前回と同じ末尾オフセットを複写」の 2 つの素朴な基準を
//! 必ず同時に計算する。層 B がこれを上回らない限り層 B を使わない（計画書 §5.6）。
//!
//! C# `ClipTrim.Core.Learning.Evaluation` / `EvaluationMetrics` / `EvaluationAccumulator`
//! / `RecordingComparison`。

use std::collections::HashMap;

use super::decoder::DecodedRange;
use super::examples::{LearningExample, LearningRange};
use super::grid::SegmentGrid;
use super::models::shape::quantile;
use super::{base_signals::BaseSignals, datetime::DateTimeOffset};
/// 学習に使う 1 録画分。除外済み・学習不能は落としてある（`prepare` が作る）。
#[derive(Debug, Clone)]
pub struct PreparedRecording {
    pub example: LearningExample,
    pub signals: BaseSignals,
    pub time: DateTimeOffset,
}

/// 対応付けのしきい値（計画書 §5.6）。
pub const MATCH_IOU: f64 = 0.5;

/// 評価の指標（docs/auto-cut-learning-plan.md §5.6）。すべて録画単位で計算する。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvaluationMetrics {
    /// クリップ再現率。正解クリップのうち IoU ≥ 0.5 の提案があった割合。**最重要**。
    pub clip_recall: f64,
    /// クリップ適合率。提案のうち IoU ≥ 0.5 の正解があった割合。
    pub clip_precision: f64,
    /// 秒の被覆率。正解の秒数のうち提案に含まれた割合。
    pub second_coverage: f64,
    /// 対応したクリップの開始・終了のずれ（セグメント数）の中央値（全録画で併合）。
    pub boundary_error_median_segments: f64,
    /// 無修正率。提案がそのまま最終結果になった録画の割合。
    pub unchanged_rate: f64,
    /// 評価に使った録画の数。
    pub recording_count: i32,
    /// IoU ≥ 0.5 で対応した正解クリップの数。
    pub true_positive: i32,
    /// 対応する提案が無かった正解クリップの数。
    pub false_negative: i32,
    /// 対応する正解が無かった提案の数。
    pub false_positive: i32,
    /// クリップ単位の F2（再現率重視。β=2）。
    pub f2: f64,
}

impl EvaluationMetrics {
    /// 提案も正解も無いときの値。
    pub fn empty() -> Self {
        Self {
            clip_recall: 0.0,
            clip_precision: 0.0,
            second_coverage: 0.0,
            boundary_error_median_segments: 0.0,
            unchanged_rate: 0.0,
            recording_count: 0,
            true_positive: 0,
            false_negative: 0,
            false_positive: 0,
            f2: 0.0,
        }
    }

    /// 正解クリップの数。
    pub fn actual_count(&self) -> i32 {
        self.true_positive + self.false_negative
    }

    /// 提案の数。
    pub fn predicted_count(&self) -> i32 {
        self.true_positive + self.false_positive
    }

    /// クリップ単位の F（β=2）。再現率を 4 倍重く見る。
    pub fn f2_score(precision: f64, recall: f64) -> f64 {
        if precision <= 0.0 || recall <= 0.0 {
            return 0.0;
        }
        const BETA_SQUARED: f64 = 4.0; // β = 2
        (1.0 + BETA_SQUARED) * precision * recall / (BETA_SQUARED * precision + recall)
    }

    /// 対応付けたときの境界のずれ（セグメント数）。
    /// 端点が安全境界の上に無ければ `i32::MAX`。
    pub fn boundary_error(
        grid: &SegmentGrid,
        actual: &LearningRange,
        predicted: &DecodedRange,
    ) -> i64 {
        let actual_start = grid.point_index(actual.start_pts);
        let actual_end = grid.point_index(actual.end_pts);
        let predicted_start = grid.point_index(predicted.start_pts);
        let predicted_end = grid.point_index(predicted.end_pts_exclusive);
        if actual_start < 0 || actual_end < 0 || predicted_start < 0 || predicted_end < 0 {
            return i64::from(i32::MAX);
        }

        (actual_start - predicted_start)
            .abs()
            .max((actual_end - predicted_end).abs())
    }
}

/// 1 録画の予測と正解の対応付け結果。
#[derive(Debug)]
pub struct RecordingComparison {
    /// 正解の範囲。
    pub actual: Vec<LearningRange>,
    /// 予測した範囲。
    pub predicted: Vec<DecodedRange>,
    /// IoU ≥ 0.5 で対応した組。
    pub matched: Vec<(LearningRange, DecodedRange)>,
    /// 対応する予測が無かった正解。
    pub missed: Vec<LearningRange>,
    /// 対応する正解が無かった予測。
    pub extra: Vec<DecodedRange>,
}

/// 複数録画の指標を正しく併合する集計器（docs/auto-cut-learning-plan.md §5.6）。
///
/// 中央値は足し算できないので、録画ごとの指標を平均せず**境界誤差を全部溜めてから
/// 中央値を出す**。秒の被覆率も録画ごとの割合の平均ではなく、秒数の合計どうしで割る。
/// これを間違えると、短い録画と長い録画が同じ重みになり、自動化レベルの判定がぶれる。
#[derive(Debug, Default)]
pub struct EvaluationAccumulator {
    boundary_errors: Vec<f64>,
    true_positive: i32,
    false_negative: i32,
    false_positive: i32,
    recordings: i32,
    unchanged_recordings: i32,
    actual_ticks: i64,
    covered_ticks: i64,
}

impl EvaluationAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 評価した録画の数。
    pub fn recording_count(&self) -> i32 {
        self.recordings
    }

    /// 1 録画分を足す。
    pub fn add(
        &mut self,
        grid: &SegmentGrid,
        actual: &[LearningRange],
        predicted: &[DecodedRange],
    ) {
        let comparison = compare(grid, actual, predicted);
        self.accumulate(grid, actual, predicted, &comparison);
    }

    /// 1 録画分を足し、対応付けの結果も返す。
    pub fn add_with_comparison(
        &mut self,
        grid: &SegmentGrid,
        actual: &[LearningRange],
        predicted: &[DecodedRange],
    ) -> RecordingComparison {
        let comparison = compare(grid, actual, predicted);
        self.accumulate(grid, actual, predicted, &comparison);
        comparison
    }

    fn accumulate(
        &mut self,
        grid: &SegmentGrid,
        actual: &[LearningRange],
        predicted: &[DecodedRange],
        comparison: &RecordingComparison,
    ) {
        self.true_positive += comparison.matched.len() as i32;
        self.false_negative += comparison.missed.len() as i32;
        self.false_positive += comparison.extra.len() as i32;
        self.recordings += 1;

        self.actual_ticks += union_ticks(
            &actual
                .iter()
                .map(|range| (range.start_pts, range.end_pts))
                .collect::<Vec<_>>(),
        );
        self.covered_ticks += covered_ticks(actual, predicted);

        for (actual_range, predicted_range) in &comparison.matched {
            let error = EvaluationMetrics::boundary_error(grid, actual_range, predicted_range);
            if error != i64::from(i32::MAX) {
                self.boundary_errors.push(error as f64);
            }
        }

        if unchanged_rate(actual, predicted) > 0.0 {
            self.unchanged_recordings += 1;
        }
    }

    /// 集計した指標を返す。
    pub fn to_metrics(&self) -> EvaluationMetrics {
        let clip_count = self.true_positive + self.false_negative;
        let proposal_count = self.true_positive + self.false_positive;
        let recall = if clip_count > 0 {
            self.true_positive as f64 / clip_count as f64
        } else {
            0.0
        };
        let precision = if proposal_count > 0 {
            self.true_positive as f64 / proposal_count as f64
        } else {
            0.0
        };
        let coverage = if self.actual_ticks > 0 {
            self.covered_ticks as f64 / self.actual_ticks as f64
        } else {
            0.0
        };

        let boundary_median = if self.boundary_errors.is_empty() {
            0.0
        } else {
            quantile(&self.boundary_errors, 0.5)
        };

        EvaluationMetrics {
            clip_recall: recall,
            clip_precision: precision,
            second_coverage: coverage,
            boundary_error_median_segments: boundary_median,
            unchanged_rate: if self.recordings > 0 {
                self.unchanged_recordings as f64 / self.recordings as f64
            } else {
                0.0
            },
            recording_count: self.recordings,
            true_positive: self.true_positive,
            false_negative: self.false_negative,
            false_positive: self.false_positive,
            f2: EvaluationMetrics::f2_score(precision, recall),
        }
    }
}

/// 予測と正解を IoU で対応付ける（1 対 1・IoU の大きい順に確定）。
pub fn compare(
    grid: &SegmentGrid,
    actual: &[LearningRange],
    predicted: &[DecodedRange],
) -> RecordingComparison {
    let _ = grid;

    let mut pairs: Vec<(usize, usize, f64)> = Vec::new();
    for (a, actual_range) in actual.iter().enumerate() {
        for (p, predicted_range) in predicted.iter().enumerate() {
            let iou = LearningRange::iou(
                actual_range,
                &LearningRange::new(predicted_range.start_pts, predicted_range.end_pts_exclusive),
            );
            if iou >= MATCH_IOU {
                pairs.push((a, p, iou));
            }
        }
    }

    // IoU の大きい順。同点は添字順（決定的）。
    pairs.sort_by(|left, right| {
        right
            .2
            .partial_cmp(&left.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(left.0.cmp(&right.0))
            .then(left.1.cmp(&right.1))
    });

    let mut used_actual = vec![false; actual.len()];
    let mut used_predicted = vec![false; predicted.len()];
    let mut matched = Vec::new();
    for (actual_index, predicted_index, _) in pairs {
        if used_actual[actual_index] || used_predicted[predicted_index] {
            continue;
        }
        used_actual[actual_index] = true;
        used_predicted[predicted_index] = true;
        matched.push((actual[actual_index], predicted[predicted_index]));
    }

    let mut missed = Vec::new();
    for (i, range) in actual.iter().enumerate() {
        if !used_actual[i] {
            missed.push(*range);
        }
    }

    let mut extra = Vec::new();
    for (i, range) in predicted.iter().enumerate() {
        if !used_predicted[i] {
            extra.push(*range);
        }
    }

    RecordingComparison {
        actual: actual.to_vec(),
        predicted: predicted.to_vec(),
        matched,
        missed,
        extra,
    }
}

/// 1 録画分の指標。
pub fn evaluate(
    grid: &SegmentGrid,
    actual: &[LearningRange],
    predicted: &[DecodedRange],
) -> EvaluationMetrics {
    let mut accumulator = EvaluationAccumulator::new();
    accumulator.add(grid, actual, predicted);
    accumulator.to_metrics()
}

/// 素朴な基準「前回と同じ末尾オフセットを複写」の範囲。
/// 直前の録画のクリップを、末尾からのオフセットと長さを保ったまま対象の録画へ写す。
pub fn copy_end_offsets(
    source: &PreparedRecording,
    target: &PreparedRecording,
) -> Vec<DecodedRange> {
    let mut result = Vec::new();
    let source_grid = &source.signals.grid;
    let target_grid = &target.signals.grid;
    if source_grid.count() == 0 || target_grid.count() == 0 {
        return result;
    }

    let source_seconds = source.signals.header.seconds_per_tick();
    let target_seconds = target.signals.header.seconds_per_tick();
    if !(source_seconds > 0.0) || !(target_seconds > 0.0) {
        return result;
    }

    let source_end = source_grid.end_pts_exclusive(source_grid.count() - 1);
    let target_end = target_grid.end_pts_exclusive(target_grid.count() - 1);

    for range in &source.example.kept_ranges {
        // 開始端は末尾から遠く（大きいオフセット）、終了端は末尾に近い（小さいオフセット）。
        let start_offset_from_end = ((source_end - range.start_pts) as f64) * source_seconds;
        let end_offset_from_end = ((source_end - range.end_pts) as f64) * source_seconds;

        let start_seconds = (target_end as f64 * target_seconds) - start_offset_from_end;
        let end_seconds = (target_end as f64 * target_seconds) - end_offset_from_end;

        let start_index = target_grid
            .index_containing((start_seconds / target_seconds) as i64)
            .clamp(0, target_grid.count() - 1);
        let start_pts = target_grid.start_pts(start_index);
        let end_segment = target_grid
            .index_containing((end_seconds / target_seconds) as i64)
            .clamp(0, target_grid.count() - 1);
        let end_pts = target_grid.end_pts_exclusive(end_segment);
        if end_pts <= start_pts {
            continue;
        }

        result.push(DecodedRange {
            start_pts,
            end_pts_exclusive: end_pts,
            confidence: 0.5,
        });
    }

    result
}

/// 「末尾 N 秒固定」プリセットが作る範囲。画面の開始端の吸着と同じく、
/// 希望開始位置以下の最も近い安全境界へ倒し、終端は録画末尾にする。
pub fn fixed_tail_ranges(target: &PreparedRecording, seconds: f64) -> Vec<DecodedRange> {
    let grid = &target.signals.grid;
    if grid.is_empty() || !(seconds.is_finite() && seconds > 0.0) {
        return Vec::new();
    }
    let tick_seconds = target.signals.header.seconds_per_tick();
    if !(tick_seconds.is_finite() && tick_seconds > 0.0) {
        return Vec::new();
    }
    let points = grid.points();
    let end_pts = points[points.len() - 1];
    let desired_start = end_pts - (seconds / tick_seconds) as i64;
    let start_pts = points
        .iter()
        .copied()
        .rfind(|point| *point <= desired_start)
        .unwrap_or(points[0]);
    if end_pts <= start_pts {
        return Vec::new();
    }
    vec![DecodedRange {
        start_pts,
        end_pts_exclusive: end_pts,
        confidence: 0.5,
    }]
}

/// 同じ評価入力の各録画へ「末尾 N 秒固定」を当てたときの指標。
/// 固定規則は学習しないため折ごとの学習は要らないが、対象録画と正解・集計は
/// モデルの録画単位交差検証と同じものを使う。
pub fn evaluate_fixed_tail(prepared: &[PreparedRecording], seconds: f64) -> EvaluationMetrics {
    let mut total = EvaluationAccumulator::new();
    for recording in prepared {
        let predicted = fixed_tail_ranges(recording, seconds);
        total.add(
            &recording.signals.grid,
            &recording.example.kept_ranges,
            &predicted,
        );
    }
    total.to_metrics()
}

/// 区間の和集合の長さ（tick）。
pub fn union_ticks(ranges: &[(i64, i64)]) -> i64 {
    let mut sorted: Vec<(i64, i64)> = ranges
        .iter()
        .copied()
        .filter(|range| range.1 > range.0)
        .collect();
    sorted.sort_by_key(|range| range.0);

    let mut total = 0i64;
    let mut index = 0usize;
    while index < sorted.len() {
        let start = sorted[index].0;
        let mut end = sorted[index].1;
        index += 1;
        while index < sorted.len() && sorted[index].0 <= end {
            end = end.max(sorted[index].1);
            index += 1;
        }

        total += end - start;
    }

    total
}

/// 正解の秒数のうち予測に含まれた長さ（tick）。
pub fn covered_ticks(actual: &[LearningRange], predicted: &[DecodedRange]) -> i64 {
    let actual_union = union_ranges(
        &actual
            .iter()
            .map(|range| (range.start_pts, range.end_pts))
            .collect::<Vec<_>>(),
    );
    let union: Vec<(i64, i64)> = predicted
        .iter()
        .map(|range| (range.start_pts, range.end_pts_exclusive))
        .collect();
    let merged = union_ranges(&union);

    let mut covered = 0i64;
    for &(from, to) in &actual_union {
        for &(start, end) in &merged {
            if end <= from {
                continue;
            }
            if start >= to {
                break;
            }
            covered += to.min(end) - from.max(start);
        }
    }

    covered
}

/// 無修正率: 提案がそのまま正解と一致した録画か（1 か 0）。
pub fn unchanged_rate(actual: &[LearningRange], predicted: &[DecodedRange]) -> f64 {
    if actual.len() != predicted.len() {
        return 0.0;
    }
    let mut actual_sorted: Vec<LearningRange> = actual.to_vec();
    actual_sorted.sort_by_key(|r| (r.start_pts, r.end_pts));
    let mut predicted_sorted: Vec<DecodedRange> = predicted.to_vec();
    predicted_sorted.sort_by_key(|r| (r.start_pts, r.end_pts_exclusive));

    for i in 0..actual_sorted.len() {
        let iou = LearningRange::iou(
            &actual_sorted[i],
            &LearningRange::new(
                predicted_sorted[i].start_pts,
                predicted_sorted[i].end_pts_exclusive,
            ),
        );
        if iou < 0.98 {
            return 0.0;
        }
    }

    if !actual_sorted.is_empty() { 1.0 } else { 0.0 }
}

/// 録画単位の fold を作る。同一 SHA-256 の重複は必ず同じ fold に入れる。
pub fn leave_one_recording_out(examples: &[LearningExample]) -> Vec<Vec<usize>> {
    // 同じ録画（同一 SHA）は同じ側に置く。重複した録画が学習側と評価側に分かれると漏洩になる。
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    let mut order: Vec<String> = Vec::with_capacity(examples.len());
    for (i, example) in examples.iter().enumerate() {
        let key = example.source_sha256.clone();
        let indices = groups.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            Vec::new()
        });
        indices.push(i);
    }

    order
        .into_iter()
        .map(|key| groups.remove(&key).unwrap_or_default())
        .collect()
}

fn union_ranges(ranges: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut sorted: Vec<(i64, i64)> = ranges
        .iter()
        .copied()
        .filter(|range| range.1 > range.0)
        .collect();
    sorted.sort_by_key(|range| range.0);

    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(sorted.len());
    for range in sorted {
        if let Some(last) = merged.last_mut()
            && range.0 <= last.1
        {
            last.1 = last.1.max(range.1);
            continue;
        }

        merged.push(range);
    }

    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learning::base_signals::{BaseSignalHeader, BaseSignalVideo, BaseSignals};
    use crate::learning::datetime::DateTimeOffset;
    use crate::learning::examples::LearningExample;
    use crate::learning::grid::SegmentGrid;

    fn recording(denominator: i32) -> PreparedRecording {
        let grid = SegmentGrid::new(&[20_000, 40_000, 60_000, 80_000], 0, 100_000);
        let signals = BaseSignals {
            grid,
            header: BaseSignalHeader {
                video_time_base_numerator: 1,
                video_time_base_denominator: denominator,
                video_end_pts: 100_000,
                file_name: "a.mp4".into(),
                directory: "d".into(),
                width: 0,
                height: 0,
                frame_rate_numerator: 0,
                frame_rate_denominator: 0,
                captured_at: DateTimeOffset::MIN,
            },
            video: BaseSignalVideo {
                segment_count: 5,
                total_bytes: vec![0; 5],
                key_frame_bytes: vec![0; 5],
                max_frame_bytes: vec![0; 5],
                frame_count: vec![0; 5],
            },
            audio: Vec::new(),
        };
        PreparedRecording {
            example: LearningExample {
                source_sha256: "a".repeat(64),
                file_name: "a.mp4".into(),
                directory: "d".into(),
                profile_key: "d|a.mp4".into(),
                feature_schema_version: 1,
                kept_ranges: vec![LearningRange::new(40_000, 100_000)],
                commits: Vec::new(),
                excluded_from_training: false,
                first_recorded_at: DateTimeOffset::MIN,
                updated_at: DateTimeOffset::MIN,
            },
            signals,
            time: DateTimeOffset::MIN,
        }
    }

    #[test]
    fn fixed_tail_snaps_start_to_previous_boundary() {
        // 1/15360 のとき 30 秒は 460,800 tick なので、100,000 tick の録画では先頭全体になる。
        let recording = recording(15_360);
        let predicted = fixed_tail_ranges(&recording, 30.0);
        assert_eq!(predicted.len(), 1);
        assert_eq!(predicted[0].start_pts, 0);
        assert_eq!(predicted[0].end_pts_exclusive, 100_000);
    }

    #[test]
    fn fixed_tail_uses_recording_time_base() {
        // 1/1000 なら 30 秒は 30,000 tick。希望 70,000 以下の境界 60,000 に倒れる。
        let recording = recording(1_000);
        let predicted = fixed_tail_ranges(&recording, 30.0);
        assert_eq!(predicted.len(), 1);
        assert_eq!(predicted[0].start_pts, 60_000);
        assert_eq!(predicted[0].end_pts_exclusive, 100_000);
    }
}
