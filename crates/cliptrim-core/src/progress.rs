//! 保存・検証・削除の進行と結果の共有型（C# `ClipTrim.Core.Abstractions` の型部分）。
//! 実行ロジック（IExportService 等）は R4 の仕事。ここには型だけを置く。

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::editing::ClipRangeSnapshot;
use crate::export_plan::ExportClip;
use crate::identity::{SourceIdentity, Timestamp};
use crate::verification::VerificationReport;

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

/// 1 クリップ分の保存結果（C# `ExportClipResult`）。
#[derive(Debug, Clone)]
pub struct ExportClipResult {
    pub range_id: Uuid,
    pub output_path: String,
    pub succeeded: bool,
    pub size: i64,
    pub verification: Option<VerificationReport>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    /// 音声の直前 access unit（AAC priming）を物理保存できたか。
    /// "used"（保持した）/ "fallback-single-input"（保持できないため単一入力へ戻した）/
    /// "not-requested"（要求なし）。保存経路の選択は検証で裏付けられるが、
    /// 記録として残す（technical-spec §7-2）。
    pub audio_priming_mode: Option<String>,
    /// 実際に保存・標準検証したクリップ定義。音声 priming のフォールバック時だけ
    /// 元計画と異なる。強検証はこの定義を使う。
    pub effective_clip: Option<ExportClip>,
}

/// 保存実行全体の結果（C# `ExportRunResult`）。
#[derive(Debug, Clone)]
pub struct ExportRunResult {
    pub plan_id: String,
    pub clips: Vec<ExportClipResult>,
    pub cancelled: bool,
    pub completed_at: Timestamp,
}

impl ExportRunResult {
    /// 実際に書き出した構成の計画。強検証と計画の控えはこちらを使う。
    /// 音声の先行サンプルを保持できず単一入力へ戻した範囲は `effective_clip` が実物で、
    /// 元の計画と照合すると出力が正しくても不合格になる。
    pub fn plan_as_exported(
        &self,
        plan: &crate::export_plan::ExportPlan,
    ) -> crate::export_plan::ExportPlan {
        let mut exported = plan.clone();
        for clip in &mut exported.clips {
            if let Some(result) = self
                .clips
                .iter()
                .find(|r| r.range_id == clip.range_id && r.succeeded)
            {
                if let Some(effective) = &result.effective_clip {
                    *clip = effective.clone();
                }
                // 衝突を避けて確定した名前は、再検証にも使う。
                if let Some(name) = std::path::Path::new(&result.output_path).file_name() {
                    clip.output_file_name = name.to_string_lossy().into_owned();
                }
            }
        }
        exported
    }

    pub fn succeeded(&self) -> Vec<&ExportClipResult> {
        self.clips.iter().filter(|c| c.succeeded).collect()
    }

    pub fn failed(&self) -> Vec<&ExportClipResult> {
        self.clips.iter().filter(|c| !c.succeeded).collect()
    }

    pub fn all_succeeded(&self) -> bool {
        !self.clips.is_empty() && self.clips.iter().all(|c| c.succeeded)
    }

    /// 途中で取り消した実行では、完了分だけが成功していることがある。
    pub fn completed_plan(&self, plan: &crate::export_plan::ExportPlan) -> bool {
        if self.cancelled
            || self.plan_id != plan.plan_id
            || !self.all_succeeded()
            || self.clips.len() != plan.clips.len()
        {
            return false;
        }
        let mut pending: std::collections::HashSet<_> =
            plan.clips.iter().map(|clip| clip.range_id).collect();
        self.clips.iter().all(|clip| pending.remove(&clip.range_id))
    }
}

/// 保存成功後の強検証と、元動画の削除可否の管理（technical-spec §9、ui-spec §7）。
/// C# `StrongVerificationState`。
#[derive(Debug, Clone, Default)]
pub struct StrongVerificationState {
    pub running: bool,
    pub ready: bool,
    pub fraction: Option<f64>,
    pub message: Option<String>,
    /// 強検証が成功したクリップの結果（完了時だけ Some）。
    pub verified_clips: Option<Vec<ExportClipResult>>,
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

/// 編集状態の自動保存・復元（C# `EditingSessionState`、ui-spec §11）。
/// `clips` はセッション DTO（`ClipRangeSnapshot`）のまま持ち、復元時に
/// `to_cut_range` へ変換する。
#[derive(Debug, Clone, PartialEq)]
pub struct EditingSessionState {
    pub source_path: String,
    pub source: SourceIdentity,
    pub clips: Vec<ClipRangeSnapshot>,
    pub target_clip_id: Option<Uuid>,
    pub playhead_pts: i64,
    pub zoom: f64,
    pub saved_at: Timestamp,
    /// セッション形式の版。現行は 1。
    pub schema_version: i32,
}

impl EditingSessionState {
    /// 現行のセッション形式の版（C# `SchemaVersion = 1`）。
    pub const CURRENT_SCHEMA_VERSION: i32 = 1;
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
