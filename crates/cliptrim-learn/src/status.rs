//! UI のピル・ポップオーバーが読む学習の状態一式（task 要件 3）。
//!
//! `cliptrim-app` の `Backend::learning` が返す `LearningInfo` と同じ形。
//! 「残す長さの分布」と「たいてい X〜Y 秒」の帯は学習例の kept_ranges から集計する。

use cliptrim_core::learning::{self, LearningStatus, models::shape::quantile};
use cliptrim_storage::learning_domain::LearningExample;

use crate::convert;
use crate::suggestion::LearningSuggestionService;

/// 残す長さの棒グラフの本数（mock v3 の 12 本に合わせる）。
pub const HISTOGRAM_BINS: usize = 12;

/// 学習の状態一式（`cliptrim_app::backend::LearningInfo` と同じフィールド構成）。
#[derive(Debug, Clone)]
pub struct LearningSummary {
    /// レベル・本数・見出し（`LearningSuggestionService::current`）。
    pub status: LearningStatus,
    /// 残す長さの分布（`HISTOGRAM_BINS` 本の棒。データ無しなら空）。
    pub keep_length_histogram: Vec<u32>,
    /// 提案をそのまま保存した割合（0.0〜1.0）。実績が無ければ None。
    pub accepted_ratio: Option<f64>,
    /// 残す長さの「たいてい」帯（秒の (下限, 上限)）。データ無しなら None。
    pub typical_keep_seconds: Option<(u32, u32)>,
    /// 分布の横軸の両端（秒の (最短, 最長)。棒は この間を `HISTOGRAM_BINS` 等分した区間）。
    /// 画面の軸の文字（「10 秒」「2 分」）と「たいてい」の帯に入る棒の判定に使う。データ無しなら None。
    pub histogram_bounds_seconds: Option<(f64, f64)>,
}

/// 提案サービス＋学習例から UI 用の状態一式を作る。
pub fn learning_summary(
    service: &LearningSuggestionService,
    examples: &[LearningExample],
) -> LearningSummary {
    let status = service.current();
    learning_summary_of(&status, examples)
}

/// 状態（status）は呼び出し側で既に持っているときの集計だけの版。
pub fn learning_summary_of(
    status: &LearningStatus,
    examples: &[LearningExample],
) -> LearningSummary {
    // 残す長さ（秒）を範囲ごとに集める（学習に使う例だけ。除外した録画の癖は出さない）。
    let mut lengths: Vec<f64> = examples
        .iter()
        .filter(|e| e.is_training_input())
        .map(LearningExample::kept_seconds)
        .filter(|s| s.is_finite() && *s > 0.0)
        .collect();
    lengths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let (keep_length_histogram, typical_keep_seconds, histogram_bounds_seconds) =
        if lengths.is_empty() {
            (Vec::new(), None, None)
        } else {
            (
                histogram_of(&lengths),
                typical_band(&lengths),
                Some((lengths[0], lengths[lengths.len() - 1])),
            )
        };

    // 「提案をそのまま保存した割合」= 全履歴での無修正率（直近 10 本ではなく全体）。
    let core_examples: Vec<learning::LearningExample> =
        examples.iter().map(convert::to_core_example).collect();
    let recent = learning::summarize_recent_outcomes(&core_examples, usize::MAX);
    let accepted_ratio = (recent.recording_count > 0).then_some(recent.unchanged_rate);

    LearningSummary {
        status: status.clone(),
        keep_length_histogram,
        accepted_ratio,
        typical_keep_seconds,
        histogram_bounds_seconds,
    }
}

/// 最小〜最大を `HISTOGRAM_BINS` 等分に割って数える。
fn histogram_of(lengths: &[f64]) -> Vec<u32> {
    let min = lengths[0];
    let max = lengths[lengths.len() - 1];
    let mut bins = vec![0u32; HISTOGRAM_BINS];
    if max <= min {
        // 全部同じ長さ → 真ん中の棒に乗せる。
        bins[HISTOGRAM_BINS / 2] = lengths.len() as u32;
        return bins;
    }
    let width = (max - min) / HISTOGRAM_BINS as f64;
    for length in lengths {
        let index = ((*length - min) / width).floor() as usize;
        bins[index.min(HISTOGRAM_BINS - 1)] += 1;
    }
    bins
}

/// 「たいてい X〜Y 秒」の帯 = 中央 50%（25 分位〜75 分位）を秒に丸めたもの。
/// 2 本以下なら最小〜最大そのまま。
fn typical_band(lengths: &[f64]) -> Option<(u32, u32)> {
    let (lo, hi) = if lengths.len() >= 3 {
        (quantile(lengths, 0.25), quantile(lengths, 0.75))
    } else {
        (lengths[0], lengths[lengths.len() - 1])
    };
    let lo = lo.round().max(0.0) as u32;
    let hi = hi.round().max(0.0) as u32;
    Some((lo.min(hi), lo.max(hi)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cliptrim_core::learning::AutomationLevel;
    use cliptrim_storage::dotnet_time::DateTimeOffset;
    use cliptrim_storage::learning_domain::LearningRange;

    fn example(seconds: f64, excluded: bool) -> LearningExample {
        LearningExample {
            source_sha256: format!("{seconds}"),
            file_name: "a.mp4".into(),
            directory: String::new(),
            profile_key: String::new(),
            feature_schema_version: 2,
            seconds_per_tick: None,
            kept_ranges: vec![LearningRange::new(0, (seconds * 15360.0) as i64)],
            commits: Vec::new(),
            excluded_from_training: excluded,
            first_recorded_at: DateTimeOffset::MIN,
            updated_at: DateTimeOffset::MIN,
        }
    }

    fn status() -> LearningStatus {
        LearningStatus {
            level: AutomationLevel::Suggest,
            example_count: 4,
            required_example_count: 0,
            model_id: None,
            last_evaluated_at_utc_ticks: None,
            summary: String::new(),
        }
    }

    #[test]
    fn histogram_bounds_follow_trainable_lengths() {
        let examples = vec![
            example(10.0, false),
            example(40.0, false),
            example(55.0, false),
            example(120.0, false),
            example(600.0, true),
        ];
        let s = learning_summary_of(&status(), &examples);
        assert_eq!(s.keep_length_histogram.len(), HISTOGRAM_BINS);
        let (lo, hi) = s.histogram_bounds_seconds.unwrap();
        assert!(
            (lo - 10.0).abs() < 1e-6 && (hi - 120.0).abs() < 1e-6,
            "除外は数えない"
        );
        assert!(s.typical_keep_seconds.is_some());
    }

    #[test]
    fn histogram_uses_the_video_time_base_for_each_recording() {
        let recordings = [1000_i64, 15360, 90000].map(|rate| {
            let mut item = example(2.0, false);
            item.seconds_per_tick = Some(1.0 / rate as f64);
            item.kept_ranges = vec![LearningRange::new(rate, rate * 3)];
            assert!((item.kept_seconds() - 2.0).abs() < 1e-9);
            item
        });
        let summary = learning_summary_of(&status(), &recordings);
        let (lo, hi) = summary.histogram_bounds_seconds.unwrap();
        assert!((lo - 2.0).abs() < 1e-9 && (hi - 2.0).abs() < 1e-9);
    }

    #[test]
    fn no_examples_means_no_bounds() {
        let s = learning_summary_of(&status(), &[]);
        assert!(s.histogram_bounds_seconds.is_none());
        assert!(s.keep_length_histogram.is_empty());
    }
}
