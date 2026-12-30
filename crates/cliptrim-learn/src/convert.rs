//! storage の DTO（`learning_domain` / `model`）と core の学習型の相互変換。
//!
//! 同じ概念の型が 2 系統ある（永続化用と計算用）。フィールドは 1:1 対応するが、
//! `DateTimeOffset`・`column_count` の型差（i64/i32 vs usize）と
//! `LearningSuggestion.level`（文字列）だけ変換が要る。

use cliptrim_core::learning as core_learning;
use cliptrim_storage::dotnet_time::DateTimeOffset as StorageTime;
use cliptrim_storage::learning_domain as domain;
use cliptrim_storage::model as store_model;
use cliptrim_storage::settings as store_settings;

// ---- 時刻 ----

/// storage の時刻 → core の時刻。
pub fn to_core_time(time: StorageTime) -> core_learning::DateTimeOffset {
    core_learning::DateTimeOffset::with_offset(time.utc_ticks(), time.offset_minutes())
}

/// core の時刻 → storage の時刻。
pub fn to_storage_time(time: core_learning::DateTimeOffset) -> StorageTime {
    StorageTime::new(time.utc_ticks(), time.offset_minutes())
}

// ---- 学習例（storage → core。trainer・automation_policy が core 型を取る）----

pub fn to_core_range(range: domain::LearningRange) -> core_learning::LearningRange {
    core_learning::LearningRange {
        start_pts: range.start_pts,
        end_pts: range.end_pts,
    }
}

pub fn to_core_outcome(outcome: &domain::LearningOutcome) -> core_learning::LearningOutcome {
    core_learning::LearningOutcome {
        suggestion_id: outcome.suggestion_id,
        result: match outcome.result {
            domain::LearningOutcomeResult::Accepted => {
                core_learning::LearningOutcomeResult::Accepted
            }
            domain::LearningOutcomeResult::Edited => core_learning::LearningOutcomeResult::Edited,
            domain::LearningOutcomeResult::Rejected => {
                core_learning::LearningOutcomeResult::Rejected
            }
        },
        start_shift_segments: outcome.start_shift_segments,
        end_shift_segments: outcome.end_shift_segments,
    }
}

pub fn to_core_suggestion(
    suggestion: &domain::LearningSuggestion,
) -> core_learning::LearningSuggestion {
    core_learning::LearningSuggestion {
        model_id: suggestion.model_id.clone(),
        level: suggestion.level.clone(),
        ranges: suggestion
            .ranges
            .iter()
            .map(|r| to_core_range(*r))
            .collect(),
    }
}

pub fn to_core_commit(commit: &domain::LearningCommit) -> core_learning::LearningCommit {
    core_learning::LearningCommit {
        plan_id: commit.plan_id.clone(),
        committed_at: to_core_time(commit.committed_at),
        suggestion: commit.suggestion.as_ref().map(to_core_suggestion),
        outcomes: commit.outcomes.iter().map(to_core_outcome).collect(),
        manual_added: commit.manual_added,
    }
}

pub fn to_core_example(example: &domain::LearningExample) -> core_learning::LearningExample {
    core_learning::LearningExample {
        source_sha256: example.source_sha256.clone(),
        file_name: example.file_name.clone(),
        directory: example.directory.clone(),
        profile_key: example.profile_key.clone(),
        feature_schema_version: example.feature_schema_version,
        kept_ranges: example
            .kept_ranges
            .iter()
            .map(|r| to_core_range(*r))
            .collect(),
        commits: example.commits.iter().map(to_core_commit).collect(),
        excluded_from_training: example.excluded_from_training,
        first_recorded_at: to_core_time(example.first_recorded_at),
        updated_at: to_core_time(example.updated_at),
    }
}

pub fn to_core_examples(
    examples: &[domain::LearningExample],
) -> Vec<core_learning::LearningExample> {
    examples.iter().map(to_core_example).collect()
}

// ---- モデル（双方向。ModelStore は DTO、trainer は core 型）----

pub fn to_core_kind(kind: store_model::TrainedModelKind) -> core_learning::TrainedModelKind {
    match kind {
        store_model::TrainedModelKind::PositionPrior => {
            core_learning::TrainedModelKind::PositionPrior
        }
        store_model::TrainedModelKind::Logistic => core_learning::TrainedModelKind::Logistic,
        store_model::TrainedModelKind::BoostedTrees => {
            core_learning::TrainedModelKind::BoostedTrees
        }
    }
}

pub fn to_storage_kind(kind: core_learning::TrainedModelKind) -> store_model::TrainedModelKind {
    match kind {
        core_learning::TrainedModelKind::PositionPrior => {
            store_model::TrainedModelKind::PositionPrior
        }
        core_learning::TrainedModelKind::Logistic => store_model::TrainedModelKind::Logistic,
        core_learning::TrainedModelKind::BoostedTrees => {
            store_model::TrainedModelKind::BoostedTrees
        }
    }
}

pub fn to_core_anchor(anchor: store_model::PositionAnchor) -> core_learning::PositionAnchor {
    match anchor {
        store_model::PositionAnchor::FromEnd => core_learning::PositionAnchor::FromEnd,
        store_model::PositionAnchor::FromStart => core_learning::PositionAnchor::FromStart,
    }
}

pub fn to_storage_anchor(anchor: core_learning::PositionAnchor) -> store_model::PositionAnchor {
    match anchor {
        core_learning::PositionAnchor::FromEnd => store_model::PositionAnchor::FromEnd,
        core_learning::PositionAnchor::FromStart => store_model::PositionAnchor::FromStart,
    }
}

pub fn to_core_decoder(
    decoder: store_model::DecoderParameters,
) -> core_learning::DecoderParameters {
    core_learning::DecoderParameters {
        on_penalty: decoder.on_penalty,
        off_penalty: decoder.off_penalty,
        keep_weight: decoder.keep_weight,
        keep_threshold: decoder.keep_threshold,
        minimum_length_seconds: decoder.minimum_length_seconds,
        maximum_clip_count: decoder.maximum_clip_count,
        merge_gap_seconds: decoder.merge_gap_seconds,
    }
}

pub fn to_storage_decoder(
    decoder: core_learning::DecoderParameters,
) -> store_model::DecoderParameters {
    store_model::DecoderParameters {
        on_penalty: decoder.on_penalty,
        off_penalty: decoder.off_penalty,
        keep_weight: decoder.keep_weight,
        keep_threshold: decoder.keep_threshold,
        minimum_length_seconds: decoder.minimum_length_seconds,
        maximum_clip_count: decoder.maximum_clip_count,
        merge_gap_seconds: decoder.merge_gap_seconds,
    }
}

pub fn to_core_metrics(
    metrics: store_model::EvaluationMetrics,
) -> core_learning::EvaluationMetrics {
    core_learning::EvaluationMetrics {
        clip_recall: metrics.clip_recall,
        clip_precision: metrics.clip_precision,
        second_coverage: metrics.second_coverage,
        boundary_error_median_segments: metrics.boundary_error_median_segments,
        unchanged_rate: metrics.unchanged_rate,
        recording_count: metrics.recording_count,
        true_positive: metrics.true_positive,
        false_negative: metrics.false_negative,
        false_positive: metrics.false_positive,
        f2: metrics.f2,
    }
}

pub fn to_storage_metrics(
    metrics: core_learning::EvaluationMetrics,
) -> store_model::EvaluationMetrics {
    store_model::EvaluationMetrics {
        clip_recall: metrics.clip_recall,
        clip_precision: metrics.clip_precision,
        second_coverage: metrics.second_coverage,
        boundary_error_median_segments: metrics.boundary_error_median_segments,
        unchanged_rate: metrics.unchanged_rate,
        recording_count: metrics.recording_count,
        true_positive: metrics.true_positive,
        false_negative: metrics.false_negative,
        false_positive: metrics.false_positive,
        f2: metrics.f2,
    }
}

// ---- 自動化しきい値（storage DTO ↔ core 計算型）----

pub fn to_core_thresholds(
    thresholds: store_settings::AutomationThresholds,
) -> core_learning::AutomationThresholds {
    core_learning::AutomationThresholds {
        suggest_examples: thresholds.suggest_examples,
        suggest_recall: thresholds.suggest_recall,
        draft_examples: thresholds.draft_examples,
        draft_recall: thresholds.draft_recall,
        draft_maximum_boundary_error: thresholds.draft_maximum_boundary_error,
        draft_maximum_rejection_rate: thresholds.draft_maximum_rejection_rate,
        queue_examples: thresholds.queue_examples,
        queue_minimum_unchanged_rate: thresholds.queue_minimum_unchanged_rate,
        queue_maximum_manual_added: thresholds.queue_maximum_manual_added,
    }
}

pub fn to_storage_thresholds(
    thresholds: core_learning::AutomationThresholds,
) -> store_settings::AutomationThresholds {
    store_settings::AutomationThresholds {
        suggest_examples: thresholds.suggest_examples,
        suggest_recall: thresholds.suggest_recall,
        draft_examples: thresholds.draft_examples,
        draft_recall: thresholds.draft_recall,
        draft_maximum_boundary_error: thresholds.draft_maximum_boundary_error,
        draft_maximum_rejection_rate: thresholds.draft_maximum_rejection_rate,
        queue_examples: thresholds.queue_examples,
        queue_minimum_unchanged_rate: thresholds.queue_minimum_unchanged_rate,
        queue_maximum_manual_added: thresholds.queue_maximum_manual_added,
    }
}

pub fn to_core_model(model: &store_model::TrainedModel) -> core_learning::TrainedModel {
    core_learning::TrainedModel {
        model_id: model.model_id.clone(),
        created_at: to_core_time(model.created_at),
        kind: to_core_kind(model.kind),
        feature_schema_version: model.feature_schema_version,
        column_count: model.column_count.max(0) as usize,
        anchor: to_core_anchor(model.anchor),
        example_count: model.example_count.max(0) as usize,
        source_sha256: model.source_sha256.clone(),
        mean: model.mean.clone(),
        scale: model.scale.clone(),
        weights: model.weights.clone(),
        initial_logit: model.initial_logit,
        learning_rate: model.learning_rate,
        nodes: model
            .nodes
            .iter()
            .map(|n| core_learning::TreeSplit {
                feature: n.feature,
                threshold: n.threshold,
                left: n.left,
                right: n.right,
                value: n.value,
            })
            .collect(),
        tree_roots: model.tree_roots.clone(),
        tree_weights: model.tree_weights.clone(),
        calibration_a: model.calibration_a,
        calibration_b: model.calibration_b,
        decoder: to_core_decoder(model.decoder),
        metrics: to_core_metrics(model.metrics),
        baseline_metrics: to_core_metrics(model.baseline_metrics),
        reasons: model.reasons.clone(),
    }
}

pub fn to_storage_model(model: &core_learning::TrainedModel) -> store_model::TrainedModel {
    store_model::TrainedModel {
        model_id: model.model_id.clone(),
        created_at: to_storage_time(model.created_at),
        kind: to_storage_kind(model.kind),
        feature_schema_version: model.feature_schema_version,
        column_count: model.column_count as i32,
        anchor: to_storage_anchor(model.anchor),
        example_count: model.example_count as i32,
        source_sha256: model.source_sha256.clone(),
        mean: model.mean.clone(),
        scale: model.scale.clone(),
        weights: model.weights.clone(),
        initial_logit: model.initial_logit,
        learning_rate: model.learning_rate,
        nodes: model
            .nodes
            .iter()
            .map(|n| store_model::TreeSplit {
                feature: n.feature,
                threshold: n.threshold,
                left: n.left,
                right: n.right,
                value: n.value,
            })
            .collect(),
        tree_roots: model.tree_roots.clone(),
        tree_weights: model.tree_weights.clone(),
        calibration_a: model.calibration_a,
        calibration_b: model.calibration_b,
        decoder: to_storage_decoder(model.decoder),
        metrics: to_storage_metrics(model.metrics),
        baseline_metrics: to_storage_metrics(model.baseline_metrics),
        reasons: model.reasons.clone(),
    }
}
