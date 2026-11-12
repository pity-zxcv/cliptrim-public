namespace ClipTrim.Storage;

/// <summary>
/// アプリ専用の保存領域（technical-spec §10）。作業フォルダーが OneDrive 配下でも
/// 動画キャッシュを同期対象に増やさないよう、状態は %LOCALAPPDATA% 側に置く。
/// </summary>
/// <remarks>
/// <para>
/// 学習データ（docs/auto-cut-learning-plan.md §4.1）は <see cref="LearningDirectory"/> に置く。
/// <b>cache/ の下には置かない</b>。<see cref="CacheManager"/> は容量上限を守るために
/// 更新時刻の古いものから削除するので、そこへ学習データを置くと黙って失われる（計画書 I7）。
/// 学習データは元動画を削除した後から作り直せないため、キャッシュと同じ扱いにしてはいけない。
/// </para>
/// </remarks>
public sealed class ClipTrimPaths
{
    /// <summary>テストや開発時に保存領域のルートを差し替える環境変数。</summary>
    public const string RootPathVariable = "CLIPTRIM_DATA_DIR";

    /// <summary>学習データのディレクトリ名（計画書 §4.1）。</summary>
    public const string LearningDirectoryName = "learning";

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

        // 学習データは cache/ とは別のツリーに置く（I7）。CacheManager の削除対象に入れない。
        LearningDirectory = Path.Combine(BaseDirectory, LearningDirectoryName);
        ExamplesDirectory = Path.Combine(LearningDirectory, "examples");
        FeaturesDirectory = Path.Combine(LearningDirectory, "features");
        PendingDirectory = Path.Combine(LearningDirectory, "pending");
        ModelsDirectory = Path.Combine(LearningDirectory, "models");
    }

    public static ClipTrimPaths Default => DefaultInstance.Value;

    public string BaseDirectory { get; }

    public string SessionsDirectory { get; }

    public string ReceiptsDirectory { get; }

    public string CacheDirectory { get; }

    /// <summary>未完成 partial の記録（technical-spec §8: アプリが作ったものだけを整理対象にする）。</summary>
    public string PartialsDirectory { get; }

    public string LogsDirectory { get; }

    /// <summary>
    /// 学習データのルート（計画書 §4.1）。<see cref="CacheDirectory"/> の下ではない（I7）。
    /// 中身は M1 以降が使う。ここでは場所だけを確定させる。
    /// </summary>
    public string LearningDirectory { get; }

    /// <summary>学習例（1 録画 1 ファイル、ラベル・提案との差分）。</summary>
    public string ExamplesDirectory { get; }

    /// <summary>基礎信号（メタ JSON ＋ float32 の生配列）。</summary>
    public string FeaturesDirectory { get; }

    /// <summary>SHA 確定前の仮置き。保存成功時に features へ移す。</summary>
    public string PendingDirectory { get; }

    /// <summary>学習済みモデルと、現在使うモデルを示す active.json。</summary>
    public string ModelsDirectory { get; }

    public string JournalFilePath => Path.Combine(PartialsDirectory, "journal.json");

    /// <summary>
    /// 保存領域のディレクトリを作る。学習データの 4 つもここで作る
    /// （学習の記録は開いた直後にも書くため、初回の保存まで待たせない）。
    /// </summary>
    public void EnsureDirectories()
    {
        Directory.CreateDirectory(BaseDirectory);
        Directory.CreateDirectory(SessionsDirectory);
        Directory.CreateDirectory(ReceiptsDirectory);
        Directory.CreateDirectory(CacheDirectory);
        Directory.CreateDirectory(PartialsDirectory);

        Directory.CreateDirectory(LearningDirectory);
        Directory.CreateDirectory(ExamplesDirectory);
        Directory.CreateDirectory(FeaturesDirectory);
        Directory.CreateDirectory(PendingDirectory);
        Directory.CreateDirectory(ModelsDirectory);
    }
}
