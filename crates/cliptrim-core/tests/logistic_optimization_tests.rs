//! 層 B-1（ロジスティック回帰）の最適化が「学習できる」ことを固定する
//! （docs/auto-cut-learning-plan.md §5.3・§8）。C# `LogisticOptimizationTests` の移植。
//!
//! 以前は素の IRLS で、特徴量が強く分離していると 1 ステップで発散し、係数が ±上限へ飛んで
//! 「すべて捨てる」に落ちていた。ここでは「特定の再現率」ではなく
//! 最適化が分離を捉えているかだけを見る。

mod common;

use cliptrim_core::learning::features::{self, RecordingFeatures};
use cliptrim_core::learning::models::logistic::{self, LogisticModel};
use cliptrim_core::learning::models::{
    PositionAnchor, PositionPrior, SegmentMatrix, SegmentScorer,
};

use common::synthetic;

/// 学習して「残す／捨てる」の平均確率を返す（C# の試験本体と同じ手順）。
/// `balanced` は行重みの付け方（クラス均衡 or 一様）。
fn separation(samples: &[synthetic::Sample], balanced: bool) -> (f64, f64) {
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let features: Vec<RecordingFeatures> = signals.iter().map(features::build).collect();

    let prior = PositionPrior::train(&examples, &signals);
    let mut matrices: Vec<SegmentMatrix> = Vec::with_capacity(features.len());
    let mut labels: Vec<Vec<bool>> = Vec::with_capacity(features.len());
    let mut weights: Vec<Vec<f64>> = Vec::with_capacity(features.len());
    let mut log_odds_storage: Vec<Vec<f64>> = Vec::with_capacity(features.len());

    for (i, feature) in features.iter().enumerate() {
        let grid = &feature.context.grid;
        let seconds_per_tick = if grid.span_ticks() > 0 {
            feature.context.duration_seconds / grid.span_ticks() as f64
        } else {
            0.0
        };
        log_odds_storage.push(PositionPrior::to_log_odds(&prior.scores(
            grid,
            seconds_per_tick,
            Some(PositionAnchor::FromEnd),
        )));

        let mask = grid.build_keep_mask(
            &examples[i]
                .kept_ranges
                .iter()
                .map(|range| (range.start_pts, range.end_pts))
                .collect::<Vec<_>>(),
        );

        // 録画 1 本の合計 1・クラス重みで釣り合わせる（Trainer::build_weights と同じ考え方）。
        let kept = mask.iter().filter(|&&v| v).count();
        let dropped = mask.len() - kept;
        let row_weights: Vec<f64> = mask
            .iter()
            .map(|&keep| {
                if balanced {
                    (if keep {
                        1.0 / kept.max(1) as f64
                    } else {
                        1.0 / dropped.max(1) as f64
                    }) * 0.5
                } else {
                    1.0 / mask.len() as f64
                }
            })
            .collect();

        labels.push(mask);
        weights.push(row_weights);
    }

    for (i, feature) in features.iter().enumerate() {
        matrices.push(SegmentMatrix::create(feature, Some(&log_odds_storage[i])));
    }

    let model = LogisticModel::train(&matrices, &labels, &weights, logistic::DEFAULT_L2)
        .expect("学習が成功する");

    let mut kept_sum = 0.0;
    let mut dropped_sum = 0.0;
    let mut kept_count = 0usize;
    let mut dropped_count = 0usize;
    for (i, matrix) in matrices.iter().enumerate() {
        let scores = model.score(matrix);
        for (s, &score) in scores.iter().enumerate() {
            if labels[i][s] {
                kept_sum += score;
                kept_count += 1;
            } else {
                dropped_sum += score;
                dropped_count += 1;
            }
        }
    }

    (
        kept_sum / kept_count.max(1) as f64,
        dropped_sum / dropped_count.max(1) as f64,
    )
}

#[test]
fn 学習後に残す側と捨てる側の確率が分かれる() {
    let samples = synthetic::create(30, 777, 179.0, false);

    let (kept_mean, dropped_mean) = separation(&samples, true);

    // 発散していた頃は kept 0.003 / drop 0.000（＝全部捨てる）だった。
    assert!(
        kept_mean > dropped_mean + 0.2,
        "残す側の平均確率が捨てる側を上回らない: kept={kept_mean:.3} drop={dropped_mean:.3}"
    );
    assert!(
        kept_mean > 0.3,
        "残す側の平均確率が低すぎる: {kept_mean:.3}"
    );
}

#[test]
fn 陰性対照では分離しない() {
    // 正解をランダムに振ったデータ。信号とラベルの対応が無いので分離できない
    // （漏洩・過学習の検出。計画書 §8）。
    let samples = synthetic::create(30, 777, 179.0, true);

    let (kept_mean, dropped_mean) = separation(&samples, false);

    // 対応が無いので大きな差は出ない。差が大きいままなら特徴のリークを疑う。
    assert!(
        kept_mean - dropped_mean < 0.25,
        "陰性対照で分離してしまった（漏洩の疑い）: kept={kept_mean:.3} drop={dropped_mean:.3}"
    );
}
