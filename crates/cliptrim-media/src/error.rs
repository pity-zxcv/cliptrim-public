//! media のエラー型（C# `MediaToolException` / `MediaInputException` /
//! `MpvCommandException` / `OperationCanceledException` に対応）。
//!
//! C# は例外を使い分けているが、Rust では呼び出し側が「ツール由来か入力由来か」を
//! 判別する必要がある場面だけを列挙子で区別する。
//! メッセージは C# と同じ日本語を維持する（CLI stderr・ログ・通知帯へそのまま出るため。
//! パスや引数を含みうるので、利用者の同意なく外部へ送信しない。technical-spec §10）。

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
    Tool(#[source] MediaToolError),

    /// 入力ファイルが読み取り対象として存在しない・扱えない（C# `MediaInputException`）。
    #[error("{0}")]
    Input(String),

    /// mpv がコマンドを拒否した（C# `MpvCommandException`）。
    #[error("mpv のコマンド '{command}' に失敗しました: {error}")]
    MpvCommand {
        /// 失敗したコマンドの短い表現（200 文字まで）。
        command: String,
        /// mpv が返したエラー種別（例 "property unavailable"）。
        error: String,
    },

    /// 呼び出し側が渡した中止トークンによる中止（C# `OperationCanceledException`）。
    #[error("操作が中止されました")]
    Cancelled,

    /// core の失敗（索引構築の整合性違反・基礎信号の契約違反など）。
    #[error("{0}")]
    Core(#[from] cliptrim_core::ClipTrimError),

    /// I/O 由来（MediaInputException と同等に扱う）。
    #[error("I/O に失敗しました: {0}")]
    Io(#[from] std::io::Error),
}

impl MediaError {
    /// C# `new MediaToolException(message)` を作る。
    pub fn tool(message: impl Into<String>) -> Self {
        Self::Tool(MediaToolError::new(message))
    }

    /// C# `new MediaToolException(message, standardError)` を作る。
    pub fn tool_with_stderr(message: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self::Tool(MediaToolError::with_stderr(message, stderr))
    }

    /// C# `new MediaInputException(message)` を作る。
    pub fn input(message: impl Into<String>) -> Self {
        Self::Input(message.into())
    }

    /// C# `new MpvCommandException(command, error)` を作る。
    pub fn mpv_command(command: impl Into<String>, error: impl Into<String>) -> Self {
        Self::MpvCommand {
            command: command.into(),
            error: error.into(),
        }
    }

    /// C# `MediaToolException` か。
    pub fn is_tool(&self) -> bool {
        matches!(self, Self::Tool(_))
    }

    /// C# `MpvCommandException` か。
    pub fn is_mpv_command(&self) -> bool {
        matches!(self, Self::MpvCommand { .. })
    }

    /// 呼び出し側の中止か。
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// mpv が返したエラー種別（`MpvCommand` のときだけ）。
    pub fn mpv_error(&self) -> Option<&str> {
        match self {
            Self::MpvCommand { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl From<MediaToolError> for MediaError {
    fn from(error: MediaToolError) -> Self {
        Self::Tool(error)
    }
}

pub type MediaResult<T> = std::result::Result<T, MediaError>;
