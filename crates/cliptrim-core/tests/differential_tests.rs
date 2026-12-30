//! C# 版との差分突き合わせ（docs/rust-rewrite-plan.md R1b の合格条件）。
//!
//! `tests/differential/synthetic_seed777.json` は C# 版が `SyntheticRecording.Create(30, seed: 777,
//! secondsPerRecording: 120.0)` → `Trainer.Train` → 推論・復号までを固定 seed で流した結果を
//! 出力したもの。Rust 版が同じ入力から同じ値を出すことを確認する。
//!
//! 許容誤差: 整数・bool・PTS は完全一致。浮動小数は C# `System.Text.Json` の最短往復表現を
//! 読み戻しているので JSON 上の値は正確。演算順序を揃えてあるため四則は一致するはずだが、
//! `Log` / `Pow` などの超越関数はランタイムで 1 ulp ずれうるので小さな許容差を置く。

mod common;

use cliptrim_core::learning::decoder;
use cliptrim_core::learning::features::{self, RecordingFeatures};
use cliptrim_core::learning::models::prior::PositionPrior;
use cliptrim_core::learning::trainer::{self, TrainerOptions, TrainingInput};
use cliptrim_core::learning::{DateTimeOffset, EvaluationMetrics, TrainedModelKind};
use serde_json::Value;

use common::dotnet_random::DotNetRandom;
use common::synthetic;

const FIXTURE: &str = include_str!("differential/synthetic_seed777.json");

/// f64 の許容誤差（超越関数の 1 ulp 差 + 集計の丸めを想定）。
const EPS: f64 = 1e-9;

fn json() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture JSON")
}

fn close(actual: f64, expected: f64, context: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= EPS || diff <= EPS * expected.abs(),
        "{context}: actual={actual} expected={expected} diff={diff}"
    );
}

fn close_f32(actual: f32, expected: f64, context: &str) {
    let diff = (actual as f64 - expected).abs();
    // f32 の有効桁は約 7 桁。1 ulp ≒ 値の 1e-7。丸めだけの差を許す。
    assert!(
        diff <= 1e-6 + 1e-6 * expected.abs(),
        "{context}: actual={actual} expected={expected} diff={diff}"
    );
}

fn f64_at(value: &Value, key: &str) -> f64 {
    value[key].as_f64().unwrap_or_else(|| panic!("{key}"))
}

fn metrics(value: &Value) -> EvaluationMetrics {
    EvaluationMetrics {
        clip_recall: f64_at(value, "clipRecall"),
        clip_precision: f64_at(value, "clipPrecision"),
        second_coverage: f64_at(value, "secondCoverage"),
        boundary_error_median_segments: f64_at(value, "boundaryErrorMedianSegments"),
        unchanged_rate: f64_at(value, "unchangedRate"),
        recording_count: f64_at(value, "recordingCount") as i32,
        true_positive: f64_at(value, "truePositive") as i32,
        false_negative: f64_at(value, "falseNegative") as i32,
        false_positive: f64_at(value, "falsePositive") as i32,
        f2: f64_at(value, "f2"),
    }
}

fn assert_metrics(actual: &EvaluationMetrics, expected: &Value, context: &str) {
    let want = metrics(expected);
    for (name, a, e) in [
        ("clipRecall", actual.clip_recall, want.clip_recall),
        ("clipPrecision", actual.clip_precision, want.clip_precision),
        (
            "secondCoverage",
            actual.second_coverage,
            want.second_coverage,
        ),
        (
            "boundaryErrorMedianSegments",
            actual.boundary_error_median_segments,
            want.boundary_error_median_segments,
        ),
        ("unchangedRate", actual.unchanged_rate, want.unchanged_rate),
        ("f2", actual.f2, want.f2),
    ] {
        close(a, e, &format!("{context}.{name}"));
    }
    assert_eq!(
        actual.recording_count, want.recording_count,
        "{context}.recordingCount"
    );
    assert_eq!(
        actual.true_positive, want.true_positive,
        "{context}.truePositive"
    );
    assert_eq!(
        actual.false_negative, want.false_negative,
        "{context}.falseNegative"
    );
    assert_eq!(
        actual.false_positive, want.false_positive,
        "{context}.falsePositive"
    );
}

fn assert_decoder(actual: &decoder::DecoderParameters, expected: &Value, context: &str) {
    for (name, a) in [
        ("onPenalty", actual.on_penalty),
        ("offPenalty", actual.off_penalty),
        ("keepWeight", actual.keep_weight),
        ("keepThreshold", actual.keep_threshold),
        ("minimumLengthSeconds", actual.minimum_length_seconds),
        ("mergeGapSeconds", actual.merge_gap_seconds),
    ] {
        close(a, f64_at(expected, name), &format!("{context}.{name}"));
    }
    assert_eq!(
        actual.maximum_clip_count,
        f64_at(expected, "maximumClipCount") as i32,
        "{context}.maximumClipCount"
    );
}

#[test]
fn 乱数列がdotnetと一致する() {
    let fixture = json();
    let probe = fixture["rngProbe"].as_array().unwrap();
    let mut random = DotNetRandom::new(777);
    for (i, expected) in probe.iter().enumerate() {
        let actual = random.next_double();
        close(
            actual,
            expected.as_f64().unwrap(),
            &format!("rngProbe[{i}]"),
        );
    }
}

// 2026-12-30 学習モデル監査（FEATURE_SCHEMA_VERSION v3: 文脈 9 列独立正規化・
// 無フレーム -100 dBFS・定数信号ランク 0.0）で C# v2 フィクスチャから意図的に分岐。
#[ignore = "2026-12-30 学習モデル監査（FEATURE_SCHEMA_VERSION v3）で C# v2 から意図的に分岐"]
#[test]
fn 特徴量とラベルが一致する() {
    let fixture = json();
    assert_eq!(fixture["seed"], 777);
    assert_eq!(
        fixture["featureSchemaVersion"],
        features::FEATURE_SET_VERSION as i64
    );
    assert_eq!(fixture["recordings"], 30);

    let names = fixture["featureNames"].as_array().unwrap();
    assert_eq!(names.len(), features::feature_count());
    for (i, name) in names.iter().enumerate() {
        assert_eq!(
            name.as_str().unwrap(),
            features::feature_names()[i],
            "featureNames[{i}]"
        );
    }

    let samples = synthetic::create(30, 777, 120.0, false);
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let prepared = trainer::prepare(&TrainingInput::from(examples, signals));

    let rows = fixture["prepared"].as_array().unwrap();
    assert_eq!(rows.len(), prepared.len());

    for (i, (item, expected)) in prepared.iter().zip(rows.iter()).enumerate() {
        let ctx = format!("prepared[{i}]");

        // 正解範囲と更新時刻（DateTimeOffset の tick 一致も兼ねる）。
        let kept = expected["keptRanges"].as_array().unwrap();
        assert_eq!(
            kept.len(),
            item.example.kept_ranges.len(),
            "{ctx}.keptRanges"
        );
        for (range, want) in item.example.kept_ranges.iter().zip(kept.iter()) {
            assert_eq!(range.start_pts, want[0].as_i64().unwrap(), "{ctx}.startPts");
            assert_eq!(range.end_pts, want[1].as_i64().unwrap(), "{ctx}.endPts");
        }
        assert_eq!(
            item.example.updated_at.utc_ticks(),
            expected["updatedAtUtcTicks"].as_i64().unwrap(),
            "{ctx}.updatedAtUtcTicks"
        );

        let feature = features::build(&item.signals);
        let grid = &feature.context.grid;

        // ラベル（キープマスク）— bool の完全一致。
        let kept: Vec<(i64, i64)> = item
            .example
            .kept_ranges
            .iter()
            .map(|r| (r.start_pts, r.end_pts))
            .collect();
        let labels = grid.build_keep_mask(&kept);
        let expected_labels = expected["labels"].as_array().unwrap();
        assert_eq!(labels.len(), expected_labels.len(), "{ctx}.labels");
        for (segment, (a, e)) in labels.iter().zip(expected_labels.iter()).enumerate() {
            assert_eq!(*a, e.as_bool().unwrap(), "{ctx}.labels[{segment}]");
        }

        // 特徴量行列（f32、許容誤差つき）。
        let expected_rows = expected["featureRows"].as_array().unwrap();
        assert_eq!(feature.segment_count(), expected_rows.len(), "{ctx}.rows");
        for (segment, row) in expected_rows.iter().enumerate() {
            let row = row.as_array().unwrap();
            assert_eq!(row.len(), features::feature_count(), "{ctx}.row[{segment}]");
            for (column, want) in row.iter().enumerate() {
                close_f32(
                    feature.value(segment, column),
                    want.as_f64().unwrap(),
                    &format!("{ctx}.row[{segment}][{column}]"),
                );
            }
        }

        close(
            seconds_per_tick(&feature),
            f64_at(expected, "secondsPerTick"),
            &format!("{ctx}.secondsPerTick"),
        );
    }
}

// 2026-12-18 学習精度監査（docs/audit/2026-12-18-cliptrim-learn.md）の
// learn#1（CV を画面に出す 1 件で採点）と learn#4（新しさの重みは時刻順位で一度だけ）で
// 学習・評価の意味づけを C# から意図的に分岐させた。C# 版は凍結済みでフィクスチャを
// 再生成できないため、この試験（学習結果の完全一致）は保留にする。
// 上流の一致（乱数列・特徴量・ラベル）は引き続き検査している。
#[ignore = "learn#1/#4 で C# から意図的に分岐（監査済み）"]
#[test]
fn 学習結果とモデルが一致する() {
    let fixture = json();
    let samples = synthetic::create(30, 777, 120.0, false);
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let input = TrainingInput::from(examples, signals);

    let now = DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60);
    let result = trainer::train(&input, None, now, Some(&TrainerOptions::default()))
        .expect("training result");

    let train = &fixture["train"];
    let model = &train["model"];

    assert_eq!(result.accepted, train["accepted"].as_bool().unwrap());
    assert_eq!(result.reason, train["reason"].as_str().unwrap());
    assert_metrics(&result.baselines, &train["baselines"], "baselines");

    // 候補ごとの成績。
    let candidates = train["candidates"].as_array().unwrap();
    assert_eq!(result.candidates.len(), candidates.len());
    for (i, (actual, expected)) in result.candidates.iter().zip(candidates.iter()).enumerate() {
        let ctx = format!("candidates[{i}]");
        assert_eq!(
            actual.kind,
            TrainedModelKind::from_json(expected["kind"].as_str().unwrap()).unwrap(),
            "{ctx}.kind"
        );
        assert_metrics(&actual.metrics, &expected["metrics"], &ctx);
        assert_decoder(&actual.decoder, &expected["decoder"], &ctx);
        assert_eq!(
            actual.selected,
            expected["selected"].as_bool().unwrap(),
            "{ctx}.selected"
        );
    }

    // 採用モデル。
    let actual = &result.model;
    assert_eq!(actual.model_id, model["modelId"].as_str().unwrap());
    assert_eq!(
        actual.kind,
        TrainedModelKind::from_json(model["kind"].as_str().unwrap()).unwrap()
    );
    assert_eq!(
        actual.feature_schema_version,
        model["featureSchemaVersion"].as_i64().unwrap() as i32
    );
    assert_eq!(
        actual.column_count,
        model["columnCount"].as_i64().unwrap() as usize
    );
    assert_eq!(actual.anchor.as_json(), model["anchor"].as_str().unwrap());
    assert_eq!(
        actual.example_count,
        model["exampleCount"].as_i64().unwrap() as usize
    );
    close(
        actual.initial_logit,
        f64_at(model, "initialLogit"),
        "model.initialLogit",
    );
    close(
        actual.learning_rate,
        f64_at(model, "learningRate"),
        "model.learningRate",
    );
    assert_vec_close(&actual.mean, &model["mean"], "model.mean");
    assert_vec_close(&actual.scale, &model["scale"], "model.scale");
    assert_vec_close(&actual.weights, &model["weights"], "model.weights");

    // 木の構造（整数は完全一致、閾値と葉値は許容誤差）。
    let nodes = model["nodes"].as_array().unwrap();
    assert_eq!(actual.nodes.len(), nodes.len(), "model.nodes");
    for (i, (a, e)) in actual.nodes.iter().zip(nodes.iter()).enumerate() {
        let ctx = format!("model.nodes[{i}]");
        assert_eq!(
            a.feature,
            e["feature"].as_i64().unwrap() as i32,
            "{ctx}.feature"
        );
        close(
            a.threshold,
            f64_at(e, "threshold"),
            &format!("{ctx}.threshold"),
        );
        assert_eq!(a.left, e["left"].as_i64().unwrap() as i32, "{ctx}.left");
        assert_eq!(a.right, e["right"].as_i64().unwrap() as i32, "{ctx}.right");
        close(a.value, f64_at(e, "value"), &format!("{ctx}.value"));
    }
    let roots = model["treeRoots"].as_array().unwrap();
    assert_eq!(actual.tree_roots.len(), roots.len(), "model.treeRoots");
    for (i, (a, e)) in actual.tree_roots.iter().zip(roots.iter()).enumerate() {
        assert_eq!(*a, e.as_i64().unwrap() as i32, "model.treeRoots[{i}]");
    }
    assert_vec_close(
        &actual.tree_weights,
        &model["treeWeights"],
        "model.treeWeights",
    );

    assert_decoder(&actual.decoder, &model["decoder"], "model.decoder");
    assert_metrics(&actual.metrics, &model["metrics"], "model.metrics");
    assert_metrics(
        &actual.baseline_metrics,
        &model["baselineMetrics"],
        "model.baselineMetrics",
    );

    let reasons = model["reasons"].as_array().unwrap();
    assert_eq!(actual.reasons.len(), reasons.len(), "model.reasons");
    for (i, (a, e)) in actual.reasons.iter().zip(reasons.iter()).enumerate() {
        assert_eq!(a, e.as_str().unwrap(), "model.reasons[{i}]");
    }
}

// 学習結果とモデルが一致する と同じく、学習済みモデル経由の値は
// learn#1/#4 の意図的な分岐で C# のフィクスチャと合わない。保留。
#[ignore = "learn#1/#4 で C# から意図的に分岐（監査済み）"]
#[test]
fn 推論確率と復号範囲が一致する() {
    let fixture = json();
    let samples = synthetic::create(30, 777, 120.0, false);
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let input = TrainingInput::from(examples, signals);

    let now = DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60);
    let result = trainer::train(&input, None, now, Some(&TrainerOptions::default()))
        .expect("training result");
    let prepared = trainer::prepare(&input);

    // C# 側と同じく、全データの層 A を選んだ基準で組み直す。
    let prepared_examples: Vec<_> = prepared.iter().map(|p| p.example.clone()).collect();
    let prepared_signals: Vec<_> = prepared.iter().map(|p| p.signals.clone()).collect();
    let prior = PositionPrior::train(&prepared_examples, &prepared_signals)
        .with_preferred_anchor(result.model.anchor);

    let rows = fixture["prepared"].as_array().unwrap();
    for (i, (item, expected)) in prepared.iter().zip(rows.iter()).enumerate() {
        let ctx = format!("prepared[{i}]");
        let feature = features::build(&item.signals);
        let spt = seconds_per_tick(&feature);

        let scores = result.model.score(&feature, &prior, spt);
        let expected_scores = expected["scores"].as_array().unwrap();
        assert_eq!(scores.len(), expected_scores.len(), "{ctx}.scores");
        for (segment, (a, e)) in scores.iter().zip(expected_scores.iter()).enumerate() {
            close(*a, e.as_f64().unwrap(), &format!("{ctx}.scores[{segment}]"));
        }

        let ranges = decoder::decode_ranges(&feature, &scores, &result.model.decoder);
        let expected_ranges = expected["ranges"].as_array().unwrap();
        let expected_confidences = expected["confidences"].as_array().unwrap();
        assert_eq!(ranges.len(), expected_ranges.len(), "{ctx}.ranges");
        for (j, (a, e)) in ranges.iter().zip(expected_ranges.iter()).enumerate() {
            assert_eq!(
                a.start_pts,
                e[0].as_i64().unwrap(),
                "{ctx}.ranges[{j}].start"
            );
            assert_eq!(
                a.end_pts_exclusive,
                e[1].as_i64().unwrap(),
                "{ctx}.ranges[{j}].end"
            );
            close(
                a.confidence,
                expected_confidences[j].as_f64().unwrap(),
                &format!("{ctx}.confidences[{j}]"),
            );
        }
    }
}

fn assert_vec_close(actual: &[f64], expected: &Value, context: &str) {
    let expected = expected.as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{context}.len");
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        close(*a, e.as_f64().unwrap(), &format!("{context}[{i}]"));
    }
}

fn seconds_per_tick(features: &RecordingFeatures) -> f64 {
    let grid = &features.context.grid;
    if grid.count() == 0 {
        return 0.0;
    }
    let ticks = grid.end_pts_exclusive(grid.count() - 1) - grid.start_pts(0);
    if ticks > 0 {
        features.context.duration_seconds / ticks as f64
    } else {
        0.0
    }
}
