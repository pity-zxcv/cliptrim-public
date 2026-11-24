//! 学習・提案の共有型（C# `ClipTrim.Core.Abstractions.LearningAbstractions` の型部分）。
//! 特徴抽出・学習・提案のアルゴリズムは R1 の仕事。ここには型だけを置く。
//!
//! 学習は fail-open: 特徴抽出・学習・提案の失敗で編集・保存を止めない（不変条件 I5）。

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::identity::SourceIdentity;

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
