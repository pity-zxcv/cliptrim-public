namespace ClipTrim.Media;

/// <summary>
/// 外部ツール（ffmpeg / ffprobe / mpv）の起動・実行・応答に失敗したことを表す。
/// 呼び出し側はメッセージをそのまま通知帯や詳細欄へ出せるが、パスや引数を含みうるため
/// 利用者の同意なく外部へ送信しない（technical-spec §10）。
/// </summary>
public sealed class MediaToolException : Exception
{
    public MediaToolException(string message)
        : base(message)
    {
    }

    public MediaToolException(string message, Exception innerException)
        : base(message, innerException)
    {
    }

    public MediaToolException(string message, string standardError, Exception? innerException = null)
        : base(message + (string.IsNullOrWhiteSpace(standardError) ? string.Empty : Environment.NewLine + standardError), innerException)
    {
        StandardError = standardError;
    }

    /// <summary>ツールが標準エラーへ出した内容。空のことがある。</summary>
    public string? StandardError { get; }
}

/// <summary>入力ファイルが読み取り対象として存在しない、または扱えない状態であることを表す。</summary>
public sealed class MediaInputException : Exception
{
    public MediaInputException(string message)
        : base(message)
    {
    }

    public MediaInputException(string message, Exception innerException)
        : base(message, innerException)
    {
    }
}
