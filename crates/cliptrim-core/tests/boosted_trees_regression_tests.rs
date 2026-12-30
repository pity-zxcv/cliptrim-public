//! 層 B-2（勾配ブースティング木）の回帰試験。C# `BoostedTreesRegressionTests` の移植。
//!
//! 以前は合成データで再現率 0%（ロジスティック回帰は 91%）だった。原因は 4 つ重なっていた:
//! (1) 早期打ち切りの判定が NaN（inf - inf）で常に偽になり 15 本で止まる、
//! (2) 損失の符号誤り、
//! (3) 2 本目以降の木の子ノード番号に先頭位置を足しておらず全部 1 本目の木を指す、
//! (4) 木の閾値がビン番号のまま保存され、予測時に標準化値と比べていた。
//! さらに (5) 保存した木は葉の子（-1）を不正と見なして読み戻せなかった。

mod common;

use cliptrim_core::learning::features;
use cliptrim_core::learning::models::trees::{self, BoostedTrees};
use cliptrim_core::learning::models::{SegmentMatrix, SegmentScorer};
use cliptrim_core::learning::trainer::{self, TrainerOptions, TrainingInput};
use cliptrim_core::learning::{DateTimeOffset, TrainedModelKind};

use common::synthetic;

fn dataset(
    count: usize,
) -> (
    Vec<cliptrim_core::learning::RecordingFeatures>,
    Vec<Vec<bool>>,
    Vec<Vec<f64>>,
) {
    let samples = synthetic::create(count, 2026, 90.0, false);
    let mut features_list = Vec::new();
    let mut labels = Vec::new();
    let mut weights = Vec::new();
    for sample in &samples {
        let feature = features::build(&sample.signals);
        let points = sample.signals.grid.points();
        let mut mask = vec![false; feature.segment_count()];
        for row in 0..mask.len().min(points.len()) {
            mask[row] = sample
                .example
                .kept_ranges
                .iter()
                .any(|range| points[row] >= range.start_pts && points[row] < range.end_pts);
        }

        features_list.push(feature);
        labels.push(mask.clone());
        weights.push(vec![1.0; mask.len()]);
    }

    (features_list, labels, weights)
}

fn matrices<'a>(
    features: &'a [cliptrim_core::learning::RecordingFeatures],
) -> Vec<SegmentMatrix<'a>> {
    features
        .iter()
        .map(|feature| SegmentMatrix::create(feature, None))
        .collect()
}

#[test]
fn 早期打ち切りで15本止まりにならず合成データを分けられる() {
    let (features_list, labels, weights) = dataset(24);
    let matrices = matrices(&features_list);

    let trees = BoostedTrees::train(
        &matrices,
        &labels,
        &weights,
        trees::DEFAULT_LEARNING_RATE,
        trees::MAXIMUM_TREES,
        trees::MAXIMUM_DEPTH,
    );

    let trees = trees.expect("学習が成功する");
    assert!(
        trees.tree_count() > trees::EARLY_STOPPING_ROUNDS,
        "木の本数: {}",
        trees.tree_count()
    );

    let mut positive = 0.0;
    let mut negative = 0.0;
    let mut positive_count = 0usize;
    let mut negative_count = 0usize;
    let mut hit = 0usize;
    for (i, matrix) in matrices.iter().enumerate() {
        let scores = trees.score(matrix);
        for (row, &score) in scores.iter().enumerate() {
            if labels[i][row] {
                positive += score;
                positive_count += 1;
                if score >= 0.5 {
                    hit += 1;
                }
            } else {
                negative += score;
                negative_count += 1;
            }
        }
    }

    let positive_mean = positive / positive_count as f64;
    let negative_mean = negative / negative_count as f64;
    assert!(
        positive_mean > negative_mean + 0.3,
        "正例 {positive_mean:.2} / 負例 {negative_mean:.2}"
    );
    assert!(
        hit as f64 / positive_count as f64 >= 0.6,
        "しきい値 0.5 の正例再現率: {}",
        hit as f64 / positive_count as f64
    );
}

#[test]
fn 保存した木を読み戻しても同じ確率を返す() {
    let (features_list, labels, weights) = dataset(22);
    let matrices = matrices(&features_list);
    let trees = BoostedTrees::train(
        &matrices,
        &labels,
        &weights,
        trees::DEFAULT_LEARNING_RATE,
        40,
        trees::MAXIMUM_DEPTH,
    )
    .expect("学習が成功する");

    // 葉の子ノードは -1。読み戻しで弾かれてはいけない（以前は常に null）。
    let restored = BoostedTrees::from_parts(
        trees.feature_schema_version(),
        trees.column_count(),
        trees.initial_logit(),
        trees.learning_rate(),
        trees.mean().to_vec(),
        trees.scale().to_vec(),
        &trees.to_nodes(),
        trees.roots(),
        trees.weights(),
    );

    let restored = restored.expect("読み戻せる");
    let original = trees.score(&matrices[0]);
    let round_trip = restored.score(&matrices[0]);
    assert_eq!(original.len(), round_trip.len());
    for (i, (&a, &b)) in original.iter().zip(round_trip.iter()).enumerate() {
        assert!((a - b).abs() < 1e-12, "row {i}: {a} vs {b}");
    }
}

#[test]
fn 木ごとの根は別々のノードを指す() {
    let (features_list, labels, weights) = dataset(22);
    let matrices = matrices(&features_list);
    let trees = BoostedTrees::train(
        &matrices,
        &labels,
        &weights,
        trees::DEFAULT_LEARNING_RATE,
        10,
        trees::MAXIMUM_DEPTH,
    )
    .expect("学習が成功する");

    assert!(trees.tree_count() >= 2);
    // 2 本目以降の根が 1 本目と同じ番号に重なっていない（ノード番号に先頭位置を足している）。
    let mut unique = trees.roots().to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(trees.roots().len(), unique.len());
}

#[test]
fn 学習の候補としてもブースティング木が再現率を出す() {
    let samples = synthetic::create_end_trimmed(24, 777, 90.0, false);
    let input = TrainingInput::from(
        samples.iter().map(|s| s.example.clone()).collect(),
        samples.iter().map(|s| s.signals.clone()).collect(),
    );
    let options = TrainerOptions {
        maximum_trees: 60,
        ..TrainerOptions::default()
    };

    let result = trainer::train(&input, None, now(), Some(&options));

    let result = result.expect("学習が成功する");
    let boosted = result
        .candidates
        .iter()
        .find(|candidate| candidate.kind == TrainedModelKind::BoostedTrees)
        .expect("層 B-2 の候補がある");
    assert!(
        boosted.metrics.clip_recall >= 0.7,
        "層 B-2 の CV クリップ再現率: {}",
        boosted.metrics.clip_recall
    );
}

/// C# テストの `Now`（2026-11-13 09:00 +09:00 → UTC 00:00）。
fn now() -> DateTimeOffset {
    DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60)
}
