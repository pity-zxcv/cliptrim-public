//! 学習の効果（提案がどれだけ当たったか）の集計と、既存学習例からの復元。
//!
//! 集計は表示用に小さく保つ。外部送信はしない。過去分は、保存時の範囲を
//! 一意に確定できる学習例だけから復元する。同じ録画へ別範囲を複数回保存した例は、
//! 保存時の計画ファイルが残っているものだけを復元し、和集合からは推測で埋めない。

use cliptrim_core::learning::MATCH_IOU;
use std::path::Path;

use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::learning_domain::{LearningExample, LearningRange};
use cliptrim_storage::learning_metrics_store::{
    EndpointCorrection, LearningMetricEligibility, LearningMetricEntry, LearningMetricsRecord,
    LearningMetricsStore, pts_delta_seconds_with_tick,
};

/// ポップオーバーに出す直近の本数。
pub const EFFECTIVENESS_WINDOW: usize = 10;

/// 末尾プリセットとみなす長さ（秒）。ui-spec v4 のプリセットは 30 秒と 60 秒。
pub const PRESET_LENGTH_SECONDS: [f64; 2] = [30.0, 60.0];

/// キーフレームへ吸着した範囲をプリセットとして扱う許容誤差（秒）。
/// UI の押下状態と同じ 1.5 秒。
pub const PRESET_LENGTH_TOLERANCE_SECONDS: f64 = 1.5;

/// 時系列の小さな棒 1 本分。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LearningMetricPoint {
    /// その保存の端点ずれ（秒）。提案なし・対応付け不能では None。
    pub correction_seconds: Option<f64>,
    /// 提案どおり保存したか。
    pub accepted: bool,
    /// 学習対象外（複数範囲・手動除外）か。
    pub excluded: bool,
    /// 提案が出ていたか。
    pub has_suggestion: bool,
    /// 既存学習例からの復元か。
    pub restored: bool,
}

/// 「あなたの切り方」へ出す直近 N 本の集計。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningEffectivenessSummary {
    /// 集計に使う最大本数。
    pub window: usize,
    /// 直近 window 本のうち実際にあった本数（対象外も含む）。
    pub sample_count: usize,
    /// 直近 window 本のうち、提案が出ていた本数（採用率の分母）。
    /// 学習対象外の保存も、提案に対する結果としてはここに数える。
    pub proposal_count: usize,
    /// 直近 window 本の提案採用率（0..1）。分母が 0 なら None。
    pub adoption_rate: Option<f64>,
    /// 直近 window 本の端点修正量の中央値（秒）。対応付けた記録が無ければ None。
    pub correction_median_seconds: Option<f64>,
    /// 古い → 新しい順の棒。
    pub series: Vec<LearningMetricPoint>,
}

impl LearningEffectivenessSummary {
    pub fn empty() -> Self {
        Self {
            window: EFFECTIVENESS_WINDOW,
            sample_count: 0,
            proposal_count: 0,
            adoption_rate: None,
            correction_median_seconds: None,
            series: Vec::new(),
        }
    }
}

/// 直近 N 本へ絞って採用率・中央値・時系列を作る。
pub fn effectiveness_summary(
    records: &[LearningMetricsRecord],
    window: usize,
) -> LearningEffectivenessSummary {
    let mut entries = records
        .iter()
        .flat_map(|record| record.entries.iter())
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| {
        b.recorded_at
            .utc_ticks()
            .cmp(&a.recorded_at.utc_ticks())
            .then_with(|| a.plan_id.cmp(&b.plan_id))
    });
    entries.truncate(window.max(1));
    entries.reverse();

    let proposed = entries
        .iter()
        .filter(|entry| entry.has_suggestion())
        .copied()
        .collect::<Vec<_>>();
    let adoption_rate = (!proposed.is_empty()).then(|| {
        proposed
            .iter()
            .filter(|entry| entry.accepted_as_suggested)
            .count() as f64
            / proposed.len() as f64
    });
    let mut corrections = proposed
        .iter()
        .filter_map(|entry| entry.correction_seconds())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .collect::<Vec<_>>();
    corrections.sort_by(f64::total_cmp);
    let correction_median_seconds = median(&corrections);

    LearningEffectivenessSummary {
        window,
        sample_count: entries.len(),
        proposal_count: proposed.len(),
        adoption_rate,
        correction_median_seconds,
        series: entries
            .iter()
            .map(|entry| LearningMetricPoint {
                correction_seconds: entry.correction_seconds(),
                accepted: entry.accepted_as_suggested,
                excluded: !entry.eligibility.is_included(),
                has_suggestion: entry.has_suggestion(),
                restored: entry.restored,
            })
            .collect(),
    }
}

fn median(sorted: &[f64]) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[middle])
    } else {
        Some((sorted[middle - 1] + sorted[middle]) / 2.0)
    }
}

/// 保存計画に操作由来が残らないため、末尾プリセットらしさを範囲から推定する。
/// `video_end_pts` が分からない過去分では None を返す。
pub fn infer_preset_used(
    final_ranges: &[LearningRange],
    suggestion_ranges: &[LearningRange],
    accepted_as_suggested: bool,
    video_end_pts: Option<i64>,
    seconds_per_tick: Option<f64>,
) -> Option<bool> {
    if final_ranges.len() != 1 {
        return Some(false);
    }
    if accepted_as_suggested || final_ranges == suggestion_ranges {
        // 提案の採用は末尾プリセットとは別の操作として数える。
        return Some(false);
    }
    let video_end_pts = video_end_pts?;
    let range = final_ranges[0];
    if range.end_pts != video_end_pts {
        return Some(false);
    }
    let length_seconds = pts_delta_seconds_with_tick(
        range.end_pts.saturating_sub(range.start_pts),
        seconds_per_tick,
    );
    Some(
        PRESET_LENGTH_SECONDS
            .iter()
            .any(|preset| (length_seconds - preset).abs() <= PRESET_LENGTH_TOLERANCE_SECONDS),
    )
}

/// 提案範囲と最終範囲を IoU で対応付け、端ごとのずれ（秒）を作る。
/// 対応付けは学習例の outcome と同じ `MATCH_IOU`。却下された提案にはずれを付けない。
pub fn endpoint_corrections(
    suggestion_ranges: &[LearningRange],
    final_ranges: &[LearningRange],
    seconds_per_tick: Option<f64>,
) -> Vec<EndpointCorrection> {
    // 基本形（提案 1 つ・保存 1 つ）では、IoU が低くても端点の差を記録する。
    // 提案を外して別の場所を残した保存も「その提案をどれだけ直したか」として意味があるため。
    if let (Some(suggestion), Some(final_range)) = (suggestion_ranges.first(), final_ranges.first())
        && suggestion_ranges.len() == 1
        && final_ranges.len() == 1
    {
        return vec![EndpointCorrection {
            start_seconds: pts_delta_seconds_with_tick(
                final_range.start_pts.saturating_sub(suggestion.start_pts),
                seconds_per_tick,
            ),
            end_seconds: pts_delta_seconds_with_tick(
                final_range.end_pts.saturating_sub(suggestion.end_pts),
                seconds_per_tick,
            ),
        }];
    }

    let mut matched = vec![false; final_ranges.len()];
    let mut corrections = Vec::new();
    for suggestion in suggestion_ranges {
        let mut best_index = None;
        let mut best_iou = 0.0;
        for (index, final_range) in final_ranges.iter().enumerate() {
            if matched[index] {
                continue;
            }
            let iou = LearningRange::iou(suggestion, final_range);
            if iou > best_iou {
                best_iou = iou;
                best_index = Some(index);
            }
        }
        let Some(index) = best_index else {
            continue;
        };
        if best_iou < MATCH_IOU {
            continue;
        }
        matched[index] = true;
        let final_range = final_ranges[index];
        corrections.push(EndpointCorrection {
            start_seconds: pts_delta_seconds_with_tick(
                final_range.start_pts.saturating_sub(suggestion.start_pts),
                seconds_per_tick,
            ),
            end_seconds: pts_delta_seconds_with_tick(
                final_range.end_pts.saturating_sub(suggestion.end_pts),
                seconds_per_tick,
            ),
        });
    }
    corrections
}

/// 指標を作るときに使う映像終端と time_base。どちらも分からなければ None。
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricVideoTiming {
    pub video_end_pts: Option<i64>,
    pub seconds_per_tick: Option<f64>,
}

/// 1 コミット分の指標を作る。映像終端はプリセット推定だけに使う。
pub fn metric_entry_of(
    plan_id: &str,
    recorded_at: DateTimeOffset,
    suggestion_ranges: Vec<LearningRange>,
    final_ranges: Vec<LearningRange>,
    eligibility: LearningMetricEligibility,
    model_generation: Option<String>,
    video_timing: MetricVideoTiming,
) -> LearningMetricEntry {
    let corrections = endpoint_corrections(
        &suggestion_ranges,
        &final_ranges,
        video_timing.seconds_per_tick,
    );
    let accepted_as_suggested = !suggestion_ranges.is_empty()
        && suggestion_ranges.len() == final_ranges.len()
        && suggestion_ranges
            .iter()
            .all(|suggestion| final_ranges.contains(suggestion));
    let preset_used = infer_preset_used(
        &final_ranges,
        &suggestion_ranges,
        accepted_as_suggested,
        video_timing.video_end_pts,
        video_timing.seconds_per_tick,
    );
    LearningMetricEntry {
        plan_id: plan_id.to_string(),
        recorded_at,
        suggestion_ranges,
        range_count: final_ranges.len(),
        final_ranges,
        corrections,
        accepted_as_suggested,
        preset_used,
        eligibility,
        model_generation: model_generation.filter(|id| !id.trim().is_empty()),
        restored: false,
    }
}

/// 画面が保存時に残した計画ファイル（`app/plans/<plan>.json`）から最終範囲を読む。
/// 形式は cliptrim-pipeline の PlanFile。ここでは範囲だけを読み、壊れた計画は None にする。
pub fn plan_ranges_in(plans_directory: &Path, plan_id: &str) -> Option<Vec<LearningRange>> {
    if plan_id.trim().is_empty() || plan_id.chars().any(|c| c == '\\' || c == '/') {
        return None;
    }
    let path = plans_directory.join(format!("{plan_id}.json"));
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let clips = value.get("Clips")?.as_array()?;
    let read_pts = |clip: &serde_json::Value, name: &str| -> Option<i64> {
        let value = clip.get(name)?;
        value
            .as_str()
            .and_then(|text| text.parse::<i64>().ok())
            .or_else(|| value.as_i64())
    };
    let mut ranges = Vec::new();
    for clip in clips {
        let start = read_pts(clip, "VideoInPts")?;
        let end = read_pts(clip, "VideoOutPtsExclusive")?;
        if end > start {
            ranges.push(LearningRange::new(start, end));
        }
    }
    (!ranges.is_empty()).then_some(ranges)
}

/// 既存の学習例から、一意に分かる過去分を `learning/metrics/` へ復元する。
/// 戻り値は新たに復元した件数。既に記録がある計画 ID は触らない。
///
/// 同じ録画へ複数の別計画を保存した例は、学習例には和集合しか残らない。
/// その場合は `app/plans/` に残った保存計画から各保存時の範囲を復元し、
/// 計画も残っていないものは推測で水増ししない。receipts には範囲の PTS が残らないため、
/// receipt だけではこの曖昧さを解けない。
pub fn restore_missing_metrics(
    metrics: &LearningMetricsStore,
    examples: &[LearningExample],
    mut video_timing_of: impl FnMut(&str) -> Option<(i64, f64)>,
    mut plan_ranges_of: impl FnMut(&str) -> Option<Vec<LearningRange>>,
) -> usize {
    let mut restored_count = 0;
    for example in examples {
        let existing = metrics
            .try_load(&example.source_sha256)
            .map(|record| {
                record
                    .entries
                    .iter()
                    .map(|entry| entry.plan_id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // 同じ計画の再実行は 1 件にまとめる。計画ファイルが残っていれば、
        // 複数回保存した録画でも各保存時の範囲を復元できる。
        let mut unique_plan_ids = example
            .commits
            .iter()
            .map(|commit| commit.plan_id.as_str())
            .collect::<Vec<_>>();
        unique_plan_ids.sort_unstable();
        unique_plan_ids.dedup();
        let unique_plan_count = unique_plan_ids.len();
        for plan_id in unique_plan_ids {
            if existing.iter().any(|existing| existing == plan_id) {
                continue;
            }
            let Some(commit) = example
                .commits
                .iter()
                .find(|commit| commit.plan_id == plan_id)
            else {
                continue;
            };
            let exact_ranges = plan_ranges_of(plan_id);
            let final_ranges = match (exact_ranges, unique_plan_count) {
                (Some(ranges), _) => Some(ranges),
                // 1 計画だけの例では kept_ranges はその保存時の範囲そのもの。
                (None, 1) => Some(example.kept_ranges.clone()),
                // 複数計画の和集合から各保存時の範囲は推測しない。
                (None, _) => None,
            };
            let Some(final_ranges) = final_ranges else {
                continue;
            };

            let suggestion_ranges = commit
                .suggestion
                .as_ref()
                .map(|suggestion| suggestion.ranges.clone())
                .unwrap_or_default();
            let eligibility = if final_ranges.len() >= 2 {
                LearningMetricEligibility::MultipleRanges
            } else {
                // 学習例が残っている時点で、その保存は記録対象だったと分かる。
                // 後から手動除外されても、保存当時の採用率を変えない。
                LearningMetricEligibility::Included
            };
            let timing = video_timing_of(&example.source_sha256);
            let mut entry = metric_entry_of(
                &commit.plan_id,
                commit.committed_at,
                suggestion_ranges,
                final_ranges,
                eligibility,
                commit
                    .suggestion
                    .as_ref()
                    .map(|suggestion| suggestion.model_id.clone()),
                timing
                    .map(|(end, tick)| MetricVideoTiming {
                        video_end_pts: Some(end),
                        seconds_per_tick: Some(tick),
                    })
                    .unwrap_or_default(),
            );
            entry.restored = true;
            if metrics
                .record("", &example.source_sha256, &example.file_name, entry)
                .is_ok()
            {
                restored_count += 1;
            }
        }
    }
    restored_count
}

#[cfg(test)]
mod tests {
    use super::*;
    use cliptrim_storage::dotnet_time::DateTimeOffset;

    fn range(start: i64, end: i64) -> LearningRange {
        LearningRange::new(start, end)
    }

    fn entry(
        plan: &str,
        ticks: i64,
        correction: Option<f64>,
        accepted: bool,
        eligibility: LearningMetricEligibility,
        has_suggestion: bool,
    ) -> LearningMetricEntry {
        LearningMetricEntry {
            plan_id: plan.to_string(),
            recorded_at: DateTimeOffset::new(ticks, 0),
            suggestion_ranges: if has_suggestion {
                vec![range(0, 15360)]
            } else {
                Vec::new()
            },
            final_ranges: vec![range(0, 15360)],
            corrections: correction
                .map(|seconds| EndpointCorrection {
                    start_seconds: seconds,
                    end_seconds: 0.0,
                })
                .into_iter()
                .collect(),
            accepted_as_suggested: accepted,
            preset_used: None,
            range_count: 1,
            eligibility,
            model_generation: None,
            restored: false,
        }
    }

    fn record(entries: Vec<LearningMetricEntry>) -> LearningMetricsRecord {
        let first = entries.first().cloned().unwrap();
        LearningMetricsRecord {
            source_key: String::new(),
            source_sha256: "a".repeat(64),
            file_name: "a.mp4".to_string(),
            first_recorded_at: first.recorded_at,
            updated_at: first.recorded_at,
            entries,
        }
    }

    #[test]
    fn summary_counts_recent_window_and_median() {
        let entries = vec![
            entry(
                "old",
                10,
                Some(9.0),
                false,
                LearningMetricEligibility::Included,
                true,
            ),
            entry(
                "a",
                20,
                Some(0.0),
                true,
                LearningMetricEligibility::Included,
                true,
            ),
            entry(
                "b",
                30,
                Some(2.0),
                false,
                LearningMetricEligibility::Included,
                true,
            ),
            entry(
                "c",
                40,
                Some(4.0),
                false,
                LearningMetricEligibility::Included,
                true,
            ),
            entry(
                "out",
                50,
                Some(20.0),
                false,
                LearningMetricEligibility::MultipleRanges,
                true,
            ),
        ];
        let summary = effectiveness_summary(&[record(entries)], 4);
        assert_eq!(4, summary.sample_count);
        assert_eq!(4, summary.proposal_count);
        assert_eq!(Some(1.0 / 4.0), summary.adoption_rate);
        assert_eq!(Some(3.0), summary.correction_median_seconds);
        assert_eq!(4, summary.series.len());
        assert!(summary.series[3].excluded);
    }

    #[test]
    fn summary_uses_latest_window_in_time_order() {
        let entries = (1..=12)
            .map(|i| {
                entry(
                    &format!("plan-{i}"),
                    i * 10,
                    Some(i as f64),
                    false,
                    LearningMetricEligibility::Included,
                    true,
                )
            })
            .collect();
        let summary = effectiveness_summary(&[record(entries)], 10);
        assert_eq!(10, summary.sample_count);
        let corrections = summary
            .series
            .iter()
            .map(|point| point.correction_seconds.unwrap())
            .collect::<Vec<_>>();
        assert_eq!((3..=12).map(|i| i as f64).collect::<Vec<_>>(), corrections);
    }

    #[test]
    fn proposalless_saves_are_not_in_adoption_denominator() {
        let entries = vec![
            entry(
                "accepted",
                10,
                Some(0.0),
                true,
                LearningMetricEligibility::Included,
                true,
            ),
            entry(
                "no-proposal",
                20,
                None,
                false,
                LearningMetricEligibility::Included,
                false,
            ),
        ];
        let summary = effectiveness_summary(&[record(entries)], 10);
        assert_eq!(2, summary.sample_count);
        assert_eq!(1, summary.proposal_count);
        assert_eq!(Some(1.0), summary.adoption_rate);
    }

    #[test]
    fn single_range_correction_is_recorded_even_when_suggestion_is_elsewhere() {
        let corrections = endpoint_corrections(
            &[range(0, 15_360)],
            &[range(30_720, 46_080)],
            Some(1.0 / 15_360.0),
        );
        assert_eq!(corrections.len(), 1);
        assert_eq!(corrections[0].start_seconds, 2.0);
        assert_eq!(corrections[0].end_seconds, 2.0);
    }

    #[test]
    fn time_base_conversion_uses_actual_tick_seconds() {
        // 1/1000 の録画では 2,000 tick が 2 秒。15360 固定なら 0.1302 秒になる。
        let corrections = endpoint_corrections(
            &[range(0, 1_000)],
            &[range(2_000, 3_000)],
            Some(1.0 / 1_000.0),
        );
        assert!((corrections[0].start_seconds - 2.0).abs() < 1e-9);

        // time_base が不明な古い経路だけ 1/15360 の後方互換換算に残る。
        let legacy = endpoint_corrections(&[range(0, 1_000)], &[range(15_360, 16_360)], None);
        assert!((legacy[0].start_seconds - 1.0).abs() < 1e-9);
    }

    #[test]
    fn preset_inference_requires_tail_and_preset_length() {
        let tail = vec![range(460_800, 921_600)];
        assert_eq!(
            infer_preset_used(&tail, &[], false, Some(921_600), Some(1.0 / 15_360.0)),
            Some(true)
        );
        assert_eq!(
            infer_preset_used(
                &[range(0, 460_800)],
                &[],
                false,
                Some(921_600),
                Some(1.0 / 15_360.0)
            ),
            Some(false)
        );
        assert_eq!(
            infer_preset_used(&tail, &[], false, None, Some(1.0 / 15_360.0)),
            None
        );
        assert_eq!(
            infer_preset_used(&tail, &tail, true, Some(921_600), Some(1.0 / 15_360.0)),
            Some(false)
        );
    }
}
