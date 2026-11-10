namespace ClipTrim.Media.Tests;

/// <summary>
/// 実素材・実ツールを使う試験の実行条件。
/// 既定ではスキップし、CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。
/// 素材のパスは CLIPTRIM_MEDIA_SAMPLE で差し替えられる。
/// </summary>
internal static class MediaTestEnvironment
{
    public const string EnableVariable = "CLIPTRIM_MEDIA_TESTS";

    public const string SamplePathVariable = "CLIPTRIM_MEDIA_SAMPLE";

    public const string DefaultSamplePath = @"D:\obs\Replay 2026-11-07 15-13-25.mp4";

    public static bool Enabled =>
        string.Equals(Environment.GetEnvironmentVariable(EnableVariable), "1", StringComparison.Ordinal);

    public static string SamplePath =>
        Environment.GetEnvironmentVariable(SamplePathVariable) is { Length: > 0 } value ? value : DefaultSamplePath;

    public static bool SampleAvailable => File.Exists(SamplePath);

    /// <summary>実素材が使える場合だけ真。理由をメッセージに出す。</summary>
    public static bool CanRunSample(out string skipReason)
    {
        if (!Enabled)
        {
            skipReason = $"環境変数 {EnableVariable}=1 が設定されていないためスキップしました。";
            return false;
        }

        if (!SampleAvailable)
        {
            skipReason = $"実素材が見つかりません: {SamplePath}";
            return false;
        }

        skipReason = string.Empty;
        return true;
    }

    public static string CacheRoot => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "ClipTrim",
        "cache");
}
