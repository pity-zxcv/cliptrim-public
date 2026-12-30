//! 学習・提案（C# `ClipTrim.Core.Learning` 全体の移植。R1b）。
//!
//! 特徴量（`feature_builder` 相当の `features`）・層 A（`models::prior`）・
//! 層 B-1（`models::logistic`）・層 B-2（`models::trees`）・Viterbi 復号（`decoder`）・
//! 学習一式（`trainer`）・自動化ポリシー（`automation_policy`）・評価（`evaluation`）を
//! 収める。`AutomationLevel` など app 層へ渡す共有型もここ（C# `LearningAbstractions` 由来）。
//!
//! 学習は fail-open: 特徴抽出・学習・提案の失敗で編集・保存を止めない（不変条件 I5）。
//! 決定性: 乱数を使わず、同じ入力なら同じ出力（係数・確率・復号結果・評価値）になる。
//! 浮動小数の演算順は C# 版と揃えてある（`f64` は IEEE 754 binary64 で一致）。

// C# 移植のための lint 調整:
// - `!(x > 0)` は C# 版の防御的ガードをそのまま写したもの。`x <= 0` とは NaN で
//   結果が変わるため書き換えない（fail-open の不変条件 I5）。
// - セグメント/列の番号そのものが意味を持つ C# の for ループを写しているので、
//   反復子への機械的な書き換えはしない。
// - `BoostedTrees::from_parts` など C# の引数並びをそのまま持つ関数がある。
#![allow(clippy::neg_cmp_op_on_partial_ord)]
#![allow(clippy::needless_range_loop)]
#![allow(clippy::too_many_arguments)]

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::identity::SourceIdentity;

pub mod automation_policy;
pub mod base_signals;
pub mod datetime;
pub mod decoder;
pub mod evaluation;
pub mod examples;
pub mod features;
pub mod grid;
mod model_file;
pub mod models;
pub mod robust_scale;
pub mod trained_model;
pub mod trainer;
pub mod weighting;

pub use automation_policy::{
    AutomationThresholds, LearningPanelView, LevelAssessment, LevelDecision, RECENT_WINDOW,
    RECENT_WINDOW_LIMIT, RecentOutcomeSummary, evaluate as evaluate_automation_level,
    learning_panel_view, level_name, next_requirement, recent_sentence, required_examples_for,
    summarize_recent_outcomes, target_level,
};
pub use base_signals::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, FEATURE_SCHEMA_VERSION,
    MAXIMUM_AUDIO_TRACKS,
};
pub use datetime::DateTimeOffset;
pub use decoder::{
    DecodedRange, DecoderParameters, confidence, decode, decode_ranges, decoder_parameter_grid,
    minimum_segments, post_process, select_primary,
};
pub use evaluation::{
    EvaluationAccumulator, EvaluationMetrics, MATCH_IOU, RecordingComparison, compare,
    copy_end_offsets, covered_ticks, evaluate, leave_one_recording_out, unchanged_rate,
    union_ticks,
};
pub use examples::{
    LEARNING_EXAMPLE_SCHEMA_VERSION, LearningCommit, LearningExample, LearningOutcome,
    LearningOutcomeResult, LearningRange, LearningSuggestion, merge as merge_learning_ranges,
};
pub use features::{
    AUDIO_FEATURE_COUNT, CONTEXT_EDGES, CONTEXT_FEATURE_COUNT, CONTEXT_FEATURE_COUNT_PER_SIGNAL,
    CONTEXT_SIGNAL_COUNT, FEATURE_SET_VERSION, POSITION_FEATURE_COUNT, RecordingFeatureContext,
    RecordingFeatures, SILENCE_THRESHOLD_DB, VIDEO_FEATURE_COUNT, build as build_features,
    context_column, feature_count, feature_names,
};
pub use grid::SegmentGrid;
pub use models::{
    BoostedTrees, ClipShapeStatistics, LogisticModel, PositionAnchor, PositionPrior, Scorer,
    SegmentMatrix, SegmentScorer,
};
pub use trained_model::{TRAINED_MODEL_SCHEMA_VERSION, TrainedModel, TrainedModelKind, TreeSplit};
pub use trainer::{
    MINIMUM_RECORDINGS_FOR_TRAINING, ModelEvaluation, PreparedRecording, RANDOM_SEED,
    REJECTION_MARGIN, TrainerCandidate, TrainerOptions, TrainingInput, TrainingResult,
    choose_anchor, default_decoder_grid, evaluate_baselines, is_worse, prepare, train,
};
pub use weighting::SegmentWeighting;

/// 自動化レベル（docs/auto-cut-learning-plan.md §5.7）。学習例の件数と評価成績で昇降格する。
/// どのレベルでも保存の開始と元動画の削除は人の明示操作（不変条件 I3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AutomationLevel {
    /// 0 収集中。記録のみで提案は出さない。
    Collecting = 0,
    /// 1 提案。タイムラインに提案を表示し、採用は1件ずつ。
    Suggest = 1,
    /// 2 下書き。開いた時点で提案を未確認クリップとして配置し、確認モードを開始する。
    Draft = 2,
    /// 3 連続確認。未処理の録画の提案を先回り計算し、確認 → 保存 → 次へを連続で進める。
    Queue = 3,
}

/// 提案された 1 つの範囲。端点は必ず安全境界の上にある（auto-cut-learning-plan §5.4）。
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestedRange {
    /// 提案 ID。`CutRange::suggestion_id` と保存記録の対応付けに使う。
    pub suggestion_id: Uuid,
    /// 開始 PTS（映像 time_base）。
    pub start_pts: i64,
    /// 終了 PTS（映像 time_base、排他）。
    pub end_pts: i64,
    /// 信頼度（範囲内の平均確率と両端の落差から求める）。
    pub confidence: f64,
    /// 提案の理由（人に説明できる文）。
    pub reasons: Vec<String>,
}

/// 録画 1 本分の提案一式（auto-cut-learning-plan §3）。
#[derive(Debug, Clone)]
pub struct SuggestionSet {
    /// 対象の元動画。
    pub source: SourceIdentity,
    /// 提案を作ったモデルの ID。モデル無し（層Aのみ）なら空文字。
    pub model_id: String,
    /// 提案を出したときの自動化レベル。
    pub level: AutomationLevel,
    /// 提案する保存範囲。
    pub ranges: Vec<SuggestedRange>,
    /// 安全境界間セグメントごとの「残す」確率（スコア帯の表示と学習記録に使う）。
    pub segment_scores: Vec<f32>,
    /// 提案の作成時刻（`Timestamp::utc_ticks`）。世代管理に使う。
    pub created_at_utc_ticks: i64,
}

/// 学習の現在の状態（ヘッダーのチップと学習パネルの表示に使う。auto-cut-learning-plan §7.3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningStatus {
    /// 現在の自動化レベル。
    pub level: AutomationLevel,
    /// 学習例（録画）の数。
    pub example_count: i32,
    /// 次のレベルに必要な学習例の数。
    pub required_example_count: i32,
    /// 現在使っているモデルの ID。無ければ None。
    pub model_id: Option<String>,
    /// 最後に評価した時刻（`Timestamp::utc_ticks`）。無ければ None。
    pub last_evaluated_at_utc_ticks: Option<i64>,
    /// 人に読ませる 1 行の要約（「学習 12 本・提案」など）。
    pub summary: String,
}
