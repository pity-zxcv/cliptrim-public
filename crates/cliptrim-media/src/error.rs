//! 例外型（C# `ClipTrim.Media.MediaExceptions` + `MpvCommandException`）。
//!
//! C# では呼び出し側が例外の型で分岐する（`MpvCommandException` と
//! `MediaToolException` を別々に catch するなど）。Rust では 1 つの列挙へまとめ、
//! バリアントで同じ分岐ができるようにする。

use std::fmt;

/// メディア層の失敗。`message` は日本語の説明で、通知帯・詳細欄へそのまま出せる
/// （パスや引数を含みうるため、利用者の同意なく外部へ送信しない。technical-spec §10）。
#[derive(Debug)]
pub enum MediaError {
    /// 外部ツール（ffmpeg / ffprobe / mpv）の起動・実行・応答の失敗
    /// （C# `MediaToolException`）。
    Tool {
        /// 日本語の説明。
        message: String,
        /// ツールが標準エラーへ出した内容。空のことがある。
        standard_error: Option<String>,
    },
    /// 入力ファイルが読み取り対象として存在しない、または扱えない状態
    /// （C# `MediaInputException`）。
    Input {
        /// 日本語の説明。
        message: String,
    },
    /// mpv がコマンドを拒否した（C# `MpvCommandException`）。
    MpvCommand {
        /// 失敗したコマンドの短い表現（200 文字まで）。
        command: String,
        /// mpv が返したエラー種別（例 "property unavailable"）。
        error: String,
    },
    /// 呼び出し側が渡した中止トークンによる中止（C# `OperationCanceledException`）。
    Cancelled,
}

/// `MediaError` を返す処理の戻り値。
pub type MediaResult<T> = Result<T, MediaError>;

impl MediaError {
    /// C# `new MediaToolException(message)`。
    pub fn tool(message: impl Into<String>) -> Self {
        Self::Tool {
            message: message.into(),
            standard_error: None,
        }
    }

    /// C# `new MediaToolException(message, standardError)`。
    pub fn tool_with_stderr(message: impl Into<String>, standard_error: impl Into<String>) -> Self {
        Self::Tool {
            message: message.into(),
            standard_error: Some(standard_error.into()),
        }
    }

    /// C# `new MediaInputException(message)`。
    pub fn input(message: impl Into<String>) -> Self {
        Self::Input {
            message: message.into(),
        }
    }

    /// C# `new MpvCommandException(command, error)`。
    pub fn mpv_command(command: impl Into<String>, error: impl Into<String>) -> Self {
        Self::MpvCommand {
            command: command.into(),
            error: error.into(),
        }
    }

    /// C# `MediaToolException` か。
    pub fn is_tool(&self) -> bool {
        matches!(self, Self::Tool { .. })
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

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tool {
                message,
                standard_error,
            } => {
                // C# は message + "\n" + standardError を例外メッセージにする。
                match standard_error {
                    Some(stderr) if !stderr.trim().is_empty() => {
                        write!(f, "{message}\n{stderr}")
                    }
                    _ => write!(f, "{message}"),
                }
            }
            Self::Input { message } => write!(f, "{message}"),
            Self::MpvCommand { command, error } => {
                write!(f, "mpv のコマンド '{command}' に失敗しました: {error}")
            }
            Self::Cancelled => write!(f, "操作が中止されました"),
        }
    }
}

impl std::error::Error for MediaError {}
