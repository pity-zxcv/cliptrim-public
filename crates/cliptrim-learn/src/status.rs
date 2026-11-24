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
        .filter(|e| e.is_trainable())
        .flat_map(|e| {
            e.kept_ranges
                .iter()
                .map(|r| (r.end_pts - r.start_pts) as f64 / 15360.0)
        })
        .filter(|s| s.is_finite() && *s > 0.0)
        .collect();
    lengths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let (keep_length_histogram, typical_keep_seconds) = if lengths.is_empty() {
        (Vec::new(), None)
    } else {
        (histogram_of(&lengths), typical_band(&lengths))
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
