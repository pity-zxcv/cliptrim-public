namespace ClipTrim.Storage;

/// <summary>
/// アプリ専用の保存領域（technical-spec §10）。作業フォルダーが OneDrive 配下でも
/// 動画キャッシュを同期対象に増やさないよう、状態は %LOCALAPPDATA% 側に置く。
/// </summary>
public sealed class ClipTrimPaths
{
    /// <summary>テストや開発時に保存領域のルートを差し替える環境変数。</summary>
    public const string RootPathVariable = "CLIPTRIM_DATA_DIR";

    private static readonly Lazy<ClipTrimPaths> DefaultInstance = new(() => new ClipTrimPaths());

    public ClipTrimPaths(string? baseDirectory = null)
    {
        var root = baseDirectory;
        if (string.IsNullOrWhiteSpace(root))
        {
            root = Environment.GetEnvironmentVariable(RootPathVariable);
        }

        if (string.IsNullOrWhiteSpace(root))
        {
            var localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (string.IsNullOrWhiteSpace(localAppData))
            {
                localAppData = AppContext.BaseDirectory;
            }

            root = Path.Combine(localAppData, "ClipTrim");
        }

        BaseDirectory = Path.GetFullPath(root);
        SessionsDirectory = Path.Combine(BaseDirectory, "sessions");
        ReceiptsDirectory = Path.Combine(BaseDirectory, "receipts");
        CacheDirectory = Path.Combine(BaseDirectory, "cache");
        PartialsDirectory = Path.Combine(BaseDirectory, "partials");
        LogsDirectory = Path.Combine(BaseDirectory, "logs");
    }

    public static ClipTrimPaths Default => DefaultInstance.Value;

    public string BaseDirectory { get; }

    public string SessionsDirectory { get; }

    public string ReceiptsDirectory { get; }

    public string CacheDirectory { get; }

    /// <summary>未完成 partial の記録（technical-spec §8: アプリが作ったものだけを整理対象にする）。</summary>
    public string PartialsDirectory { get; }

    public string LogsDirectory { get; }

    public string JournalFilePath => Path.Combine(PartialsDirectory, "journal.json");

    public void EnsureDirectories()
    {
        Directory.CreateDirectory(BaseDirectory);
        Directory.CreateDirectory(SessionsDirectory);
        Directory.CreateDirectory(ReceiptsDirectory);
        Directory.CreateDirectory(CacheDirectory);
        Directory.CreateDirectory(PartialsDirectory);
    }
}
