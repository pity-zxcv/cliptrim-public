//! cliptrim-pipeline: 保存→検証→強検証→receipt→元動画削除の一連の組み立て。
//!
//! media（ffmpeg 保存・検証）と storage（ジャーナル・トランザクション・receipt・
//! 削除）を両方知っているのはここだけにする。cli とこれから作る画面の Backend
//! （U2）は同じものを使う（docs/rust-rewrite-plan.md §3、implementation-notes 0ad）。
//!
//! - `adapters`: storage 具象→media trait のアダプタ（cli `export_cmd.rs` から移動）。
//! - `convert`: `cliptrim_core` の型（`Timestamp`）と storage `domain` の型
//!   （`DateTimeOffset`）の橋渡し。
//! - `receipt_verification`: 強検証の結果を receipt に反映してから削除可否を
//!   通知するサービス（C# `ReceiptVerificationService` の移植）。
//! - `services`: 保存系サービス群の組み立て窓口（`ExportServices`）。
//! - `plan_file`: 保存計画のファイル（C# `PlanFile` 互換。cli と画面の Backend が共有）。

pub mod adapters;
pub mod convert;
pub mod plan_file;
pub mod receipt_verification;
pub mod services;

pub use adapters::{ReceiptSinkAdapter, TransactionAdapter, TransactionFactoryAdapter};
pub use convert::{
    to_domain_clip, to_domain_clip_result, to_domain_plan, to_domain_receipt, to_domain_run,
};
pub use receipt_verification::{
    ReceiptVerificationService, SpawnStrongVerification, StrongVerificationDriver,
};
pub use services::ExportServices;
