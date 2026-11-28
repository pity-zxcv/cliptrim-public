//! 学習パイプライン（R5b）。保存結果の記録・バックグラウンド再学習・提案・
//! 自動化ポリシーの適用・先回り計算・CLI 用評価を繋ぐ。
//!
//! C# `ClipTrim.Desktop.Services` の学習系（`LearningRecorder` / `LearningSignalCache` /
//! `LearningTrainer` / `LearningSuggestionService` / `LearningExportService`）と
//! `ClipTrim.WinUI.Services.PrefetchCoordinator` の移植。
//!
//! - 学習は fail-open（不変条件 I5）。どの失敗も編集・保存を止めない。
//! - 学習データは `learning/` の下だけに書く（I7）。
//! - 提案・自動化は必ずプレビュー経由（I2）。このクレートは提案を「置く」側で、
//!   保存の開始と元動画の削除は人の明示操作。

pub mod convert;
pub mod export_service;
pub mod metrics;
pub mod prefetch;
pub mod recorder;
pub mod settings;
pub mod shared_task;
pub mod signal_cache;
pub mod status;
pub mod suggestion;
pub mod trainer;
