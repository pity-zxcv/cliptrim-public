//! 保存・検証・セッションのドメイン型（C# `ClipTrim.Core` / `ClipTrim.Media.Export` 側の型）。
//! ファイルへ書く JSON の形は各 store が持つ DTO に分離する（C# と同じ方針）。

use cliptrim_core::{ClipRangeSnapshot, SourceIdentity, TimeBase};
use uuid::Uuid;

// StorageStatus / SourceRemovalResult / ExportStage 系は cliptrim-core::progress にある。

use crate::dotnet_time::DateTimeOffset;
use crate::win32::Win32FileIdentity;

/// 検証レベル（C# `VerificationLevel`）。JSON には名前で書く。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerificationLevel {
    /// 通常保存時: 全対象パケットの payload 照合・時刻検査・境界復号。
    #[default]
    Standard = 0,
    /// 元動画の削除前: 上記に加えて出力全体の復号と再照合。
    Strong = 1,
}

impl VerificationLevel {
    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Strong => "Strong",
        }
    }

    /// `Enum.TryParse(ignoreCase: true)` 相当。不明な値は既定（Standard）。
    pub fn parse(text: Option<&str>) -> Self {
        match text {
            Some(t) if t.eq_ignore_ascii_case("Strong") => Self::Strong,
            _ => Self::Standard,
        }
    }
}

/// 検証チェックの種類（C# `VerificationCheckCode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCheckCode {
    VideoPayload,
    AudioPayload,
    VideoTimestamps,
    AudioTimestamps,
    CodecConfig,
    GeometryAndColor,
    AudioFormat,
    BoundaryDecode,
    FrameCount,
    FullDecode,
    OutputExists,
    OutputIdentity,
    NoResidualFiles,
    PlanMatch,
}

/// 検証 1 項目（C# `VerificationCheck`）。
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationCheck {
    pub code: VerificationCheckCode,
    pub passed: bool,
    pub detail: String,
    pub mismatch_count: i64,
}

/// 検証レポート（C# `VerificationReport`）。
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationReport {
    pub completed_at: DateTimeOffset,
    pub level: VerificationLevel,
    pub passed: bool,
    pub checks: Vec<VerificationCheck>,
    pub tool_name: String,
    pub tool_version: String,
}

impl VerificationReport {
    pub fn failures(&self) -> Vec<&VerificationCheck> {
        self.checks.iter().filter(|c| !c.passed).collect()
    }

    /// C# `Summary` と同じ文。
    pub fn summary(&self) -> String {
        if self.passed {
            format!("pass ({} checks, {})", self.checks.len(), self.level.name())
        } else {
            format!("FAIL ({}/{})", self.failures().len(), self.checks.len())
        }
    }
}

/// 保存・検証の記録（C# `OutputReceipt`）。出力の改変検出に使う。
#[derive(Debug, Clone, PartialEq)]
pub struct OutputReceipt {
    pub range_id: Uuid,
    pub output_path: String,
    pub volume_serial: String,
    pub file_id: String,
    pub sha256: String,
    pub size: i64,
    pub plan_id: String,
    pub edit_revision: i32,
    pub committed_at: DateTimeOffset,
    pub verified_level: VerificationLevel,
    pub verified: bool,
    pub source_sha256: String,
}

/// 映像の選択（C# `VideoSelection`）。PTS 昇順で連続した ordinal 区間。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSelection {
    pub stream_index: i32,
    pub first_ordinal: i32,
    pub count: i32,
    pub first_pts: i64,
    pub last_end_pts: i64,
}

/// 音声の選択（C# `AudioTrackSelection`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioTrackSelection {
    pub stream_index: i32,
    pub first_ordinal: i32,
    pub count: i32,
    pub priming_ordinal: i32,
    pub priming_pts: i64,
    pub first_pts: i64,
    pub last_end_pts: i64,
    pub priming_is_presented: bool,
}

/// 1クリップ分の保存計画（C# `ExportClip`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportClip {
    pub range_id: Uuid,
    pub output_file_name: String,
    pub display_name: String,
    pub ordinal_in_list: i32,
    pub video_in_pts: i64,
    pub video_out_pts_exclusive: i64,
    pub video_frame_count: i32,
    pub video: VideoSelection,
    pub audio: Vec<AudioTrackSelection>,
    pub sample_bytes: i64,
    pub estimated_bytes: i64,
}

/// 保存トランザクションが固定する不変の計画（C# `ExportPlan`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportPlan {
    pub plan_id: String,
    pub source: SourceIdentity,
    pub index_version: i32,
    pub edit_revision: i32,
    pub movie_time_base: TimeBase,
    pub output_directory: String,
    pub clips: Vec<ExportClip>,
    pub created_at: DateTimeOffset,
}

impl ExportPlan {
    pub fn total_estimated_bytes(&self) -> i64 {
        self.clips.iter().map(|c| c.estimated_bytes).sum()
    }

    pub fn total_sample_bytes(&self) -> i64 {
        self.clips.iter().map(|c| c.sample_bytes).sum()
    }
}

/// クリップごとの保存結果（C# `ExportClipResult`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportClipResult {
    pub range_id: Uuid,
    pub output_path: String,
    pub succeeded: bool,
    pub size: i64,
    pub verification: Option<VerificationReport>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    /// "used" / "fallback-single-input" / "not-requested" / null。
    pub audio_priming_mode: Option<String>,
    /// 実際に保存・標準検証したクリップ定義。
    pub effective_clip: Option<ExportClip>,
}

/// 保存実行の結果（C# `ExportRunResult`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRunResult {
    pub plan_id: String,
    pub clips: Vec<ExportClipResult>,
    pub cancelled: bool,
    pub completed_at: DateTimeOffset,
}

impl ExportRunResult {
    pub fn succeeded(&self) -> Vec<&ExportClipResult> {
        self.clips.iter().filter(|c| c.succeeded).collect()
    }

    pub fn failed(&self) -> Vec<&ExportClipResult> {
        self.clips.iter().filter(|c| !c.succeeded).collect()
    }

    pub fn all_succeeded(&self) -> bool {
        !self.clips.is_empty() && self.clips.iter().all(|c| c.succeeded)
    }
}

/// commit が確定した出力（C# `CommittedOutput`）。
#[derive(Debug, Clone, PartialEq)]
pub struct CommittedOutput {
    pub path: String,
    pub file_name: String,
    pub identity: Win32FileIdentity,
}

/// 編集状態の自動保存・復元の単位（C# `EditingSessionState`）。
#[derive(Debug, Clone, PartialEq)]
pub struct EditingSessionState {
    pub source_path: String,
    pub source: SourceIdentity,
    pub clips: Vec<ClipRangeSnapshot>,
    pub target_clip_id: Option<Uuid>,
    pub playhead_pts: i64,
    pub zoom: f64,
    pub saved_at: DateTimeOffset,
    pub schema_version: i32,
}
