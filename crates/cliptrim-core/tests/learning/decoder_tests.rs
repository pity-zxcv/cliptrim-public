//! 復号の試験（C# `DecoderContractTests` + `DecoderMinimumLengthTests` の移植）。
//!
//! 復号のパラメーター変換と層 A の列の契約（docs/auto-cut-learning-plan.md §5.4）と、
//! 後処理で「実クリップを丸ごと捨てない」ことの回帰固定（§5.4・§5.7・§8）。

use crate::common;

use cliptrim_core::learning::decoder::{self, DecoderParameters};
use cliptrim_core::learning::grid::SegmentGrid;
use cliptrim_core::learning::models::PositionPrior;
use cliptrim_core::learning::models::shape::{self, ClipShapeStatistics};
use cliptrim_core::learning::trainer::{self, TrainingInput};

use common::synthetic;

fn grid() -> SegmentGrid {
    SegmentGrid::new(&[16000, 32000, 48000], 0, 64000)
}

#[test]
fn 隙間の長さは秒で数える() {
    // セグメント 3 個（各 16000 tick）。tick のまま数えると 16000 倍に膨らむので、
    // わずかな隙間でも「しきい値より長い」と判定されて全部つながってしまう。
    let grid = grid();
    let mask = [true, false, true];
    let probabilities = [0.9, 0.1, 0.9];

    // 秒/tick = 1/15360 なので 1 セグメントは約 1.0417 秒。
    let parameters = DecoderParameters {
        merge_gap_seconds: 1.5,
        ..DecoderParameters::default()
    };
    let runs = decoder::post_process(
        &grid,
        &mask,
        &probabilities,
        &parameters,
        Some(1.0 / 15360.0),
    );

    // 隙間は 1.0417 秒 < 1.5 秒なので結合される。
    assert_eq!(1, runs.len());
    assert_eq!(0, runs[0].0);
    assert_eq!(2, runs[0].1);
}

#[test]
fn しきい値より長い隙間は結合しない() {
    let grid = grid();
    let mask = [true, false, true];
    let probabilities = [0.9, 0.1, 0.9];

    // しきい値を 0.5 秒にすると、1.0417 秒の隙間は残る。
    let parameters = DecoderParameters {
        merge_gap_seconds: 0.5,
        ..DecoderParameters::default()
    };
    let runs = decoder::post_process(
        &grid,
        &mask,
        &probabilities,
        &parameters,
        Some(1.0 / 15360.0),
    );

    assert_eq!(2, runs.len());
}

#[test]
fn 最短長は秒で判定する() {
    let grid = grid();
    let mask = [true, false, true, true, true];
    let probabilities = [0.9, 0.1, 0.9, 0.9, 0.9];

    // 1 セグメントは約 1.0417 秒。最短 3 秒なら 3 セグメント以上が残る。
    let parameters = DecoderParameters {
        minimum_length_seconds: 3.0,
        ..DecoderParameters::default()
    };
    let runs = decoder::post_process(
        &grid,
        &mask,
        &probabilities,
        &parameters,
        Some(1.0 / 15360.0),
    );

    assert_eq!(1, runs.len());
    assert_eq!(2, runs[0].0);
    assert_eq!(4, runs[0].1);
}

#[test]
fn 層aの列は対数オッズへ変換する() {
    // 確率のまま渡すと 0〜1 に張り付き、層 B の係数が層 A を上書きできない。
    let probabilities = [0.5, 0.9, 0.1];

    let log_odds = PositionPrior::to_log_odds(&probabilities);

    assert!((log_odds[0] - 0.0).abs() < 1e-6);
    assert!(log_odds[1] > 2.0, "0.9 は正の対数オッズ: {}", log_odds[1]);
    assert!(log_odds[2] < -2.0, "0.1 は負の対数オッズ: {}", log_odds[2]);

    // 0 と 1 は log(0) を作らないよう内側へ丸める。
    let edges = PositionPrior::to_log_odds(&[0.0, 1.0]);
    assert!(edges[0].is_finite() && edges[0] < 0.0);
    assert!(edges[1].is_finite() && edges[1] > 0.0);
}

// ---- DecoderMinimumLengthTests ----

#[test]
fn 最短長はクリップ長の中央値を超えない() {
    // すべてのクリップが同じ長さ（12 秒）。5 パーセンタイルも中央値も 12 秒になる。
    let shape = ClipShapeStatistics {
        clip_lengths_seconds: vec![12.0, 12.0, 12.0, 12.0, 12.0],
        clip_counts_per_recording: vec![3, 3, 3, 3, 3],
    };

    assert!((shape.minimum_clip_length_seconds() - 12.0).abs() < 1e-6);
    assert!((shape.median_clip_length_seconds() - 12.0).abs() < 1e-6);

    // ノイズ除けの最短長は中央値の 25% まで。ここでは 3 秒。
    let expected = 12.0 * shape::NOISE_GUARD_MEDIAN_FRACTION;
    assert!((shape.minimum_length_noise_guard_seconds() - expected).abs() < 1e-6);
    assert!(shape.minimum_length_noise_guard_seconds() < shape.median_clip_length_seconds());
}

#[test]
fn 長さのばらつきがあるときは小さい方の分位を使う() {
    // 5 パーセンタイル（約 5 秒）が中央値の 25%（10 秒）より小さいので、そちらを採る。
    let shape = ClipShapeStatistics {
        clip_lengths_seconds: vec![4.0, 5.0, 20.0, 40.0, 40.0],
        clip_counts_per_recording: vec![2, 2, 2, 2, 2],
    };

    assert!(
        shape.minimum_length_noise_guard_seconds() <= shape.minimum_clip_length_seconds() + 1e-9
    );
    assert!(shape.minimum_length_noise_guard_seconds() < shape.median_clip_length_seconds());
}

#[test]
fn 復号の既定の格子は実クリップを捨てない最短長を使う() {
    let shape = ClipShapeStatistics {
        clip_lengths_seconds: vec![12.0, 12.0, 12.0],
        clip_counts_per_recording: vec![3, 3, 3],
    };

    let grid = trainer::default_decoder_grid(&shape);

    assert!(!grid.is_empty());
    for parameters in &grid {
        // 12 秒のクリップを 1 本ぶん要求してはいけない。
        assert!(
            parameters.minimum_length_seconds < shape.median_clip_length_seconds(),
            "最短長がクリップ長の中央値以上になっている: {}",
            parameters.minimum_length_seconds
        );

        // 隙間の結合幅も同じ理由で中央値を超えない。
        assert!(parameters.merge_gap_seconds < shape.median_clip_length_seconds());
    }
}

#[test]
fn 記録が無いときは最短長も結合幅もゼロ() {
    let shape = ClipShapeStatistics::empty();

    assert_eq!(0.0, shape.minimum_length_noise_guard_seconds());

    for parameters in trainer::default_decoder_grid(&shape) {
        assert_eq!(0.0, parameters.minimum_length_seconds);
        assert_eq!(0.0, parameters.merge_gap_seconds);
    }
}

#[test]
fn 合成データで計画書の再現率の目標を満たす() {
    // docs/auto-cut-learning-plan.md §8「合成データで CV クリップ再現率 0.9 以上」。
    // 合成データの信号とラベルの窓は同じ（8 秒前〜4 秒後）にそろえてある。
    let samples = synthetic::create_end_trimmed(30, 777, 120.0, false);
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let input = TrainingInput::from(examples, signals);

    let result = trainer::train(&input, None, now(), None);

    let result = result.expect("学習が成功する");
    let metrics = &result.model.metrics;

    assert!(
        metrics.clip_recall >= 0.9,
        "CV クリップ再現率が 0.9 未満: {}",
        metrics.clip_recall
    );
    assert!(
        metrics.boundary_error_median_segments <= 1.0,
        "境界誤差の中央値が 1 セグメントを超えている: {}",
        metrics.boundary_error_median_segments
    );

    // 層 A だけ（素朴な基準）では当たらないので、層 B が効いていることの確認になる。
    assert!(metrics.clip_recall > result.baselines.clip_recall);
}

// ---- select_primary（画面・CV・採用判定でそろえる 1 件選択。監査 learn#1）----

use cliptrim_core::learning::decoder::DecodedRange;

fn range(start: i64, end: i64, confidence: f64) -> DecodedRange {
    DecodedRange {
        start_pts: start,
        end_pts_exclusive: end,
        confidence,
    }
}

#[test]
fn select_primary_は空なら_none() {
    assert_eq!(decoder::select_primary(&[]), None);
}

#[test]
fn select_primary_は信頼度最大を選ぶ() {
    let candidates = [
        range(100, 200, 0.4),
        range(300, 400, 0.9),
        range(500, 600, 0.7),
    ];
    assert_eq!(
        decoder::select_primary(&candidates),
        Some(range(300, 400, 0.9))
    );
}

#[test]
fn select_primary_は同点なら末尾寄りを選ぶ() {
    let candidates = [range(100, 200, 0.8), range(300, 450, 0.8)];
    assert_eq!(
        decoder::select_primary(&candidates),
        Some(range(300, 450, 0.8))
    );
}

#[test]
fn select_primary_は列挙順に寄らない() {
    let a = [range(100, 200, 0.5), range(300, 400, 0.9)];
    let b = [range(300, 400, 0.9), range(100, 200, 0.5)];
    assert_eq!(decoder::select_primary(&a), decoder::select_primary(&b));
}

/// C# テストの `Now`（2026-11-13 09:00 +09:00 → UTC 00:00）。
fn now() -> cliptrim_core::learning::DateTimeOffset {
    cliptrim_core::learning::DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60)
}
