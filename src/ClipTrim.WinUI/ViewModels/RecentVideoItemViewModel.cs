namespace ClipTrim.WinUI.ViewModels;

/// <summary>
/// 最近使った動画の1行（ui-spec §3）。名前と所在だけを持ち、外部へは送らない。
/// 開く操作は画面側のコマンド（OpenRecentCommand）が行う。
/// </summary>
public sealed class RecentVideoItemViewModel
{
    public RecentVideoItemViewModel(string path, DateTimeOffset? lastOpenedAt = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(path);
        Path = path;
        FileName = System.IO.Path.GetFileName(path);
        DirectoryName = System.IO.Path.GetDirectoryName(path) ?? string.Empty;
        LastOpenedAt = lastOpenedAt;
        LastOpenedText = lastOpenedAt is { } at
            ? at.ToLocalTime().ToString("yyyy-MM-dd HH:mm", System.Globalization.CultureInfo.InvariantCulture)
            : string.Empty;
    }

    /// <summary>元動画のフルパス（表示の主表示にはしない。ツールチップで示す）。</summary>
    public string Path { get; }

    public string FileName { get; }

    public string DirectoryName { get; }

    public DateTimeOffset? LastOpenedAt { get; }

    public string LastOpenedText { get; }

    public string TooltipText => Path;
}
