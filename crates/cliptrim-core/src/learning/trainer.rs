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

pub use super::evaluation::PreparedRecording;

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
    /// 学習例と基礎信号から作る（録画時刻は `signals.header.captured_at` を優先し、
    /// 未設定のときだけ `example.updated_at` で代用する）。
    pub fn from(examples: Vec<LearningExample>, signals: Vec<BaseSignals>) -> Self {
        let count = examples.len().min(signals.len());
        let recording_times = (0..count)
            .map(|i| {
                let captured = signals[i].header.captured_at;
                if captured.utc_ticks() > 0 {
                    captured
                } else {
                    examples[i].updated_at
                }
            })
            .collect();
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
    pub calibration_a: f64,
    pub calibration_b: f64,
    optimal_trees: Option<usize>,
    out_of_fold: Vec<Option<Vec<f64>>>,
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
            default_grid = grid_for_limits(prior.decoder_limits());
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
            settings,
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
                settings,
            );
            // 有効な折が 0 件の空評価は採用候補に混ぜない。
            if evaluation.metrics.recording_count > 0 {
                evaluated.push((TrainedModelKind::Logistic, evaluation));
            }
        }
    }

    if settings.enable_boosted_trees && matrices.len() >= trees::MINIMUM_EXAMPLES {
        let evaluation = evaluate_kind(
            TrainedModelKind::BoostedTrees,
            &prepared,
            &features,
            &labels,
            anchor,
            candidates,
            settings,
        );
        if evaluation.metrics.recording_count > 0 {
            let target_trees = evaluation
                .optimal_trees
                .unwrap_or(settings.maximum_trees)
                .clamp(1, settings.maximum_trees);
            trees_model = BoostedTrees::train(
                &matrices,
                &labels,
                &weights,
                settings.learning_rate,
                target_trees,
                trees::MAXIMUM_DEPTH,
            );
            if trees_model.is_some() {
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
    // チャンピオン/チャレンジャー比較（計画書 §5.5・2026-12-30 監査 C2）。
    // 現行モデルの学習に含まれていない新規録画があるときは、現行モデルの実際の重みと
    // チャレンジャーの out-of-fold 予測を同じ新規録画集合（両者とも完全 out-of-sample）で
    // 比較する。新規録画が無いときだけ同一分割での種別成績比較にフォールバックする。
    let accepted = match champion {
        None => true,
        Some(champion_model) => {
            if let Some((challenger_oos, champion_oos)) =
                compare_on_unseen_recordings(champion_model, &best.1, &prepared, &features)
            {
                !is_worse(&challenger_oos, &champion_oos)
            } else {
                let same_split = evaluated
                    .iter()
                    .find(|(kind, _)| *kind == champion_model.kind)
                    .map(|(_, evaluation)| &evaluation.metrics);
                let reference = same_split.unwrap_or(&champion_model.metrics);
                !is_worse(&best.1.metrics, reference)
            }
        }
    };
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
/// 計画書 §5.5 は「0.02 以上下回ったら不採用」なので、ちょうど 0.02 でも不採用。
pub fn is_worse(challenger: &EvaluationMetrics, champion: &EvaluationMetrics) -> bool {
    champion.clip_recall - challenger.clip_recall >= REJECTION_MARGIN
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
/// 同一 SHA-256 の重複録画は必ず同じ側（評価側）にまとめる。
pub fn choose_anchor(
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
) -> PositionAnchor {
    let count = prepared.len().min(features.len());
    let groups = recording_groups(&prepared[..count]);
    let mut from_end = 0.0;
    let mut from_start = 0.0;

    for group in &groups {
        let training = training_indices_excluding(count, group);
        if training.is_empty() {
            continue;
        }

        let prior = train_prior(prepared, &training, PositionAnchor::FromEnd);
        if prior.is_insufficient() {
            continue;
        }

        let parameters = DecoderParameters {
            minimum_length_seconds: prior.length_guard(),
            maximum_clip_count: prior.clip_limit(),
            ..DecoderParameters::default()
        };

        for &fold in group {
            let seconds_per_tick = seconds_per_tick(&features[fold]);
            let grid = &features[fold].context.grid;
            let actual = &prepared[fold].example.kept_ranges;

            for anchor in [PositionAnchor::FromEnd, PositionAnchor::FromStart] {
                let scores = scale_to_unit(&prior.scores(grid, seconds_per_tick, Some(anchor)));
                let decoded = decoder::decode_ranges(&features[fold], &scores, &parameters);
                let predicted: Vec<_> = decoder::select_primary(&decoded).into_iter().collect();
                let recall = evaluation::evaluate(grid, actual, &predicted).clip_recall;
                if anchor == PositionAnchor::FromEnd {
                    from_end += recall;
                } else {
                    from_start += recall;
                }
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
    let groups = recording_groups(&prepared[..count]);
    // 中央値や秒の被覆率は録画ごとの平均では出せないので、集計器に溜めて最後に 1 度だけ指標化する
    // （docs/auto-cut-learning-plan.md §5.6）。
    let mut total = EvaluationAccumulator::new();

    for group in &groups {
        let training = training_indices_excluding(count, group);
        if training.is_empty() {
            continue;
        }

        let prior = train_prior(prepared, &training, anchor);
        let parameters = DecoderParameters {
            minimum_length_seconds: prior.length_guard(),
            maximum_clip_count: prior.clip_limit(),
            ..DecoderParameters::default()
        };

        for &fold in group {
            let seconds_per_tick = seconds_per_tick(&features[fold]);
            let grid = &features[fold].context.grid;
            let actual = &prepared[fold].example.kept_ranges;

            let decoded = decoder::decode_ranges(
                &features[fold],
                &scale_to_unit(&prior.scores(grid, seconds_per_tick, Some(anchor))),
                &parameters,
            );
            let predicted: Vec<_> = decoder::select_primary(&decoded).into_iter().collect();
            total.add(grid, actual, &predicted);
        }
    }

    total.to_metrics()
}

/// 二重（入れ子の）交差検証の結果（監査 learn#5）。
#[derive(Debug, Clone, Copy)]
pub struct NestedEvaluation {
    /// 外側の録画で測った成績。基準位置・長さ分布・モデル種・復号条件の選択に
    /// その録画を一切使っていない正直な値。
    pub metrics: EvaluationMetrics,
    /// 外側のグループ数（同一 SHA-256 の重複例は同じ側に入れる）。
    pub outer_groups: i32,
    /// 内側の学習ができて採点できた録画の数。
    pub trained_recordings: i32,
    /// 内側が学習できず、本番の代替動作（末尾 30 秒固定）で採点した録画の数。
    pub fallback_recordings: i32,
}

/// 未使用の録画でモデル選択後の成績を測る（監査 learn#5・計画書 §5.6）。
///
/// 従来の交差検証は、評価対象の正解が基準位置・長さ制約・復号条件の選択に
/// 参加していた（選択漏洩）。ここでは外側で録画を留保し、選択は内側の
/// 学習データだけで行う。内側では `train` をそのまま呼ぶので、モデル種や
/// 復号パラメーターの選び方は本番と同じ手順になる。
///
/// 内側が学習できない折は本番の代替動作（末尾 30 秒固定）で採点し、件数を
/// `fallback_recordings` に出す。重複例は同一 SHA-256 で必ず同じ側に入れる
/// （`evaluation::leave_one_recording_out`）。重いので評価コマンドから使う。
pub fn nested_evaluate(
    input: &TrainingInput,
    options: Option<&TrainerOptions>,
) -> NestedEvaluation {
    let prepared = prepare(input);
    let mut total = EvaluationAccumulator::new();
    let mut trained_recordings = 0i32;
    let mut fallback_recordings = 0i32;
    if prepared.len() < 2 {
        return NestedEvaluation {
            metrics: total.to_metrics(),
            outer_groups: 0,
            trained_recordings,
            fallback_recordings,
        };
    }

    let examples: Vec<LearningExample> = prepared.iter().map(|item| item.example.clone()).collect();
    let groups = evaluation::leave_one_recording_out(&examples);
    let outer_groups = groups.len() as i32;

    for group in &groups {
        let held_out: std::collections::HashSet<usize> = group.iter().copied().collect();
        let inner_indices: Vec<usize> = (0..prepared.len())
            .filter(|index| !held_out.contains(index))
            .collect();

        // 内側の選択は内側のデータだけで行う。本番の設定（木の本数・学習率など）は
        // 各折にもそのまま渡す（監査 learn#5）。
        let inner_result = if inner_indices.len() >= MINIMUM_RECORDINGS_FOR_TRAINING {
            let inner_input = TrainingInput {
                examples: inner_indices
                    .iter()
                    .map(|&index| prepared[index].example.clone())
                    .collect(),
                signals: inner_indices
                    .iter()
                    .map(|&index| prepared[index].signals.clone())
                    .collect(),
                recording_times: inner_indices
                    .iter()
                    .map(|&index| prepared[index].time)
                    .collect(),
            };
            train(&inner_input, None, prepared[0].time, options)
        } else {
            None
        };

        for &held in group {
            let recording = &prepared[held];
            let grid = &recording.signals.grid;
            let actual = recording.example.kept_ranges.clone();
            let predicted: Vec<_> = match &inner_result {
                Some(result) => {
                    trained_recordings += 1;
                    // 層 A はモデルに含まれないので、内側の学習例から組み直す
                    //（本番の世代整合と同じく、内側だけの分布にする）。
                    let inner_examples: Vec<&LearningExample> = inner_indices
                        .iter()
                        .map(|&index| &prepared[index].example)
                        .collect();
                    let inner_signals: Vec<&BaseSignals> = inner_indices
                        .iter()
                        .map(|&index| &prepared[index].signals)
                        .collect();
                    let prior = PositionPrior::train_refs(&inner_examples, &inner_signals)
                        .with_preferred_anchor(result.model.anchor);
                    let evaluation_features = features::build(&recording.signals);
                    let tick_seconds = seconds_per_tick(&evaluation_features);
                    let probabilities =
                        result
                            .model
                            .score(&evaluation_features, &prior, tick_seconds);
                    let scaled = scale_to_unit(&probabilities);
                    let decoded = decoder::decode_ranges(
                        &evaluation_features,
                        &scaled,
                        &result.model.decoder,
                    );
                    // 画面に出すのと同じ 1 件だけで採点する（監査 learn#1）。
                    decoder::select_primary(&decoded).into_iter().collect()
                }
                None => {
                    fallback_recordings += 1;
                    evaluation::fixed_tail_ranges(recording, 30.0)
                }
            };
            total.add(grid, &actual, &predicted);
        }
    }

    NestedEvaluation {
        metrics: total.to_metrics(),
        outer_groups,
        trained_recordings,
        fallback_recordings,
    }
}

/// 復号パラメーターの既定の格子（過去クリップの形から作る）。
///
/// 最短長には 5 パーセンタイルではなく `minimum_length_noise_guard_seconds` を使う。
/// 5 パーセンタイルをそのまま下限にすると、予測がわずかに短いだけで実クリップを
/// 丸ごと捨ててしまう（実測で再現率 0.915 → 0.366）。
pub fn default_decoder_grid(shape: &super::models::ClipShapeStatistics) -> Vec<DecoderParameters> {
    grid_for_limits(shape.decoder_limits())
}
fn grid_for_limits((minimum_length, maximum_clips): (f64, i32)) -> Vec<DecoderParameters> {
    decoder_parameter_grid(minimum_length, maximum_clips, minimum_length / 2.0)
}

// ---- 内部 ----

/// 1 種類のモデルを録画単位の交差検証で評価する。折ごとに 1 回だけ学習し、
/// out-of-fold の確率列に対して Platt 較正（層 B のみ）と復号パラメーターの格子探索を行う。
fn evaluate_kind(
    kind: TrainedModelKind,
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    anchor: PositionAnchor,
    candidates: &[DecoderParameters],
    settings: &TrainerOptions,
) -> ModelEvaluation {
    let count = prepared.len().min(features.len());
    let (out_of_fold, optimal_trees) = if kind == TrainedModelKind::BoostedTrees {
        fit_out_of_fold_trees(prepared, features, labels, anchor, count, settings)
    } else {
        (
            fit_out_of_fold(kind, prepared, features, labels, anchor, count, settings),
            None,
        )
    };
    let (calibration_a, calibration_b) = if kind == TrainedModelKind::PositionPrior {
        (1.0, 0.0)
    } else {
        fit_platt_scaling(&out_of_fold, labels)
    };
    let scaled_out_of_fold: Vec<Option<Vec<f64>>> = out_of_fold
        .iter()
        .map(|probabilities| {
            probabilities.as_ref().map(|values| {
                let calibrated =
                    TrainedModel::apply_calibration(values, calibration_a, calibration_b);
                scale_to_unit(&calibrated)
            })
        })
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
            let decoded = decoder::decode_ranges(&features[fold], probabilities, parameters);
            // 画面に出すのと同じ 1 件だけで採点する（監査 learn#1）。
            let predicted: Vec<_> = decoder::select_primary(&decoded).into_iter().collect();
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
        calibration_a,
        calibration_b,
        optimal_trees,
        out_of_fold: scaled_out_of_fold,
    }
}

/// 層 B-2 専用の LOO-CV。各折の out-of-fold 検証損失を木本数ごとに集計し、
/// 訓練損失ではなく OOF 検証損失が最小になる木本数を選んで過学習を抑える。
fn fit_out_of_fold_trees(
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    anchor: PositionAnchor,
    count: usize,
    settings: &TrainerOptions,
) -> (Vec<Option<Vec<f64>>>, Option<usize>) {
    let groups = recording_groups(&prepared[..count]);
    let group_count = groups.len();
    let workers = if settings.parallelize_cross_validation {
        std::thread::available_parallelism()
            .map(|c| c.get())
            .unwrap_or(1)
            .min(group_count)
    } else {
        1
    };

    type FoldTreeResult = (usize, Option<(BoostedTrees, PositionPrior)>);
    let fit_group = |group: &[usize], scratch: &mut FlatTrainingData| -> Vec<FoldTreeResult> {
        let training = training_indices_excluding(count, group);
        if training.is_empty() {
            return Vec::new();
        }
        let local_prior = train_prior(prepared, &training, anchor);
        let training_labels: Vec<&Vec<bool>> = training.iter().map(|&idx| &labels[idx]).collect();
        let weights = build_weights(prepared, Some(&training), &training_labels);
        fill_flat_training_rows(
            &training,
            features,
            &local_prior,
            anchor,
            &training_labels,
            &weights,
            scratch,
        );
        let model = BoostedTrees::train_flat(
            &mut scratch.design,
            &scratch.targets,
            &scratch.row_weights,
            &mut scratch.bins,
            settings.learning_rate,
            settings.maximum_trees,
            trees::MAXIMUM_DEPTH,
            trees::MINIMUM_EXAMPLES - 1,
            training.len(),
        );
        group
            .iter()
            .map(|&fold| {
                (
                    fold,
                    model.as_ref().map(|m| (m.clone(), local_prior.clone())),
                )
            })
            .collect()
    };

    let fold_models: Vec<Option<(BoostedTrees, PositionPrior)>> = if workers <= 1 {
        let mut out = vec![None; count];
        let mut scratch = FlatTrainingData::new();
        for group in &groups {
            for (fold, item) in fit_group(group, &mut scratch) {
                out[fold] = item;
            }
        }
        out
    } else {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let next = &next;
            let groups_ref = &groups;
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                handles.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    let mut scratch = FlatTrainingData::new();
                    loop {
                        let gi = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if gi >= group_count {
                            break;
                        }
                        local.extend(fit_group(&groups_ref[gi], &mut scratch));
                    }
                    local
                }));
            }
            let mut out = vec![None; count];
            for handle in handles {
                for (fold, item) in handle.join().expect("交差検証の worker が panic") {
                    out[fold] = item;
                }
            }
            out
        })
    };

    let max_trees = fold_models
        .iter()
        .flatten()
        .map(|(m, _)| m.tree_count())
        .min()
        .unwrap_or(0);
    if max_trees == 0 {
        return (vec![None; count], None);
    }

    let mut loss_by_trees = vec![0.0f64; max_trees];
    for (fold, item) in fold_models.iter().enumerate() {
        let Some((model, local_prior)) = item else {
            continue;
        };
        let eval_features = &features[fold];
        let tick_seconds = seconds_per_tick(eval_features);
        let matrix = SegmentMatrix::create(
            eval_features,
            Some(&PositionPrior::to_log_odds(&local_prior.scores(
                &eval_features.context.grid,
                tick_seconds,
                Some(anchor),
            ))),
        );
        model.accumulate_oof_tree_losses(&matrix, &labels[fold], &mut loss_by_trees);
    }

    let mut best_tree_idx = 0usize;
    let mut best_loss = f64::INFINITY;
    for (idx, &loss) in loss_by_trees.iter().enumerate() {
        if loss < best_loss - 1e-12 {
            best_loss = loss;
            best_tree_idx = idx;
        }
    }
    let optimal_trees = best_tree_idx + 1;

    let mut out_of_fold = vec![None; count];
    for (fold, item) in fold_models.iter().enumerate() {
        let Some((model, local_prior)) = item else {
            continue;
        };
        let eval_features = &features[fold];
        let tick_seconds = seconds_per_tick(eval_features);
        let matrix = SegmentMatrix::create(
            eval_features,
            Some(&PositionPrior::to_log_odds(&local_prior.scores(
                &eval_features.context.grid,
                tick_seconds,
                Some(anchor),
            ))),
        );
        out_of_fold[fold] = Some(model.score_up_to(&matrix, optimal_trees));
    }

    (out_of_fold, Some(optimal_trees))
}

fn fit_out_of_fold(
    kind: TrainedModelKind,
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    anchor: PositionAnchor,
    count: usize,
    settings: &TrainerOptions,
) -> Vec<Option<Vec<f64>>> {
    let groups = recording_groups(&prepared[..count]);
    let group_count = groups.len();
    let workers = if settings.parallelize_cross_validation {
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .min(group_count)
    } else {
        1
    };

    if workers <= 1 {
        let mut out_of_fold = vec![None; count];
        let mut scratch = FlatTrainingData::new();
        for group in &groups {
            let training = training_indices_excluding(count, group);
            if training.is_empty() {
                continue;
            }
            let scored = fit_and_score_group(
                kind,
                &training,
                prepared,
                features,
                labels,
                group,
                anchor,
                settings,
                &mut scratch,
            );
            for (fold, value) in scored {
                out_of_fold[fold] = value;
            }
        }
        return out_of_fold;
    }

    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let next = &next;
        let groups_ref = &groups;
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                let mut scratch = FlatTrainingData::new();
                loop {
                    let group_index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if group_index >= group_count {
                        break;
                    }
                    let group = &groups_ref[group_index];
                    let training = training_indices_excluding(count, group);
                    if training.is_empty() {
                        continue;
                    }
                    let scored = fit_and_score_group(
                        kind,
                        &training,
                        prepared,
                        features,
                        labels,
                        group,
                        anchor,
                        settings,
                        &mut scratch,
                    );
                    local.extend(scored);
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

/// 学習側の添字だけでモデルを 1 回当て直し、評価側グループ（同一 SHA-256）の確率列を返す。
#[allow(clippy::too_many_arguments)]
fn fit_and_score_group(
    kind: TrainedModelKind,
    training_indices: &[usize],
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
    labels: &[Vec<bool>],
    evaluation_group: &[usize],
    anchor: PositionAnchor,
    settings: &TrainerOptions,
    scratch: &mut FlatTrainingData,
) -> Vec<(usize, Option<Vec<f64>>)> {
    if training_indices.is_empty() {
        return Vec::new();
    }

    let local_prior = train_prior(prepared, training_indices, anchor);

    if kind == TrainedModelKind::PositionPrior {
        return evaluation_group
            .iter()
            .map(|&fold| {
                let eval_features = &features[fold];
                let tick_seconds = seconds_per_tick(eval_features);
                (
                    fold,
                    Some(local_prior.scores(
                        &eval_features.context.grid,
                        tick_seconds,
                        Some(anchor),
                    )),
                )
            })
            .collect();
    }

    let training_labels: Vec<&Vec<bool>> = training_indices
        .iter()
        .map(|&index| &labels[index])
        .collect();
    let weights = build_weights(prepared, Some(training_indices), &training_labels);
    fill_flat_training_rows(
        training_indices,
        features,
        &local_prior,
        anchor,
        &training_labels,
        &weights,
        scratch,
    );
    // LOO-CV の各折は全体より 1 本以上少ない。この evaluate_kind は全体が MinimumExamples 以上の
    // ときだけ走るので、折側の下限を 1 本緩めて全折を評価する（ちょうど下限の本数でも
    // 空評価にならないようにする）。
    match kind {
        TrainedModelKind::Logistic => {
            let model = LogisticModel::train_flat(
                &mut scratch.design,
                &scratch.targets,
                &scratch.row_weights,
                logistic::DEFAULT_L2,
                logistic::MINIMUM_EXAMPLES - 1,
                training_indices.len(),
            );
            evaluation_group
                .iter()
                .map(|&fold| {
                    let eval_features = &features[fold];
                    let tick_seconds = seconds_per_tick(eval_features);
                    let scored = model.as_ref().map(|m| {
                        m.score(&SegmentMatrix::create(
                            eval_features,
                            Some(&PositionPrior::to_log_odds(&local_prior.scores(
                                &eval_features.context.grid,
                                tick_seconds,
                                Some(anchor),
                            ))),
                        ))
                    });
                    (fold, scored)
                })
                .collect()
        }
        TrainedModelKind::BoostedTrees => {
            let model = BoostedTrees::train_flat(
                &mut scratch.design,
                &scratch.targets,
                &scratch.row_weights,
                &mut scratch.bins,
                settings.learning_rate,
                settings.maximum_trees,
                trees::MAXIMUM_DEPTH,
                trees::MINIMUM_EXAMPLES - 1,
                training_indices.len(),
            );
            evaluation_group
                .iter()
                .map(|&fold| {
                    let eval_features = &features[fold];
                    let tick_seconds = seconds_per_tick(eval_features);
                    let scored = model.as_ref().map(|m| {
                        m.score(&SegmentMatrix::create(
                            eval_features,
                            Some(&PositionPrior::to_log_odds(&local_prior.scores(
                                &eval_features.context.grid,
                                tick_seconds,
                                Some(anchor),
                            ))),
                        ))
                    });
                    (fold, scored)
                })
                .collect()
        }
        TrainedModelKind::PositionPrior => Vec::new(),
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

/// 録画ごとの入力行列を作る。
/// 層 A の対数オッズ列は out-of-fold（その録画グループを除いた `PositionPrior`）で作り、
/// 本学習時に自分自身のラベルが層 A 列へ漏れる target leakage を防ぐ。
fn build_matrices<'a>(
    prepared: &[PreparedRecording],
    features: &'a [RecordingFeatures],
    anchor: PositionAnchor,
) -> Vec<SegmentMatrix<'a>> {
    let count = prepared.len().min(features.len());
    let groups = recording_groups(&prepared[..count]);
    let all: Vec<usize> = (0..count).collect();
    let fallback_prior = train_prior(prepared, &all, anchor);

    let mut oof_priors: Vec<Option<Vec<f64>>> = vec![None; count];
    for group in &groups {
        let training = training_indices_excluding(count, group);
        let prior = if training.is_empty() {
            &fallback_prior
        } else {
            &train_prior(prepared, &training, anchor)
        };
        for &fold in group {
            let feature = &features[fold];
            oof_priors[fold] = Some(PositionPrior::to_log_odds(&prior.scores(
                &feature.context.grid,
                seconds_per_tick(feature),
                Some(anchor),
            )));
        }
    }

    let mut matrices = Vec::with_capacity(count);
    for (i, feature) in features.iter().take(count).enumerate() {
        matrices.push(SegmentMatrix::create(feature, oof_priors[i].as_deref()));
    }

    matrices
}

fn build_labels(prepared: &[PreparedRecording]) -> Vec<Vec<bool>> {
    prepared.iter().map(keep_mask).collect()
}

/// セグメントごとの重み。録画 1 本の合計 = 1 × 新しさ × クラス重み。
///
/// `indices` が Some ならその部分集合だけ（交差検証の学習側）。
/// 新しさの重みは時刻順位で一度だけ掛ける。C# はリスト位置と時刻順位の 2 度掛け
/// だったが、リスト位置はディレクトリ列挙順（内容と無関係の並び）なので、
/// 追従性が録画の内容でなく並びに左右されていた（監査 2026-12-18 #4）。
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
        // 新しさの重みは時刻順位で一度だけ掛ける。列挙位置（ディレクトリ列挙順は
        // 内容と無関係）を渡すと順序依存になり、外側で掛け直すと二重になる。
        // 新しさの重みは時刻順位で一度だけ掛ける。列挙位置（ディレクトリ列挙順は
        // 内容と無関係）を渡すと順序依存になり、外側で掛け直すと二重になる。
        let weights =
            weighting.build_recording(local_labels[position], rank[&index], targets.len());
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

fn recording_groups(prepared: &[PreparedRecording]) -> Vec<Vec<usize>> {
    let examples: Vec<LearningExample> = prepared.iter().map(|item| item.example.clone()).collect();
    evaluation::leave_one_recording_out(&examples)
}

fn training_indices_excluding(count: usize, excluded_group: &[usize]) -> Vec<usize> {
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        if !excluded_group.contains(&i) {
            indices.push(i);
        }
    }

    indices
}

/// 現行モデルの学習に使われていない新規録画集合で、現行モデル実体とチャレンジャーの
/// out-of-fold 予測を公正に比較する（両者とも完全 out-of-sample）。
fn compare_on_unseen_recordings(
    champion: &TrainedModel,
    challenger: &ModelEvaluation,
    prepared: &[PreparedRecording],
    features: &[RecordingFeatures],
) -> Option<(EvaluationMetrics, EvaluationMetrics)> {
    let seen: std::collections::HashSet<&str> =
        champion.source_sha256.iter().map(|s| s.as_str()).collect();
    if seen.is_empty() {
        return None;
    }

    const MIN_UNSEEN_FOR_COMPARISON: usize = 5;
    let unseen: Vec<usize> = (0..prepared.len().min(features.len()))
        .filter(|&i| !seen.contains(prepared[i].example.source_sha256.as_str()))
        .collect();
    if unseen.len() < MIN_UNSEEN_FOR_COMPARISON {
        return None;
    }

    // 現行モデルの世代に属する学習例から層 A を組み直す。
    let champion_training: Vec<usize> = (0..prepared.len())
        .filter(|&i| seen.contains(prepared[i].example.source_sha256.as_str()))
        .collect();
    let champion_prior = if champion_training.is_empty() {
        return None;
    } else {
        train_prior(prepared, &champion_training, champion.anchor)
    };

    let mut challenger_acc = EvaluationAccumulator::new();
    let mut champion_acc = EvaluationAccumulator::new();
    for &i in &unseen {
        let Some(challenger_probs) = &challenger.out_of_fold[i] else {
            continue;
        };
        let eval_features = &features[i];
        let grid = &eval_features.context.grid;
        let actual = &prepared[i].example.kept_ranges;
        let spt = seconds_per_tick(eval_features);

        let champion_probs = scale_to_unit(&champion.score(eval_features, &champion_prior, spt));
        let champion_decoded =
            decoder::decode_ranges(eval_features, &champion_probs, &champion.decoder);
        let champion_pred: Vec<_> = decoder::select_primary(&champion_decoded)
            .into_iter()
            .collect();
        champion_acc.add(grid, actual, &champion_pred);

        let challenger_decoded =
            decoder::decode_ranges(eval_features, challenger_probs, &challenger.decoder);
        let challenger_pred: Vec<_> = decoder::select_primary(&challenger_decoded)
            .into_iter()
            .collect();
        challenger_acc.add(grid, actual, &challenger_pred);
    }

    if challenger_acc.recording_count() == 0 {
        return None;
    }
    Some((challenger_acc.to_metrics(), champion_acc.to_metrics()))
}

/// CV の out-of-fold 確率から Platt スケーリング（`sigmoid(a * logit(p) + b)`、`a > 0`）を学習する。
/// クラス重みなしの録画均等重みで最適化し、不均衡重みによる確率の歪みを較正する。
fn fit_platt_scaling(out_of_fold: &[Option<Vec<f64>>], labels: &[Vec<bool>]) -> (f64, f64) {
    let mut logits: Vec<f64> = Vec::new();
    let mut targets: Vec<f64> = Vec::new();
    let mut weights: Vec<f64> = Vec::new();
    let mut positives = 0.0;
    let mut negatives = 0.0;

    for (fold, maybe_probs) in out_of_fold.iter().enumerate() {
        let Some(probs) = maybe_probs else { continue };
        let Some(recording_labels) = labels.get(fold) else {
            continue;
        };
        let count = probs.len().min(recording_labels.len());
        if count == 0 {
            continue;
        }
        let w = 1.0 / count as f64;
        for i in 0..count {
            let p = if probs[i].is_finite() {
                probs[i].clamp(1e-6, 1.0 - 1e-6)
            } else {
                0.5
            };
            let z = (p / (1.0 - p)).ln();
            let y = if recording_labels[i] { 1.0 } else { 0.0 };
            if y > 0.5 {
                positives += w;
            } else {
                negatives += w;
            }
            logits.push(z);
            targets.push(y);
            weights.push(w);
        }
    }

    if !(positives > 0.0) || !(negatives > 0.0) || logits.len() < 10 {
        return (1.0, 0.0);
    }

    // 弱い L2 正則化（a は 1.0 周り、b は 0.0 周り）付き 2 変数 Newton 法。
    const REG: f64 = 1e-2;
    let mut a = 1.0f64;
    let mut b = 0.0f64;

    let objective = |a: f64, b: f64| -> f64 {
        let mut ll = 0.0;
        for i in 0..logits.len() {
            let s = a * logits[i] + b;
            let log1p = if s > 30.0 {
                s + (-s).exp()
            } else if s < -30.0 {
                s.exp()
            } else {
                (1.0 + s.exp()).ln()
            };
            ll += weights[i] * (targets[i] * s - log1p);
        }
        ll - 0.5 * REG * ((a - 1.0) * (a - 1.0) + b * b)
    };

    for _ in 0..25 {
        let mut ga = -REG * (a - 1.0);
        let mut gb = -REG * b;
        let mut haa = REG;
        let mut hab = 0.0;
        let mut hbb = REG;

        for i in 0..logits.len() {
            let z = logits[i];
            let p = logistic::sigmoid(a * z + b);
            let w = weights[i];
            let r = targets[i] - p;
            let c = w * p * (1.0 - p);
            ga += w * r * z;
            gb += w * r;
            haa += c * z * z;
            hab += c * z;
            hbb += c;
        }

        let det = haa * hbb - hab * hab;
        if !(det > 1e-12) {
            break;
        }
        let da = (hbb * ga - hab * gb) / det;
        let db = (-hab * ga + haa * gb) / det;
        if !da.is_finite() || !db.is_finite() {
            break;
        }

        let current = objective(a, b);
        let mut step = 1.0;
        let mut improved = false;
        for _ in 0..10 {
            let na = (a + step * da).clamp(0.05, 10.0);
            let nb = (b + step * db).clamp(-10.0, 10.0);
            if objective(na, nb) > current + 1e-12 {
                a = na;
                b = nb;
                improved = true;
                break;
            }
            step *= 0.5;
        }
        if !improved {
            break;
        }
    }

    if a.is_finite() && a > 0.0 && b.is_finite() {
        (a, b)
    } else {
        (1.0, 0.0)
    }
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
        calibration_a: evaluation.calibration_a,
        calibration_b: evaluation.calibration_b,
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
