//! ClipTrim の永続化層（C# `src/ClipTrim.Storage` の Rust 移植、段階 R2）。
//!
//! - `atomic_json` — 一時ファイル → flush → ReplaceFile/MoveFileEx の原子的 JSON 置換
//! - `paths` — `%LOCALAPPDATA%\ClipTrim` 配下の構成（`CLIPTRIM_DATA_DIR` で差し替え可）
//! - `session` — セッションの直列保存・読み込み
//! - `receipts` — 出力 receipt の保存・整理
//! - `journal` — 未完成 partial の記録（プロセス間 mutex つき）
//! - `transaction` — partial 作成・実行中 lease・receipt 先書き commit
//! - `learning_store` / `feature_store` / `model_store` / `learning_metrics_store` — `learning/` 配下の学習データ
//! - `settings` — `settings.json`
//! - `cache` — 再生成可能キャッシュの上限管理
//! - `inspector` / `scanner` — 保存先の点検と残骸検出
//! - `lease` — 元動画の共有読み取り保持
//! - `removal` — 元動画のハンドル経由削除（強検証 receipt 必須）
//! - `log_rotate` / `log_async` — ローテーションと非同期ログ
//!
//! C# が書いた既存の JSON・ファイルをそのまま読めることが合格条件。
//! 読めない・壊れた記録は学習側では「無いもの」として扱い（fail-open）、
//! 削除判定側では「記録不足」として拒否する（fail-closed）。

pub mod atomic_json;
pub mod cache;
pub mod domain;
pub mod dotnet_time;
pub mod feature_store;
pub mod inspector;
pub mod journal;
pub mod learning_domain;
pub mod learning_metrics_store;
pub mod learning_store;
pub mod lease;
pub mod log_async;
pub mod log_rotate;
pub mod model;
pub mod model_store;
pub mod paths;
pub mod pathutil;
pub mod receipts;
pub mod removal;
pub mod scanner;
pub mod session;
pub mod settings;
pub mod transaction;
pub mod verified_removal;
pub mod win32;

pub use pathutil::guid_n;
