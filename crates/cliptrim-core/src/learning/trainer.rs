//! 学習一式（docs/auto-cut-learning-plan.md §5.5）。特徴量 → 層 A/B → 復号パラメーターの
//! 格子探索 → 評価。
//!
//! **ファイル IO を持たない。** 入力は学習例と基礎信号のリストだけ、出力は `TrainedModel` だけ。
//! 保存はストア層が行う。core は IO を持たない方針を守る。
//!
//! **決定的。** 乱数を使わず、同じデータなら同じモデルになる（計画書 §5.5）。分割は必ず録画単位
//! （leave-one-recording-out。同一 SHA の重複は同じ側）。
//!
//! **チャンピオン/チャレンジャー。** 新モデルの CV クリップ再現率が現行モデルを同じ分割で
//! `REJECTION_MARGIN` 以上下回ったら `TrainingResult::accepted` を false にする
//! （呼び出し側は現行モデルを据え置く）。
//!
//! 交差検証は「折ごとに 1 回だけ学習」し、その out-of-fold 確率を使って復号パラメーターを
//! 格子探索する。パラメーターごとに学習し直すと現在の規模（30 本 × 172 セグメント）では
//! 現実的でないため。
//!
//! C# `ClipTrim.Core.Learning.Trainer`。C# 側は `Parallel.For` で折を並列に回すが、
//! 各折が書き込むのは自身の確率列だけなので、直列に回しても結果は同じ（完全決定性）。
//! Rust 版も折を並列に回せる。各折は独立に計算して固定順で併合するため、逐次と bit 一致する。

use super::base_signals::BaseSignals;
use super::datetime::DateTimeOffset;
use super::decoder::{self, DecoderParameters, decoder_parameter_grid};
use super::evaluation::{self, EvaluationAccumulator, EvaluationMetrics};
use super::examples::LearningExample;
use super::features::{self, RecordingFeatures};
use super::models::{
    BoostedTrees, LogisticModel, PositionAnchor, PositionPrior, SegmentMatrix, SegmentScorer,
};
use super::models::{logistic, trees};
use super::trained_model::{TrainedModel, TrainedModelKind};
use super::weighting::SegmentWeighting;

/// 乱数の固定 seed（将来乱数を使う場合のため。現在は未使用）。
pub const RANDOM_SEED: i32 = 20261112;

/// 現行モデルを差し替えない余裕（計画書 §5.5 の 0.02）。
pub const REJECTION_MARGIN: f64 = 0.02;

/// 学習に必要な最低録画本数（層 B-1 の `logistic::MINIMUM_EXAMPLES` と同じ）。
/// これ未満では層 B を学習せず、層 A だけになる。CLI の「あと何本必要か」に使う。
pub const MINIMUM_RECORDINGS_FOR_TRAINING: usize = logistic::MINIMUM_EXAMPLES;

/// 学習の調整値（既定は本番向け。テストでは木の本数を絞って速くできる）。
#[derive(Debug, Clone)]
pub struct TrainerOptions {
    /// ブースティングの最大本数。
    pub maximum_trees: usize,
    /// ブースティングの学習率。
    pub learning_rate: f64,
    /// 復号パラメーターの格子。None なら形状から既定の格子を作る。
    pub decoder_grid: Option<Vec<DecoderParameters>>,
    /// 層 B-2 を試すか。
    pub enable_boosted_trees: bool,
    /// 録画単位の交差検証を並列実行するか。各折は独立なので結果は逐次と一致する。
    pub parallelize_cross_validation: bool,
}

impl Default for TrainerOptions {
    /// 本番の既定値。
    fn default() -> Self {
        Self {
            maximum_trees: trees::MAXIMUM_TREES,
            learning_rate: trees::DEFAULT_LEARNING_RATE,
            decoder_grid: None,
            enable_boosted_trees: true,
            parallelize_cross_validation: true,
        }
    }
}

/// 学習の結果。
#[derive(Debug)]
pub struct TrainingResult {
    /// 採用したモデル（`decoder` と `metrics` 確定済み）。
    pub model: TrainedModel,
    /// 現行モデルより悪くないので採用してよいか。
    pub accepted: bool,
    /// 採用・不採用の理由（ログと学習パネル用）。
    pub reason: String,
    /// 素朴な基準（層 A のみ）の成績。
    pub baselines: EvaluationMetrics,
    /// 候補ごとの成績（層 A / 層 B-1 / 層 B-2）。採用した 1 本だけでなく全部返す。
    pub candidates: Vec<TrainerCandidate>,
}

/// 候補モデル 1 本の成績（docs/auto-cut-learning-plan.md §8 の比較表に出す）。
#[derive(Debug)]
pub struct TrainerCandidate {
    /// モデルの種類。
    pub kind: TrainedModelKind,
    /// 録画単位 CV の指標。
    pub metrics: EvaluationMetrics,
    /// CV で選ばれた復号パラメーター。
    pub decoder: DecoderParameters,
    /// この候補が採用されたか。
    pub selected: bool,
}

impl TrainerCandidate {
    /// 表示用の名前（`TrainedModel::kind_name` と同じ表記）。
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            TrainedModelKind::PositionPrior => "層A（位置の癖）",
            TrainedModelKind::Logistic => "層B-1（ロジスティック回帰）",
            TrainedModelKind::BoostedTrees => "層B-2（勾配ブースティング木）",
        }
    }
}

/// 学習に使う 1 録画分。除外済み・学習不能は落としてある（`prepare` が作る）。
#[derive(Debug, Clone)]
pub struct PreparedRecording {
    pub example: LearningExample,
    pub signals: BaseSignals,
    pub time: DateTimeOffset,
}

/// 学習の入力（学習例と基礎信号の対）。
#[derive(Debug, Clone)]
pub struct TrainingInput {
    /// 学習例。
    pub examples: Vec<LearningExample>,
    /// 同じ並びの基礎信号。
    pub signals: Vec<BaseSignals>,
    /// 録画した時刻（新しさの重みに使う。同じ並び）。
    pub recording_times: Vec<DateTimeOffset>,
}

impl TrainingInput {
    /// 学習例と基礎信号から作る（録画時刻は `example.updated_at` で代用）。
    pub fn from(examples: Vec<LearningExample>, signals: Vec<BaseSignals>) -> Self {
        let count = examples.len().min(signals.len());
        let recording_times = examples[..count].iter().map(|e| e.updated_at).collect();
        Self {
            examples,
            signals,
            recording_times,
        }
    }
}

/// 録画単位の fold 評価（成績と選んだ復号パラメーター）。
#[derive(Debug)]
pub struct ModelEvaluation {
    pub metrics: EvaluationMetrics,
    pub decoder: DecoderParameters,
}

/// 学習する。`current_model` を渡すとチャンピオン/チャレンジャーで採否を決める。
///
/// - `input`: 学習例と基礎信号。
/// - `current_model`: 現行モデル。無ければ None。
/// - `now`: 作成時刻（モデル ID と `created_at` に使う）。
/// - `options`: 調整値。None なら既定。
pub fn train(
    input: &TrainingInput,
    current_model: Option<&TrainedModel>,
    now: DateTimeOffset,
    options: Option<&TrainerOptions>,
) -> Option<TrainingResult> {
    let default_options;
    let settings = match options {
        Some(value) => value,
        None => {
            default_options = TrainerOptions::default();
            &default_options
        }
    };

    let prepared = prepare(input);
    if prepared.is_empty() {
        return None;
    }

    let created_at = now;
    let model_id = format!("model-{}", created_at.format_compact_local());

    // ---- 特徴量（録画ごとに 1 回だけ作る）----
    let features: Vec<RecordingFeatures> = prepared
        .iter()
        .map(|item| features::build(&item.signals))
        .collect();

    // ---- 層 A（末尾基準と先頭基準を CV で比べて選ぶ）----
    let anchor = choose_anchor(&prepared, &features);
    let examples: Vec<&LearningExample> = prepared.iter().map(|i| &i.example).collect();
    let signals: Vec<&BaseSignals> = prepared.iter().map(|i| &i.signals).collect();
    let prior = PositionPrior::train_refs(&examples, &signals).with_preferred_anchor(anchor);

    let baseline = evaluate_baselines(&prepared, &features, anchor);

    // ---- 復号パラメーターの格子（形状から既定を作る）----
    let default_grid;
    let candidates: &[DecoderParameters] = match &settings.decoder_grid {
        Some(grid) => grid,
        None => {
            default_grid = default_decoder_grid(prior.shape());
            &default_grid
        }
    };

    // ラベルは fold やモデル種別に依らないので、学習全体で 1 回だけ作る。
    let labels = build_labels(&prepared);

    // ---- 候補モデルを録画単位の CV で比べる ----
    let mut evaluated: Vec<(TrainedModelKind, ModelEvaluation)> = Vec::new();

    evaluated.push((
        TrainedModelKind::PositionPrior,
        evaluate_kind(
            TrainedModelKind::PositionPrior,
            &prepared,
            &features,
            &labels,
            anchor,
            candidates,
            settings.parallelize_cross_validation,
        ),
    ));

    let matrices = build_matrices(&prepared, &features, anchor);
    let label_refs: Vec<&Vec<bool>> = labels.iter().collect();
    let weights = build_weights(&prepared, None, &label_refs);

    let mut logistic: Option<LogisticModel> = None;
    let mut trees_model: Option<BoostedTrees> = None;
    if matrices.len() >= logistic::MINIMUM_EXAMPLES {
        logistic = LogisticModel::train(&matrices, &labels, &weights, logistic::DEFAULT_L2);
        if logistic.is_some() {
            let evaluation = evaluate_kind(
                TrainedModelKind::Logistic,
                &prepared,
                &features,
                &labels,
                anchor,
                candidates,
                settings.parallelize_cross_validation,
            );
            // 有効な折が 0 件の空評価は採用候補に混ぜない。
            if evaluation.metrics.recording_count > 0 {
                evaluated.push((TrainedModelKind::Logistic, evaluation));
            }
        }
    }

    if settings.enable_boosted_trees && matrices.len() >= trees::MINIMUM_EXAMPLES {
        trees_model = BoostedTrees::train(
            &matrices,
            &labels,
            &weights,
            settings.learning_rate,
            settings.maximum_trees,
            trees::MAXIMUM_DEPTH,
        );
        if trees_model.is_some() {
            let evaluation = evaluate_kind(
                TrainedModelKind::BoostedTrees,
                &prepared,
                &features,
                &labels,
                anchor,
                candidates,
                settings.parallelize_cross_validation,
            );
            if evaluation.metrics.recording_count > 0 {
                evaluated.push((TrainedModelKind::BoostedTrees, evaluation));
            }
        }
    }

    // ---- 選ぶ: 素朴な基準を上回る最も良いモデル ----
    let mut best_index = 0usize;
    for (i, candidate) in evaluated.iter().enumerate().skip(1) {
        if is_better(&candidate.1.metrics, &evaluated[best_index].1.metrics) {
            best_index = i;
        }
    }
    let mut best = &evaluated[best_index];

    // 層 B が「層 A のみ」の成績を下回るなら層 A を採用する（計画書 §5.6）。
    let position_only = &evaluated[0];
    if best.0 != TrainedModelKind::PositionPrior
        && best.1.metrics.clip_recall < position_only.1.metrics.clip_recall - 1e-9
    {
        best = position_only;
    }

    let mut model = build_model(
        &model_id,
        created_at,
        best.0,
        &best.1,
        &prior,
        anchor,
        &prepared,
        logistic.as_ref(),
        trees_model.as_ref(),
    );
    // 素朴な基準（層 A のみを fold ごとに学習し直したもの）も一緒に残す。
    model.baseline_metrics = baseline;
    model.reasons = prior.reasons(Some(anchor));
    model.metrics = best.1.metrics;
    model.decoder = best.1.decoder;

    // 現行モデルが無効・旧スキーマなら推論に使えない（to_scorer が None を返す）ので、
    // チャンピオンとして比較しない。無いものとして扱い、新しい有効モデルを必ず採用する。
    let champion = match current_model {
        Some(model)
            if model.feature_schema_version == features::FEATURE_SET_VERSION
                && model.is_valid() =>
        {
            Some(model)
        }
        _ => None,
    };
    let accepted = champion.is_none() || !is_worse(&best.1.metrics, &champion.unwrap().metrics);
    let reason = if accepted {
        format!(
            "採用: {}（CV クリップ再現率 {:.0}%）",
            model.kind_name(),
            best.1.metrics.clip_recall * 100.0
        )
    } else {
        format!(
            "据え置き: 現行モデルより再現率が {:.0}% 以上低い",
            REJECTION_MARGIN * 100.0
        )
    };

    // 候補ごとの成績も返す（CLI の比較表と学習パネルの「なぜこのモデルか」に使う）。
    let candidate_results = evaluated
        .iter()
        .map(|candidate| TrainerCandidate {
            kind: candidate.0,
            metrics: candidate.1.metrics,
            decoder: candidate.1.decoder,
            selected: candidate.0 == model.kind,
        })
        .collect();

    Some(TrainingResult {
        model,
        accepted,
        reason,
        baselines: baseline,
        candidates: candidate_results,
    })
}

/// 新モデルの成績が現行を `REJECTION_MARGIN` 以上下回るか（同じ分割で比較する前提）。
pub fn is_worse(challenger: &EvaluationMetrics, champion: &EvaluationMetrics) -> bool {
    challenger.clip_recall < champion.clip_recall - REJECTION_MARGIN
}

/// 学習例から、学習に使えるものだけを取り出して並べる。
pub fn prepare(input: &TrainingInput) -> Vec<PreparedRecording> {
    let count = input
        .examples
        .len()
        .min(input.signals.len())
        .min(input.recording_times.len());
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        let example = &input.examples[i];
        let signals = &input.signals[i];
        if !example.is_trainable() {
            continue;
        }
        if signals.grid.is_empty() {
            continue;
        }
        // 特徴は基礎信号から常に現在の FEATURE_SET_VERSION で作り直せるので、
        // 記録時のスキーマ版が現行以下（1 以上）なら学習に使う。未来の不明な版は除外する。
        if !(1..=features::FEATURE_SET_VERSION).contains(&example.feature_schema_version) {
            continue;
        }
        result.push(PreparedRecording {
            example: example.clone(),
            signals: signals.clone(),
            time: input.recording_times[i],
        });
    }

    result
}

/// 録画単位の交差検証で層 A の基準（末尾／先頭）を選ぶ。
pub fn choose_anchor(
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
) -> PositionAnchor {
    let count = prepared.len().min(features.len());
    let mut from_end = 0.0;
    let mut from_start = 0.0;

    for fold in 0..count {
        let training = training_indices(count, fold);
        if training.is_empty() {
            continue;
        }

        let prior = train_prior(prepared, &training, PositionAnchor::FromEnd);
        if prior.is_insufficient() {
            continue;
        }

        let seconds_per_tick = seconds_per_tick(&features[fold]);
        let grid = &features[fold].context.grid;
        let actual = prepared[fold].example.kept_ranges.clone();
        let parameters = DecoderParameters {
            minimum_length_seconds: prior.shape().minimum_length_noise_guard_seconds(),
            maximum_clip_count: if prior.shape().maximum_clip_count() > 0 {
                prior.shape().maximum_clip_count() + 1
            } else {
                0
            },
            ..DecoderParameters::default()
        };

        for anchor in [PositionAnchor::FromEnd, PositionAnchor::FromStart] {
            let scores = scale_to_unit(&prior.scores(grid, seconds_per_tick, Some(anchor)));
            let predicted = decoder::decode_ranges(&features[fold], &scores, &parameters);
            let recall = evaluation::evaluate(grid, &actual, &predicted).clip_recall;
            if anchor == PositionAnchor::FromEnd {
                from_end += recall;
            } else {
                from_start += recall;
            }
        }
    }

    PositionPrior::better_anchor(from_end, from_start)
}

/// 素朴な基準（層 A のみを fold ごとに学習し直す）の成績。
pub fn evaluate_baselines(
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    anchor: PositionAnchor,
) -> EvaluationMetrics {
    let count = prepared.len().min(features.len());
    // 中央値や秒の被覆率は録画ごとの平均では出せないので、集計器に溜めて最後に 1 度だけ指標化する
    // （docs/auto-cut-learning-plan.md §5.6）。
    let mut total = EvaluationAccumulator::new();

    for fold in 0..count {
        let training = training_indices(count, fold);
        if training.is_empty() {
            continue;
        }

        let prior = train_prior(prepared, &training, anchor);
        let seconds_per_tick = seconds_per_tick(&features[fold]);
        let grid = &features[fold].context.grid;
        let actual = prepared[fold].example.kept_ranges.clone();
        let parameters = DecoderParameters {
            minimum_length_seconds: prior.shape().minimum_length_noise_guard_seconds(),
            maximum_clip_count: if prior.shape().maximum_clip_count() > 0 {
                prior.shape().maximum_clip_count() + 1
            } else {
                0
            },
            ..DecoderParameters::default()
        };

        let predicted = decoder::decode_ranges(
            &features[fold],
            &scale_to_unit(&prior.scores(grid, seconds_per_tick, Some(anchor))),
            &parameters,
        );
        total.add(grid, &actual, &predicted);
    }

    total.to_metrics()
}

/// 復号パラメーターの既定の格子（過去クリップの形から作る）。
///
/// 最短長には 5 パーセンタイルではなく `minimum_length_noise_guard_seconds` を使う。
/// 5 パーセンタイルをそのまま下限にすると、予測がわずかに短いだけで実クリップを
/// 丸ごと捨ててしまう（実測で再現率 0.915 → 0.366）。
pub fn default_decoder_grid(shape: &super::models::ClipShapeStatistics) -> Vec<DecoderParameters> {
    let minimum_length = if shape.is_empty() {
        0.0
    } else {
        shape.minimum_length_noise_guard_seconds()
    };
    let maximum_clips = if shape.maximum_clip_count() > 0 {
        shape.maximum_clip_count() + 1
    } else {
        0
    };
    let merge_gap = if shape.is_empty() {
        0.0
    } else {
        minimum_length / 2.0
    };
    decoder_parameter_grid(minimum_length, maximum_clips, merge_gap)
}

// ---- 内部 ----

/// 1 種類のモデルを録画単位の交差検証で評価する。折ごとに 1 回だけ学習し、
/// out-of-fold の確率列に対して復号パラメーターの格子探索を行う。
fn evaluate_kind(
    kind: TrainedModelKind,
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    anchor: PositionAnchor,
    candidates: &[DecoderParameters],
    parallelize: bool,
) -> ModelEvaluation {
    let count = prepared.len().min(features.len());
    let out_of_fold = fit_out_of_fold(kind, prepared, features, labels, anchor, count, parallelize);
    let scaled_out_of_fold: Vec<Option<Vec<f64>>> = out_of_fold
        .iter()
        .map(|probabilities| probabilities.as_ref().map(|values| scale_to_unit(values)))
        .collect();

    let mut best = EvaluationMetrics::empty();
    let mut best_parameters = candidates.first().copied().unwrap_or_default();
    let mut best_f2 = f64::NEG_INFINITY;
    let mut best_recall = f64::NEG_INFINITY;

    for parameters in candidates {
        let mut total = EvaluationAccumulator::new();
        let mut folds = 0;

        for fold in 0..count {
            let Some(probabilities) = &scaled_out_of_fold[fold] else {
                continue;
            };

            let grid = &features[fold].context.grid;
            let actual = &prepared[fold].example.kept_ranges;
            let predicted = decoder::decode_ranges(&features[fold], probabilities, parameters);
            total.add(grid, actual, &predicted);
            folds += 1;
        }

        if folds == 0 {
            continue;
        }
        let metrics = total.to_metrics();
        let f2 = metrics.f2;
        if f2 > best_f2 + 1e-12
            || ((f2 - best_f2).abs() <= 1e-12 && metrics.clip_recall > best_recall)
        {
            best_f2 = f2;
            best_recall = metrics.clip_recall;
            best = metrics;
            best_parameters = *parameters;
        }
    }

    ModelEvaluation {
        metrics: best,
        decoder: best_parameters,
    }
}

fn fit_out_of_fold(
    kind: TrainedModelKind,
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    anchor: PositionAnchor,
    count: usize,
    parallelize: bool,
) -> Vec<Option<Vec<f64>>> {
    let workers = if parallelize {
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .min(count)
    } else {
        1
    };

    if workers <= 1 {
        let mut out_of_fold = vec![None; count];
        let mut scratch = FlatTrainingData::new();
        for fold in 0..count {
            let training = training_indices(count, fold);
            if training.is_empty() {
                continue;
            }
            out_of_fold[fold] = fit_and_score(
                kind,
                &training,
                prepared,
                features,
                labels,
                fold,
                anchor,
                &mut scratch,
            );
        }
        return out_of_fold;
    }

    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let next = &next;
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                let mut scratch = FlatTrainingData::new();
                loop {
                    let fold = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if fold >= count {
                        break;
                    }
                    let training = training_indices(count, fold);
                    let value = if training.is_empty() {
                        None
                    } else {
                        fit_and_score(
                            kind,
                            &training,
                            prepared,
                            features,
                            labels,
                            fold,
                            anchor,
                            &mut scratch,
                        )
                    };
                    local.push((fold, value));
                }
                local
            }));
        }

        let mut out_of_fold = vec![None; count];
        for handle in handles {
            for (fold, value) in handle.join().expect("交差検証の worker が panic") {
                out_of_fold[fold] = value;
            }
        }
        out_of_fold
    })
}

/// 学習側の添字だけでモデルを当て直し、評価側の確率列を返す（評価側の情報は使わない）。
fn fit_and_score(
    kind: TrainedModelKind,
    training_indices: &[usize],
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    evaluation_index: usize,
    anchor: PositionAnchor,
    scratch: &mut FlatTrainingData,
) -> Option<Vec<f64>> {
    if training_indices.is_empty() {
        return None;
    }

    let evaluation_features = &features[evaluation_index];
    let tick_seconds = seconds_per_tick(evaluation_features);
    let local_prior = train_prior(prepared, training_indices, anchor);

    if kind == TrainedModelKind::PositionPrior {
        return Some(local_prior.scores(
            &evaluation_features.context.grid,
            tick_seconds,
            Some(anchor),
        ));
    }

    let labels: Vec<&Vec<bool>> = training_indices
        .iter()
        .map(|&index| &labels[index])
        .collect();
    let weights = build_weights(prepared, Some(training_indices), &labels);
    fill_flat_training_rows(
        training_indices,
        features,
        &local_prior,
        anchor,
        &labels,
        &weights,
        scratch,
    );
    // LOO-CV の各折は全体より 1 本少ない。この evaluate_kind は全体が MinimumExamples 以上の
    // ときだけ走るので、折側の下限を 1 本緩めて全折を評価する（ちょうど下限の本数でも
    // 空評価にならないようにする）。
    match kind {
        TrainedModelKind::Logistic => LogisticModel::train_flat(
            &mut scratch.design,
            &scratch.targets,
            &scratch.row_weights,
            logistic::DEFAULT_L2,
            logistic::MINIMUM_EXAMPLES - 1,
            training_indices.len(),
        )
        .map(|model| {
            model.score(&SegmentMatrix::create(
                evaluation_features,
                Some(&PositionPrior::to_log_odds(&local_prior.scores(
                    &evaluation_features.context.grid,
                    tick_seconds,
                    Some(anchor),
                ))),
            ))
        }),
        TrainedModelKind::BoostedTrees => BoostedTrees::train_flat(
            &mut scratch.design,
            &scratch.targets,
            &scratch.row_weights,
            &mut scratch.bins,
            trees::DEFAULT_LEARNING_RATE,
            trees::MAXIMUM_TREES,
            trees::MAXIMUM_DEPTH,
            trees::MINIMUM_EXAMPLES - 1,
            training_indices.len(),
        )
        .map(|model| {
            model.score(&SegmentMatrix::create(
                evaluation_features,
                Some(&PositionPrior::to_log_odds(&local_prior.scores(
                    &evaluation_features.context.grid,
                    tick_seconds,
                    Some(anchor),
                ))),
            ))
        }),
        TrainedModelKind::PositionPrior => None,
    }
}

struct FlatTrainingData {
    design: Vec<f64>,
    targets: Vec<f64>,
    row_weights: Vec<f64>,
    bins: Vec<i32>,
}

impl FlatTrainingData {
    fn new() -> Self {
        Self {
            design: Vec::new(),
            targets: Vec::new(),
            row_weights: Vec::new(),
            bins: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.design.clear();
        self.targets.clear();
        self.row_weights.clear();
    }
}

fn fill_flat_training_rows(
    training_indices: &[usize],
    features: &[RecordingFeatures],
    prior: &PositionPrior,
    anchor: PositionAnchor,
    labels: &[&Vec<bool>],
    weights: &[Vec<f64>],
    flat: &mut FlatTrainingData,
) {
    let dimension = super::features::feature_count() + 1;
    let mut row_capacity = 0usize;
    for (position, &index) in training_indices.iter().enumerate() {
        row_capacity += features[index]
            .segment_count()
            .min(labels[position].len())
            .min(weights[position].len());
    }

    flat.clear();
    let design_len = row_capacity * dimension;
    if flat.design.capacity() < design_len {
        flat.design.reserve(design_len - flat.design.capacity());
    }
    if flat.targets.capacity() < row_capacity {
        flat.targets.reserve(row_capacity - flat.targets.capacity());
    }
    if flat.row_weights.capacity() < row_capacity {
        flat.row_weights
            .reserve(row_capacity - flat.row_weights.capacity());
    }
    let design = &mut flat.design;
    let targets = &mut flat.targets;
    let row_weights = &mut flat.row_weights;
    for (position, &index) in training_indices.iter().enumerate() {
        let feature = &features[index];
        let prior_log_odds = PositionPrior::to_log_odds(&prior.scores(
            &feature.context.grid,
            seconds_per_tick(feature),
            Some(anchor),
        ));
        let count = feature
            .segment_count()
            .min(labels[position].len())
            .min(weights[position].len());

        for row in 0..count {
            let weight = weights[position][row];
            if !(weight > 0.0) {
                continue;
            }

            let start = design.len();
            design.resize(start + dimension, 0.0);
            for (i, &value) in feature.row(row).iter().enumerate() {
                design[start + i] = f64::from(value);
            }
            let mut log_odds = prior_log_odds.get(row).copied().unwrap_or(0.0);
            if log_odds.is_nan() || log_odds.is_infinite() {
                log_odds = 0.0;
            }
            design[start + dimension - 1] = log_odds;

            targets.push(if labels[position][row] { 1.0 } else { 0.0 });
            row_weights.push(weight);
        }
    }
}

/// 録画ごとの入力行列を作る（層 A は学習済みの prior を使う）。
fn build_matrices<'a>(
    prepared: &[PreparedRecording],
    features: &'a [RecordingFeatures],
    anchor: PositionAnchor,
) -> Vec<SegmentMatrix<'a>> {
    let mut matrices = Vec::with_capacity(prepared.len());
    let all: Vec<usize> = (0..prepared.len()).collect();
    let prior = train_prior(prepared, &all, anchor);
    for feature in features {
        // 層 A の列は「対数オッズ」で渡す（SegmentMatrix の契約）。
        matrices.push(SegmentMatrix::create(
            feature,
            Some(&PositionPrior::to_log_odds(&prior.scores(
                &feature.context.grid,
                seconds_per_tick(feature),
                Some(anchor),
            ))),
        ));
    }

    matrices
}

fn build_labels(prepared: &[PreparedRecording]) -> Vec<Vec<bool>> {
    prepared.iter().map(keep_mask).collect()
}

/// セグメントごとの重み。録画 1 本の合計 = 1 × 新しさ × クラス重み。
///
/// `indices` が Some ならその部分集合だけ（交差検証の学習側）。
/// C# と同じく新しさは 2 度掛けされる（`SegmentWeighting::build` 内部のリスト位置による
/// 重みと、時刻順位による重み）。
fn build_weights(
    prepared: &[PreparedRecording],
    indices: Option<&[usize]>,
    local_labels: &[&Vec<bool>],
) -> Vec<Vec<f64>> {
    let targets: Vec<usize> = match indices {
        Some(list) => list.to_vec(),
        None => (0..prepared.len()).collect(),
    };

    // 新しい順の順位（0 が最新）。同時刻は元の並び順で決める（決定的）。
    let mut order = targets.clone();
    order.sort_by(|&a, &b| prepared[b].time.cmp(&prepared[a].time).then(a.cmp(&b)));
    let mut rank: std::collections::HashMap<usize, usize> =
        std::collections::HashMap::with_capacity(targets.len());
    for (position, &index) in order.iter().enumerate() {
        rank.insert(index, position);
    }

    let weighting = SegmentWeighting::default();
    let mut result = Vec::with_capacity(targets.len());
    for (position, &index) in targets.iter().enumerate() {
        let mut weights =
            weighting.build_recording(local_labels[position], position, targets.len());
        let newness = weighting.newness_weight(rank[&index], targets.len());
        if (newness - 1.0).abs() > 1e-12 {
            for w in weights.iter_mut() {
                *w *= newness;
            }
        }

        result.push(weights);
    }

    result
}

fn train_prior(
    prepared: &[PreparedRecording],
    indices: &[usize],
    anchor: PositionAnchor,
) -> PositionPrior {
    let mut examples = Vec::with_capacity(indices.len());
    let mut signals = Vec::with_capacity(indices.len());
    for &index in indices {
        examples.push(&prepared[index].example);
        signals.push(&prepared[index].signals);
    }

    PositionPrior::train_refs(&examples, &signals).with_preferred_anchor(anchor)
}

fn training_indices(count: usize, fold: usize) -> Vec<usize> {
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        if i != fold {
            indices.push(i);
        }
    }

    indices
}

fn keep_mask(recording: &PreparedRecording) -> Vec<bool> {
    let ranges: Vec<(i64, i64)> = recording
        .example
        .kept_ranges
        .iter()
        .map(|range| (range.start_pts, range.end_pts))
        .collect();
    recording.signals.grid.build_keep_mask(&ranges)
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

fn scale_to_unit(values: &[f64]) -> Vec<f64> {
    values
        .iter()
        .map(|&v| {
            let mut value = v;
            if value.is_nan() || value.is_infinite() {
                value = 0.5;
            }
            value.clamp(0.0, 1.0)
        })
        .collect()
}

fn is_better(candidate: &EvaluationMetrics, current: &EvaluationMetrics) -> bool {
    if candidate.clip_recall > current.clip_recall + 1e-9 {
        return true;
    }
    (candidate.clip_recall - current.clip_recall).abs() <= 1e-9 && candidate.f2 > current.f2 + 1e-9
}

#[allow(clippy::too_many_arguments)]
fn build_model(
    model_id: &str,
    created_at: DateTimeOffset,
    kind: TrainedModelKind,
    evaluation: &ModelEvaluation,
    prior: &PositionPrior,
    anchor: PositionAnchor,
    prepared: &[PreparedRecording],
    logistic_model: Option<&LogisticModel>,
    trees_model: Option<&BoostedTrees>,
) -> TrainedModel {
    let mut model = TrainedModel {
        model_id: model_id.to_string(),
        created_at,
        kind,
        feature_schema_version: features::FEATURE_SET_VERSION,
        column_count: features::feature_count() + 1,
        anchor,
        example_count: prepared.len(),
        source_sha256: prepared
            .iter()
            .map(|item| item.example.source_sha256.clone())
            .collect(),
        mean: Vec::new(),
        scale: Vec::new(),
        weights: Vec::new(),
        initial_logit: 0.0,
        learning_rate: 0.0,
        nodes: Vec::new(),
        tree_roots: Vec::new(),
        tree_weights: Vec::new(),
        decoder: evaluation.decoder,
        metrics: evaluation.metrics,
        baseline_metrics: EvaluationMetrics::empty(),
        reasons: prior.reasons(Some(anchor)),
    };

    match (kind, logistic_model, trees_model) {
        (TrainedModelKind::Logistic, Some(model_ref), _) => {
            model.mean = model_ref.mean().to_vec();
            model.scale = model_ref.scale().to_vec();
            model.weights = model_ref.weights().to_vec();
        }
        (TrainedModelKind::BoostedTrees, _, Some(model_ref)) => {
            model.mean = model_ref.mean().to_vec();
            model.scale = model_ref.scale().to_vec();
            model.initial_logit = model_ref.initial_logit();
            model.learning_rate = model_ref.learning_rate();
            model.nodes = model_ref.to_nodes();
            model.tree_roots = model_ref.roots().to_vec();
            model.tree_weights = model_ref.weights().to_vec();
        }
        _ => {}
    }

    model
}
