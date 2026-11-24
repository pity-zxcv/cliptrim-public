//! 入力適格性（C# `ClipTrim.Core.Eligibility`）。
//! 拡張子や K フラグだけで受け入れず、ランダムアクセス構造を確認する（technical-spec §5）。
//!
//! serde は C# CLI の probe/index 出力と同じ形:
//! `{ "isSupported": bool, "issues": [{ "code", "severity", "message" }] }`
//! severity は列挙名（"Info" / "Warning" / "Blocking"）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EligibilitySeverity {
    Info = 0,
    Warning = 1,
    Blocking = 2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EligibilityIssue {
    pub code: String,
    pub severity: EligibilitySeverity,
    pub message: String,
}

impl EligibilityIssue {
    pub fn new(
        code: impl Into<String>,
        severity: EligibilitySeverity,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            message: message.into(),
        }
    }
}

/// 入力適格性の判定結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EligibilityResult {
    pub is_supported: bool,
    #[serde(default)]
    pub issues: Vec<EligibilityIssue>,
}

impl EligibilityResult {
    pub fn new(is_supported: bool, issues: Vec<EligibilityIssue>) -> Self {
        Self {
            is_supported,
            issues,
        }
    }

    /// 保存を止める問題。
    pub fn blocking(&self) -> impl Iterator<Item = &EligibilityIssue> {
        self.issues
            .iter()
            .filter(|i| i.severity == EligibilitySeverity::Blocking)
    }

    /// 警告（続行できるが画面へ出す）。
    pub fn warnings(&self) -> impl Iterator<Item = &EligibilityIssue> {
        self.issues
            .iter()
            .filter(|i| i.severity == EligibilitySeverity::Warning)
    }

    /// C# `EligibilityResult.Supported(...)`。
    pub fn supported(issues: Vec<EligibilityIssue>) -> Self {
        Self::new(true, issues)
    }

    /// C# `EligibilityResult.Unsupported(...)`。渡した issue に加えて
    /// `unsupported`（Blocking）を付ける。
    pub fn unsupported(mut issues: Vec<EligibilityIssue>) -> Self {
        issues.push(EligibilityIssue::new(
            "unsupported",
            EligibilitySeverity::Blocking,
            "対象外",
        ));
        Self::new(false, issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_matches_csharp_cli() {
        let result = EligibilityResult::supported(vec![EligibilityIssue::new(
            "b-frames",
            EligibilitySeverity::Warning,
            "B フレームあり",
        )]);
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["isSupported"], true);
        assert_eq!(json["issues"][0]["severity"], "Warning");
        assert_eq!(json["issues"][0]["code"], "b-frames");
        let back: EligibilityResult = serde_json::from_value(json).unwrap();
        assert_eq!(back, result);
    }

    #[test]
    fn unsupported_appends_blocking() {
        let result = EligibilityResult::unsupported(vec![]);
        assert!(!result.is_supported);
        assert_eq!(result.blocking().count(), 1);
    }
}
