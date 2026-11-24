//! 保存・検証・削除の進行と結果の共有型（C# `ClipTrim.Core.Abstractions` の型部分）。
//! `ExportPlan`・実行ロジックは R1/R4 の仕事。ここには型だけを置く。

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 保存処理の段階（C# `ExportStage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExportStage {
    Preparing = 0,
    Writing = 1,
    Verifying = 2,
    Committing = 3,
    Completed = 4,
    Failed = 5,
    Cancelled = 6,
}

/// 1 クリップ分の進行（C# `ExportClipProgress`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportClipProgress {
    pub ordinal: i32,
    pub total: i32,
    pub stage: ExportStage,
    pub output_file_name: String,
    pub fraction: Option<f64>,
}

/// 保存実行全体の進行（C# `ExportProgress`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportProgress {
    pub stage: ExportStage,
    pub clip: Option<ExportClipProgress>,
    pub message: Option<String>,
}

impl ExportProgress {
    pub fn preparing(message: Option<String>) -> Self {
        Self {
            stage: ExportStage::Preparing,
            clip: None,
            message,
        }
    }
}

/// 保存成功後の強検証と、元動画の削除可否の管理（technical-spec §9、ui-spec §7）。
/// C# `StrongVerificationState`。
#[derive(Debug, Clone, PartialEq)]
pub struct StrongVerificationState {
    pub running: bool,
    pub ready: bool,
    pub fraction: Option<f64>,
    pub message: Option<String>,
    /// この通知を生成した保存計画。別の計画の結果には適用しない。
    pub plan_id: Option<String>,
    /// 同じ計画の再実行も区別する強検証の実行 ID。
    pub verification_run_id: Uuid,
}

/// 元動画の削除結果（C# `SourceRemovalResult`）。fail-closed:
/// 強検証の成功 + 利用者の確認の両方なしに削除しない（不変条件 I1/I4）。
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRemovalResult {
    pub removed: bool,
    pub freed_bytes: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

/// 保存先の容量・書き込み可否（C# `StorageStatus`）。
#[derive(Debug, Clone, PartialEq)]
pub struct StorageStatus {
    pub directory: String,
    pub free_bytes: i64,
    pub required_bytes: i64,
    pub can_write: bool,
    pub problem: Option<String>,
}

impl StorageStatus {
    pub fn has_enough_space(&self) -> bool {
        self.free_bytes >= self.required_bytes
    }

    pub fn is_usable(&self) -> bool {
        self.can_write && self.has_enough_space()
    }
}

/// パケット索引の構築の進行（C# `IndexProgress`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IndexProgress {
    pub packets_read: i32,
    pub bytes_read: i64,
    pub total_bytes: i64,
}

impl IndexProgress {
    pub fn fraction(&self) -> f64 {
        if self.total_bytes <= 0 {
            0.0
        } else {
            (self.bytes_read as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        }
    }
}
