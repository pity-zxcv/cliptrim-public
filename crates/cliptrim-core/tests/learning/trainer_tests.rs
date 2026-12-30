//! 学習一式の試験（C# `TrainerAdoptionTests` + `TrainerHardeningTests` の移植）。
//!
//! - 採用判定（チャンピオン/チャレンジャー。docs/auto-cut-learning-plan.md §5.5）。
//!   新モデルが現行より 0.02 以上悪ければ据え置き、それ以外は採用。
//! - 境界条件・採否・完全決定性。録画単位の交差検証は各折が全体より 1 本少ない。
//!   下限ちょうどの本数でも全折が評価されること、スキーマ版アップグレードで
//!   過去の学習例・現行モデルが正しく扱われることを固定する。

use crate::common;

use cliptrim_core::learning::evaluation::EvaluationMetrics;
use cliptrim_core::learning::features;
use cliptrim_core::learning::models::logistic;
use cliptrim_core::learning::models::trees;
use cliptrim_core::learning::trainer::{self, TrainerOptions, TrainingInput};
use cliptrim_core::learning::{DateTimeOffset, TrainedModelKind};

use common::synthetic;

/// C# テストの `Now`（2026-11-13 09:00 +09:00 → UTC 00:00）。
fn now() -> DateTimeOffset {
    DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60)
}

fn make_input(count: usize, seed: i32) -> TrainingInput {
    let samples = synthetic::create(count, seed, 20.0, false);
    TrainingInput::from(
        samples.iter().map(|s| s.example.clone()).collect(),
        samples.iter().map(|s| s.signals.clone()).collect(),
    )
}

fn logistic_only_options() -> TrainerOptions {
    TrainerOptions {
        maximum_trees: 30,
        enable_boosted_trees: false,
        ..TrainerOptions::default()
    }
}

// ---- TrainerAdoptionTests ----

#[test]
fn 現行より0_02以上悪ければ据え置き() {
    let cases: &[(f64, f64, bool)] = &[
        (0.80, 0.80, false),  // 同じ成績 → 採用
        (0.80, 0.79, false),  // 0.01 低いだけ → 採用
        (0.80, 0.781, false), // 0.019 低いだけ → 採用
        (0.80, 0.78, true),   // ちょうど 0.02 低い → 据え置き（計画書は「0.02 以上」）
        (0.80, 0.779, true),  // 0.021 低い → 据え置き
        (0.80, 0.70, true),   // 0.10 低い → 据え置き
    ];
    for &(champion_recall, challenger_recall, expected_worse) in cases {
        let champion = EvaluationMetrics {
            clip_recall: champion_recall,
            ..EvaluationMetrics::empty()
        };
        let challenger = EvaluationMetrics {
            clip_recall: challenger_recall,
            ..EvaluationMetrics::empty()
        };

        assert_eq!(
            expected_worse,
            trainer::is_worse(&challenger, &champion),
            "champion={champion_recall} challenger={challenger_recall}"
        );
    }
}

#[test]
fn 据え置きの余裕は0_02() {
    // 計画書 §5.5 の値（0.02）。ここを変えると「少し悪くなっただけ」で現行を捨て始める。
    assert!((trainer::REJECTION_MARGIN - 0.02).abs() < 1e-6);
}

#[test]
fn 同じ分割で比べるので保存された成績の水準は採用判定に効かない() {
    // 監査 learn#6: 以前の容易な録画で取れた保存値ではなく、現行方式を同じ分割で
    // 再学習した成績と比べる。同じ種別なら同じ分割の成績は一致するので、
    // 保存値をいくら盛っても据え置きにならない。
    let input = make_input(8, 4242);
    let options = logistic_only_options();

    let first = trainer::train(&input, None, now(), Some(&options));
    let first = first.expect("学習が成功する");
    assert!(first.accepted, "現行モデルが無いので最初のモデルは採用する");

    let mut strong_champion = first.model.clone();
    strong_champion.metrics.clip_recall += 0.5;
    let result = trainer::train(&input, Some(&strong_champion), now(), Some(&options));
    let result = result.expect("学習が成功する");
    assert!(
        result.accepted,
        "同じ種別は同じ分割で同じ成績なので採用される: {}",
        result.reason
    );
}

#[test]
fn 現行モデルが悪ければチャレンジャーを採用する() {
    let input = make_input(8, 4242);
    let options = logistic_only_options();

    let first = trainer::train(&input, None, now(), Some(&options));
    let first = first.expect("学習が成功する");

    // 現行が 0.0（学習できていない）なら、同じ分割のチャレンジャーを使う。
    let mut weak_champion = first.model.clone();
    weak_champion.metrics.clip_recall = 0.0;
    let accepted = trainer::train(&input, Some(&weak_champion), now(), Some(&options));

    let accepted = accepted.expect("学習が成功する");
    assert!(accepted.accepted);
    assert!(!accepted.reason.contains("据え置き"));
}

#[test]
fn 同じデータなら同じモデルになる() {
    let input = make_input(8, 4242);
    let options = logistic_only_options();

    let left = trainer::train(&input, None, now(), Some(&options));
    let right = trainer::train(&input, None, now(), Some(&options));

    let left = left.expect("学習が成功する");
    let right = right.expect("学習が成功する");
    assert_eq!(left.model.model_id, right.model.model_id);
    assert!((left.model.metrics.clip_recall - right.model.metrics.clip_recall).abs() < 1e-9);
    assert_eq!(left.model.weights, right.model.weights);
    assert_eq!(left.model.decoder, right.model.decoder);
}

// ---- TrainerHardeningTests ----

#[test]
fn ちょうど8本でも層b1の交差検証が全8録画で評価される() {
    let input = make_input(logistic::MINIMUM_EXAMPLES, 4242);
    let result = trainer::train(&input, None, now(), Some(&logistic_only_options()));

    let result = result.expect("学習が成功する");
    // 以前は全体 8 本で学習できるのに各折が 7 本で Train が null を返し、
    // 録画数 0 の空評価が候補に載っていた。
    let logistic_candidates: Vec<_> = result
        .candidates
        .iter()
        .filter(|candidate| candidate.kind == TrainedModelKind::Logistic)
        .collect();
    assert_eq!(1, logistic_candidates.len());
    assert_eq!(
        logistic::MINIMUM_EXAMPLES as i32,
        logistic_candidates[0].metrics.recording_count
    );
}

#[test]
fn ちょうど20本でも層b2の交差検証が全20録画で評価される() {
    let input = make_input(trees::MINIMUM_EXAMPLES, 4242);
    let options = TrainerOptions {
        maximum_trees: 10,
        ..TrainerOptions::default()
    };
    let result = trainer::train(&input, None, now(), Some(&options));

    let result = result.expect("学習が成功する");
    let tree_candidates: Vec<_> = result
        .candidates
        .iter()
        .filter(|candidate| candidate.kind == TrainedModelKind::BoostedTrees)
        .collect();
    assert_eq!(1, tree_candidates.len());
    assert_eq!(
        trees::MINIMUM_EXAMPLES as i32,
        tree_candidates[0].metrics.recording_count
    );
}

#[test]
fn 旧スキーマ版の学習例も基礎信号から現行特徴で学習できる() {
    let samples = synthetic::create(logistic::MINIMUM_EXAMPLES, 5150, 20.0, false);
    // 特徴量 v1 の時代に記録された学習例。基礎信号は加工前に近い形で保存してあるので、
    // FeatureBuilder が現在の v2 の特徴量を作り直せる。
    let examples: Vec<_> = samples
        .iter()
        .map(|s| {
            let mut example = s.example.clone();
            example.feature_schema_version = 1;
            example
        })
        .collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let input = TrainingInput::from(examples.clone(), signals);

    assert_eq!(examples.len(), trainer::prepare(&input).len());

    let result = trainer::train(&input, None, now(), Some(&logistic_only_options()));

    let result = result.expect("学習が成功する");
    assert_eq!(
        features::FEATURE_SET_VERSION,
        result.model.feature_schema_version
    );
    assert!(result.model.is_valid());
}

#[test]
fn 不正なスキーマ版の学習例は学習から除外する() {
    for version in [0, -1] {
        let samples = synthetic::create(4, 6161, 20.0, false);
        let examples: Vec<_> = samples
            .iter()
            .enumerate()
            .map(|(index, s)| {
                let mut example = s.example.clone();
                if index == 0 {
                    example.feature_schema_version = version;
                }
                example
            })
            .collect();
        let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();

        let prepared = trainer::prepare(&TrainingInput::from(examples.clone(), signals));

        assert_eq!(examples.len() - 1, prepared.len());
        assert!(
            !prepared
                .iter()
                .any(|item| item.example.feature_schema_version == version)
        );
    }
}

#[test]
fn 未来のスキーマ版の学習例は学習から除外する() {
    let future = features::FEATURE_SET_VERSION + 1;
    let samples = synthetic::create(4, 6162, 20.0, false);
    let examples: Vec<_> = samples
        .iter()
        .enumerate()
        .map(|(index, s)| {
            let mut example = s.example.clone();
            if index == 0 {
                example.feature_schema_version = future;
            }
            example
        })
        .collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();

    let prepared = trainer::prepare(&TrainingInput::from(examples.clone(), signals));

    assert_eq!(examples.len() - 1, prepared.len());
    assert!(
        !prepared
            .iter()
            .any(|item| item.example.feature_schema_version == future)
    );
}

#[test]
fn 旧スキーマの現行モデルは比較対象にせず新モデルを採用する() {
    let input = make_input(logistic::MINIMUM_EXAMPLES, 7777);
    let options = logistic_only_options();

    let first = trainer::train(&input, None, now(), Some(&options));
    let first = first.expect("学習が成功する");

    // 旧スキーマのモデルは推論に使えない（is_valid が false）。再現率 0.99 の強い現行が
    // いても比較対象にしないので、新しい有効モデルは必ず採用される。
    let mut old_champion = first.model.clone();
    old_champion.feature_schema_version = features::FEATURE_SET_VERSION - 1;
    old_champion.metrics.clip_recall = 0.99;
    assert!(!old_champion.is_valid());

    let result = trainer::train(&input, Some(&old_champion), now(), Some(&options));

    let result = result.expect("学習が成功する");
    assert!(result.accepted);
}

#[test]
fn 無効な現行モデルも比較対象にせず新モデルを採用する() {
    let input = make_input(logistic::MINIMUM_EXAMPLES, 8888);
    let options = logistic_only_options();

    let first = trainer::train(&input, None, now(), Some(&options));
    let first = first.expect("学習が成功する");

    // 壊れたモデル（列数の齟齬で is_valid が false）も比較対象にしない。
    let mut broken_champion = first.model.clone();
    broken_champion.column_count += 1;
    broken_champion.metrics.clip_recall = 0.99;
    assert!(!broken_champion.is_valid());

    let result = trainer::train(&input, Some(&broken_champion), now(), Some(&options));

    let result = result.expect("学習が成功する");
    assert!(result.accepted);
}

#[test]
fn 直列の交差検証は何度走らせても完全に同じ結果になる() {
    // 20 本（C# では並列の閾値を超え、層 B-2 も候補に入る）。
    // 各回で係数・指標・復号パラメーター・候補の成績が一致すること。
    let input = make_input(trees::MINIMUM_EXAMPLES, 31337);
    let options = TrainerOptions {
        maximum_trees: 10,
        ..TrainerOptions::default()
    };

    let first = trainer::train(&input, None, now(), Some(&options));
    let first = first.expect("学習が成功する");

    for _ in 0..2 {
        let again = trainer::train(&input, None, now(), Some(&options));
        let again = again.expect("学習が成功する");

        assert_eq!(first.model.model_id, again.model.model_id);
        assert_eq!(first.model.kind, again.model.kind);
        assert_eq!(first.model.anchor, again.model.anchor);
        assert_eq!(first.model.metrics, again.model.metrics);
        assert_eq!(first.model.baseline_metrics, again.model.baseline_metrics);
        assert_eq!(first.model.decoder, again.model.decoder);
        assert_eq!(first.model.mean, again.model.mean);
        assert_eq!(first.model.scale, again.model.scale);
        assert_eq!(first.model.weights, again.model.weights);
        assert_eq!(first.model.initial_logit, again.model.initial_logit);
        assert_eq!(first.model.learning_rate, again.model.learning_rate);
        assert_eq!(first.model.nodes, again.model.nodes);
        assert_eq!(first.model.tree_roots, again.model.tree_roots);
        assert_eq!(first.model.tree_weights, again.model.tree_weights);
        assert_eq!(first.accepted, again.accepted);

        assert_eq!(first.candidates.len(), again.candidates.len());
        for (a, b) in first.candidates.iter().zip(again.candidates.iter()) {
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.metrics, b.metrics);
            assert_eq!(a.decoder, b.decoder);
            assert_eq!(a.selected, b.selected);
        }
    }
}

// ---- v3 の範囲ルール（docs/rust-rewrite-plan.md）----
// 範囲が 2 つ以上の録画は学習例にしない。判定は「学習例を作る入口」（ClipSet 側、R1a の担当）
// で行う。ここでは判定関数 `LearningExample::has_multiple_ranges` を固定する。

#[test]
fn 範囲が2つ以上ある録画は学習例の作成から除外される() {
    let samples = synthetic::create(4, 9999, 20.0, false);

    // 範囲 1 つの学習例は作成してよい。
    let single = samples[0].example.clone();
    let single = cliptrim_core::learning::LearningExample {
        kept_ranges: vec![cliptrim_core::learning::LearningRange::new(1000, 2000)],
        ..single
    };
    assert!(!single.has_multiple_ranges());
    assert!(single.is_trainable());

    // 範囲が 2 つある録画は学習例の作成入口で除外する（判定関数は ClipSet 側）。
    let multiple = cliptrim_core::learning::LearningExample {
        kept_ranges: vec![
            cliptrim_core::learning::LearningRange::new(1000, 2000),
            cliptrim_core::learning::LearningRange::new(5000, 6000),
        ],
        ..single.clone()
    };
    assert!(multiple.has_multiple_ranges());
}

fn assert_f64_bits_eq(left: f64, right: f64, label: &str) {
    assert_eq!(left.to_bits(), right.to_bits(), "{label}");
}

fn assert_f64_slice_bits_eq(left: &[f64], right: &[f64], label: &str) {
    assert_eq!(left.len(), right.len(), "{label}.len");
    for (index, (&a, &b)) in left.iter().zip(right.iter()).enumerate() {
        assert_eq!(a.to_bits(), b.to_bits(), "{label}[{index}]");
    }
}

fn assert_metrics_bits_eq(left: &EvaluationMetrics, right: &EvaluationMetrics) {
    assert_f64_bits_eq(left.clip_recall, right.clip_recall, "clip_recall");
    assert_f64_bits_eq(left.clip_precision, right.clip_precision, "clip_precision");
    assert_f64_bits_eq(
        left.second_coverage,
        right.second_coverage,
        "second_coverage",
    );
    assert_f64_bits_eq(
        left.boundary_error_median_segments,
        right.boundary_error_median_segments,
        "boundary_error_median_segments",
    );
    assert_f64_bits_eq(left.unchanged_rate, right.unchanged_rate, "unchanged_rate");
    assert_eq!(left.recording_count, right.recording_count);
    assert_eq!(left.true_positive, right.true_positive);
    assert_eq!(left.false_negative, right.false_negative);
    assert_eq!(left.false_positive, right.false_positive);
    assert_f64_bits_eq(left.f2, right.f2, "f2");
}

fn assert_decoder_bits_eq(
    left: &cliptrim_core::learning::DecoderParameters,
    right: &cliptrim_core::learning::DecoderParameters,
) {
    assert_f64_bits_eq(left.on_penalty, right.on_penalty, "on_penalty");
    assert_f64_bits_eq(left.off_penalty, right.off_penalty, "off_penalty");
    assert_f64_bits_eq(left.keep_weight, right.keep_weight, "keep_weight");
    assert_f64_bits_eq(left.keep_threshold, right.keep_threshold, "keep_threshold");
    assert_f64_bits_eq(
        left.minimum_length_seconds,
        right.minimum_length_seconds,
        "minimum_length_seconds",
    );
    assert_eq!(left.maximum_clip_count, right.maximum_clip_count);
    assert_f64_bits_eq(
        left.merge_gap_seconds,
        right.merge_gap_seconds,
        "merge_gap_seconds",
    );
}

fn assert_model_bits_eq(
    left: &cliptrim_core::learning::TrainedModel,
    right: &cliptrim_core::learning::TrainedModel,
) {
    assert_eq!(left.model_id, right.model_id);
    assert_eq!(left.created_at, right.created_at);
    assert_eq!(left.kind, right.kind);
    assert_eq!(left.feature_schema_version, right.feature_schema_version);
    assert_eq!(left.column_count, right.column_count);
    assert_eq!(left.anchor, right.anchor);
    assert_eq!(left.example_count, right.example_count);
    assert_eq!(left.source_sha256, right.source_sha256);
    assert_f64_slice_bits_eq(&left.mean, &right.mean, "mean");
    assert_f64_slice_bits_eq(&left.scale, &right.scale, "scale");
    assert_f64_slice_bits_eq(&left.weights, &right.weights, "weights");
    assert_f64_bits_eq(left.initial_logit, right.initial_logit, "initial_logit");
    assert_f64_bits_eq(left.learning_rate, right.learning_rate, "learning_rate");
    assert_eq!(left.nodes.len(), right.nodes.len());
    for (index, (a, b)) in left.nodes.iter().zip(right.nodes.iter()).enumerate() {
        assert_eq!(a.feature, b.feature, "nodes[{index}].feature");
        assert_f64_bits_eq(a.threshold, b.threshold, "nodes[].threshold");
        assert_eq!(a.left, b.left, "nodes[{index}].left");
        assert_eq!(a.right, b.right, "nodes[{index}].right");
        assert_f64_bits_eq(a.value, b.value, "nodes[].value");
    }
    assert_eq!(left.tree_roots, right.tree_roots);
    assert_f64_slice_bits_eq(&left.tree_weights, &right.tree_weights, "tree_weights");
    assert_decoder_bits_eq(&left.decoder, &right.decoder);
    assert_metrics_bits_eq(&left.metrics, &right.metrics);
    assert_metrics_bits_eq(&left.baseline_metrics, &right.baseline_metrics);
    assert_eq!(left.reasons, right.reasons);
}

#[test]
fn 交差検証の並列と逐次はbit一致する() {
    let input = make_input(trees::MINIMUM_EXAMPLES, 31337);
    let parallel = TrainerOptions {
        maximum_trees: 10,
        parallelize_cross_validation: true,
        ..TrainerOptions::default()
    };
    let sequential = TrainerOptions {
        parallelize_cross_validation: false,
        ..parallel.clone()
    };

    let parallel =
        trainer::train(&input, None, now(), Some(&parallel)).expect("並列学習が成功する");
    let sequential =
        trainer::train(&input, None, now(), Some(&sequential)).expect("逐次学習が成功する");

    assert_model_bits_eq(&parallel.model, &sequential.model);
    assert_eq!(parallel.accepted, sequential.accepted);
    assert_eq!(parallel.reason, sequential.reason);
    assert_metrics_bits_eq(&parallel.baselines, &sequential.baselines);
    assert_eq!(parallel.candidates.len(), sequential.candidates.len());
    for (a, b) in parallel.candidates.iter().zip(sequential.candidates.iter()) {
        assert_eq!(a.kind, b.kind);
        assert_metrics_bits_eq(&a.metrics, &b.metrics);
        assert_decoder_bits_eq(&a.decoder, &b.decoder);
        assert_eq!(a.selected, b.selected);
    }
}

// ---- 二重交差検証（監査 learn#5）----

#[test]
fn 二重検証は何度走らせても完全に同じ結果になる() {
    let input = make_input(9, 42);
    let first = trainer::nested_evaluate(&input, Some(&logistic_only_options()));
    let second = trainer::nested_evaluate(&input, Some(&logistic_only_options()));
    assert_eq!(first.metrics, second.metrics);
    assert_eq!(first.outer_groups, second.outer_groups);
    assert_eq!(first.trained_recordings, second.trained_recordings);
    assert_eq!(first.fallback_recordings, second.fallback_recordings);
}

#[test]
fn 二重検証は内側が学習できれば全録画を学習済みモデルで採点する() {
    // 9 本あれば内側は 8 本（下限ちょうど）で学習できる。
    let input = make_input(9, 42);
    let result = trainer::nested_evaluate(&input, Some(&logistic_only_options()));
    assert_eq!(9, result.outer_groups);
    assert_eq!(9, result.trained_recordings);
    assert_eq!(0, result.fallback_recordings);
    assert_eq!(9, result.metrics.recording_count);
}

#[test]
fn 二重検証は内側が足りなければ代替動作で採点し件数を出す() {
    // 8 本だと内側は 7 本で下限に届かず、全折が代替動作（末尾 30 秒固定）になる。
    let input = make_input(8, 42);
    let result = trainer::nested_evaluate(&input, Some(&logistic_only_options()));
    assert_eq!(8, result.outer_groups);
    assert_eq!(0, result.trained_recordings);
    assert_eq!(8, result.fallback_recordings);
    assert_eq!(8, result.metrics.recording_count);
}

#[test]
fn 二重検証は同じ録画の重複を同じ外側の折に入れる() {
    // 重複例が学習側と評価側に分かれると漏洩になる。同一 SHA-256 は 1 群に数える。
    let mut input = make_input(9, 42);
    let duplicated = input.examples[0].clone();
    input.examples.insert(1, duplicated);
    let sha = input.examples[0].source_sha256.clone();
    assert_eq!(sha, input.examples[1].source_sha256);
    let duplicated_signals = input.signals[0].clone();
    input.signals.insert(1, duplicated_signals);
    let duplicated_time = input.recording_times[0];
    input.recording_times.insert(1, duplicated_time);

    let result = trainer::nested_evaluate(&input, Some(&logistic_only_options()));
    // 例は 10 件だが録画は 9 群。採点は例ごとに行うので録画数は 10。
    assert_eq!(9, result.outer_groups);
    assert_eq!(
        result.trained_recordings + result.fallback_recordings,
        result.metrics.recording_count
    );
    assert_eq!(10, result.metrics.recording_count);
}

#[test]
fn 無フレーム音声セグメントが最大音量扱いにならない() {
    let mut sample = synthetic::create(1, 9001, 20.0, false).pop().unwrap();
    // 末尾セグメントの音声フレームをすべて削る。
    let last_start = sample
        .signals
        .grid
        .start_pts(sample.signals.grid.count() - 1);
    let track = &mut sample.signals.audio[0];
    let keep_frames = track
        .frame_start_pts
        .iter()
        .take_while(|&&pts| pts < last_start)
        .count();
    track.frame_start_pts.truncate(keep_frames);
    track.rms_db.truncate(keep_frames);
    track.peak.truncate(keep_frames);
    track.zero_crossing_rate.truncate(keep_frames);
    track.band_energy_db.truncate(keep_frames * 6);
    track.spectral_flux.truncate(keep_frames);

    let built = features::build(&sample.signals);
    let last_seg = built.segment_count() - 1;
    let rms_z_col = features::feature_names()
        .iter()
        .position(|n| n == "audio0_rms_z")
        .unwrap();
    let rms_rank_col = features::feature_names()
        .iter()
        .position(|n| n == "audio0_rms_rank")
        .unwrap();
    assert!(
        built.value(last_seg, rms_z_col) <= 0.0,
        "無フレームセグメントが爆音扱いになってはいけない: z={}",
        built.value(last_seg, rms_z_col)
    );
    assert!(
        built.value(last_seg, rms_rank_col) < 0.25,
        "無フレームセグメントの音量順位が高すぎる: rank={}",
        built.value(last_seg, rms_rank_col)
    );
}

#[test]
fn 文脈特徴のdelta列が独立正規化され中央値が0付近になる() {
    let sample = synthetic::create(1, 9002, 60.0, false).pop().unwrap();
    let built = features::build(&sample.signals);
    let delta_col = features::feature_names()
        .iter()
        .position(|n| n == "video_rate_rank_delta")
        .unwrap();
    let values: Vec<f64> = (0..built.segment_count())
        .map(|row| f64::from(built.value(row, delta_col)))
        .collect();
    let med = cliptrim_core::learning::robust_scale::median(&values);
    assert!(
        med.abs() < 1e-4,
        "delta 列は独立正規化されるため中央値が 0 付近になる: median={med}"
    );
}

#[test]
fn copy_end_offsetsが末尾オフセットを正しく写す() {
    let input = make_input(2, 9003);
    let prepared = trainer::prepare(&input);
    let copied = cliptrim_core::learning::evaluation::copy_end_offsets(&prepared[0], &prepared[1]);
    assert!(
        !copied.is_empty(),
        "start/end 逆転が解消され末尾オフセットを写せる"
    );
    for range in &copied {
        assert!(range.end_pts_exclusive > range.start_pts);
    }
}

#[test]
fn 循環参照を含む壊れた木モデルは無効として弾かれる() {
    let nodes = vec![
        cliptrim_core::learning::TreeSplit {
            feature: 0,
            threshold: 0.0,
            left: 1,
            right: 1,
            value: 0.0,
        },
        cliptrim_core::learning::TreeSplit {
            feature: 0,
            threshold: 0.0,
            left: 0,
            right: 0,
            value: 0.0,
        },
    ];
    let col = features::feature_count() + 1;
    let restored = cliptrim_core::learning::models::BoostedTrees::from_parts(
        features::FEATURE_SET_VERSION,
        col,
        0.0,
        0.05,
        vec![0.0; col],
        vec![1.0; col],
        &nodes,
        &[0],
        &[0.05],
    );
    assert!(restored.is_none(), "循環参照のある木は復元を拒否する");
}

#[test]
fn position_priorは学習対象外をヒストグラムに含めない() {
    let samples = synthetic::create(4, 9004, 30.0, false);
    let mut examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    // 全件を除外した状態で train しても、分布は空（0.5 一様）のままでなければならない。
    for e in &mut examples {
        e.excluded_from_training = true;
    }
    let prior = cliptrim_core::learning::models::PositionPrior::train(&examples, &signals);
    assert_eq!(0, prior.example_count());
    let scores = prior.scores(&signals[0].grid, signals[0].header.seconds_per_tick(), None);
    assert!(scores.iter().all(|&p| (p - 0.5).abs() < 1e-9));
}

#[test]
fn 提案0件の見逃し録画は無修正に数えない() {
    let mut sample = synthetic::create(1, 9005, 20.0, false).pop().unwrap();
    sample
        .example
        .commits
        .push(cliptrim_core::learning::LearningCommit {
            plan_id: "plan-miss".to_string(),
            committed_at: now(),
            suggestion: Some(cliptrim_core::learning::LearningSuggestion {
                model_id: "model-1".to_string(),
                level: "Suggest".to_string(),
                ranges: Vec::new(),
            }),
            outcomes: Vec::new(),
            manual_added: 1,
        });
    let summary = cliptrim_core::learning::summarize_recent_outcomes(
        &[sample.example],
        cliptrim_core::learning::RECENT_WINDOW,
    );
    assert_eq!(1, summary.recording_count);
    assert_eq!(0, summary.unchanged_count);
    assert_eq!(1, summary.manual_added);
}
