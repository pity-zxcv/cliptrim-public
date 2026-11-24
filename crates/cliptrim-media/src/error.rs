//! media のエラー型（C# `MediaToolException` / `MediaInputException` に対応）。
//!
//! C# は例外を使い分けているが、Rust では呼び出し側が「ツール由来か入力由来か」を
//! 判別する必要がある場面（フォールバック判定など）だけを列挙子で区別する。
//! メッセージは C# と同じ日本語を維持する（CLI stderr・ログにそのまま出るため）。

use thiserror::Error;

/// 外部ツール（ffmpeg / ffprobe / mpv）の起動・実行・応答の失敗。
/// C# `MediaToolException` に対応。
#[derive(Debug, Error)]
#[error("{message}")]
pub struct MediaToolError {
    pub message: String,
    /// ツールが標準エラーへ出した内容。空のことがある。
    pub standard_error: Option<String>,
}

impl MediaToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            standard_error: None,
        }
    }

    pub fn with_stderr(message: impl Into<String>, standard_error: impl Into<String>) -> Self {
        let message = message.into();
        let standard_error = standard_error.into();
        let full = if standard_error.trim().is_empty() {
            message
        } else {
            format!("{message}\n{standard_error}")
        };
        Self {
            message: full,
            standard_error: Some(standard_error),
        }
    }
}

/// media の失敗。
#[derive(Debug, Error)]
pub enum MediaError {
    /// 外部ツール由来（C# `MediaToolException`）。
    #[error("{0}")]
    Tool(#[from] MediaToolError),

    /// 入力ファイルが読み取り対象として存在しない・扱えない（C# `MediaInputException`）。
    #[error("{0}")]
    Input(String),

    /// core の失敗（索引構築の整合性違反など）。
    #[error("{0}")]
    Core(#[from] cliptrim_core::ClipTrimError),

    /// I/O 由来（MediaInputException と同等に扱う）。
    #[error("I/O に失敗しました: {0}")]
    Io(#[from] std::io::Error),
}

impl MediaError {
    /// C# `MediaInputException` を作る。
    pub fn input(message: impl Into<String>) -> Self {
        Self::Input(message.into())
    }

    /// C# `MediaToolException` を作る。
    pub fn tool(message: impl Into<String>) -> Self {
        Self::Tool(MediaToolError::new(message))
    }

    /// C# `MediaToolException(message, standardError)` を作る。
    pub fn tool_with_stderr(message: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self::Tool(MediaToolError::with_stderr(message, stderr))
    }
}

pub type MediaResult<T> = std::result::Result<T, MediaError>;
