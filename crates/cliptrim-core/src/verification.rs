//! 保存出力の検証の判定ロジックが共有する型（C# `ClipTrim.Core.Verification`）。
//! 照合そのものは media 側（R4）が行い、ここには判定結果の型と集計だけを置く。

use std::fmt;

use uuid::Uuid;

use crate::identity::Timestamp;

/// 検証の強度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VerificationLevel {
    /// 通常保存時: 全対象パケットの payload 照合・時刻検査・境界復号。
    Standard = 0,
    /// 元動画の削除前: 上記に加えて出力全体の復号と再照合（technical-spec §9）。
    Strong = 1,
}

impl fmt::Display for VerificationLevel {
    /// C# `Enum.ToString()` と同じ列挙名。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => write!(f, "Standard"),
            Self::Strong => write!(f, "Strong"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

impl fmt::Display for VerificationCheckCode {
    /// C# `Enum.ToString()` と同じ列挙名。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationCheck {
    pub code: VerificationCheckCode,
    pub passed: bool,
    pub detail: String,
    pub mismatch_count: i64,
}

impl VerificationCheck {
    pub fn new(code: VerificationCheckCode, passed: bool, detail: impl Into<String>) -> Self {
        Self {
            code,
            passed,
            detail: detail.into(),
            mismatch_count: 0,
        }
    }
}

impl fmt::Display for VerificationCheck {
    /// C# `VerificationCheck.ToString()`: `{Code}: {pass|FAIL} {Detail}`。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {} {}",
            self.code,
            if self.passed { "pass" } else { "FAIL" },
            self.detail
        )
    }
}

#[derive(Debug, Clone)]
pub struct VerificationReport {
    pub completed_at: Timestamp,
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

    /// C# `VerificationReport.Summary`:
    /// `pass (N checks, Standard)` / `FAIL (f/n)`。
    pub fn summary(&self) -> String {
        if self.passed {
            format!("pass ({} checks, {})", self.checks.len(), self.level)
        } else {
            format!(
                "FAIL ({}/{})",
                self.checks.iter().filter(|c| !c.passed).count(),
                self.checks.len()
            )
        }
    }
}

/// 保存・検証の記録。出力の改変検出に使う（source との同一性には使わない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputReceipt {
    pub range_id: Uuid,
    pub output_path: String,
    pub volume_serial: String,
    pub file_id: String,
    pub sha256: String,
    pub size: i64,
    pub plan_id: String,
    pub edit_revision: i32,
    pub committed_at: Timestamp,
    pub verified_level: VerificationLevel,
    pub verified: bool,
    pub source_sha256: String,
}
