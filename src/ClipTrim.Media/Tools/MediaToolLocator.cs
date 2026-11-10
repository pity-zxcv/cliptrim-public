using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text;

namespace ClipTrim.Media.Tools;

/// <summary>解決するツールの種類。</summary>
public enum MediaToolKind
{
    Ffmpeg = 0,
    Ffprobe = 1,
    Mpv = 2,
}

/// <summary>ツールをどの探索段階で見つけたか。ログと詳細表示に使う。</summary>
public enum MediaToolSource
{
    /// <summary>環境変数 CLIPTRIM_TOOLS_DIR で明示されたディレクトリー。</summary>
    EnvironmentOverride = 0,

    /// <summary>アプリの exe と同じ場所の tools フォルダー（配布物の同梱物）。</summary>
    ApplicationDirectory = 1,

    /// <summary>%LOCALAPPDATA%\ClipTrim\tools。</summary>
    LocalAppData = 2,

    /// <summary>PATH 上のもの。</summary>
    PathEnvironment = 3,

    /// <summary>既知のインストール先（mpv の Program Files など）。</summary>
    WellKnownLocation = 4,
}

/// <summary>解決したツールの実体とバージョン。</summary>
public sealed record MediaTool(string Name, string ExecutablePath, string Version, MediaToolSource Source)
{
    public override string ToString() => $"{Name} {Version} ({ExecutablePath}) [{Source}]";
}

/// <summary>
/// ffmpeg / ffprobe / mpv の解決。
/// <para>
/// アプリが同梱する既知バージョンを優先し、PATH の別バージョンへ無断で切り替えない（technical-spec §3）。
/// 探索順は 環境変数 → アプリの tools → %LOCALAPPDATA%\ClipTrim\tools → PATH → 既知のインストール先。
/// </para>
/// </summary>
public sealed class MediaToolLocator
{
    /// <summary>開発時・テスト時に同梱ツールの置き場所を差し替える環境変数。</summary>
    public const string ToolsDirectoryEnvironmentVariable = "CLIPTRIM_TOOLS_DIR";

    /// <summary>バージョン取得のタイムアウト。</summary>
    public static readonly TimeSpan VersionQueryTimeout = TimeSpan.FromSeconds(10);

    private readonly string _applicationDirectory;
    private readonly string _localAppDataToolsDirectory;
    private readonly string _toolsOverrideDirectory;
    private readonly IReadOnlyList<string> _pathDirectories;
    private readonly IReadOnlyList<string> _wellKnownDirectories;
    private readonly ConcurrentDictionary<MediaToolKind, MediaTool?> _resolved = new();

    public MediaToolLocator(
        string? applicationDirectory = null,
        string? localAppDataDirectory = null,
        string? pathVariable = null,
        string? toolsDirectoryOverride = null)
    {
        _applicationDirectory = NormalizeDirectory(applicationDirectory) ?? AppContext.BaseDirectory;
        var localAppData = NormalizeDirectory(localAppDataDirectory)
            ?? NormalizeDirectory(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData))
            ?? AppContext.BaseDirectory;
        _localAppDataToolsDirectory = Path.Combine(localAppData, "ClipTrim", "tools");
        _toolsOverrideDirectory = NormalizeDirectory(toolsDirectoryOverride)
            ?? NormalizeDirectory(Environment.GetEnvironmentVariable(ToolsDirectoryEnvironmentVariable))
            ?? string.Empty;
        _pathDirectories = SplitPathVariable(pathVariable ?? Environment.GetEnvironmentVariable("PATH"));
        _wellKnownDirectories = BuildWellKnownDirectories();
    }

    /// <summary>既定の環境から作る。</summary>
    public static MediaToolLocator CreateDefault() => new();

    /// <summary>このロケーターが探索するディレクトリー（診断・ログ用）。</summary>
    public IReadOnlyList<string> SearchDirectories(MediaToolKind kind)
    {
        var list = new List<string>();
        if (_toolsOverrideDirectory.Length > 0) list.Add(_toolsOverrideDirectory);
        list.Add(_applicationDirectory);
        list.Add(_localAppDataToolsDirectory);
        list.AddRange(_pathDirectories);
        list.AddRange(_wellKnownDirectories);
        return list;
    }

    /// <summary>実行ファイルのパスだけを解決する。見つからなければ null。</summary>
    public string? FindExecutable(MediaToolKind kind)
    {
        foreach (var candidate in EnumerateCandidates(kind))
        {
            if (File.Exists(candidate)) return candidate;
        }

        return null;
    }

    /// <summary>解決してバージョン文字列まで取得する。見つからなければ日本語メッセージで例外。</summary>
    public async Task<MediaTool> ResolveAsync(MediaToolKind kind, CancellationToken cancellationToken = default)
    {
        if (_resolved.TryGetValue(kind, out var cached))
        {
            return cached ?? throw CreateNotFound(kind);
        }

        var (path, source) = ResolvePathWithSource(kind) ?? throw CreateNotFound(kind);
        var version = await QueryVersionAsync(kind, path, cancellationToken).ConfigureAwait(false);
        var tool = new MediaTool(GetToolName(kind), path, version, source);
        _resolved[kind] = tool;
        return tool;
    }

    /// <summary>解決できた場合だけ返す。</summary>
    public async Task<MediaTool?> TryResolveAsync(MediaToolKind kind, CancellationToken cancellationToken = default)
    {
        if (FindExecutable(kind) is null) return null;
        try
        {
            return await ResolveAsync(kind, cancellationToken).ConfigureAwait(false);
        }
        catch (MediaToolException)
        {
            return null;
        }
    }

    /// <summary>バージョン取得をスキップしてパスだけを返す。</summary>
    public MediaTool ResolveWithoutVersion(MediaToolKind kind)
    {
        var (path, source) = ResolvePathWithSource(kind) ?? throw CreateNotFound(kind);
        return new MediaTool(GetToolName(kind), path, string.Empty, source);
    }

    public static string GetToolName(MediaToolKind kind) => kind switch
    {
        MediaToolKind.Ffmpeg => "ffmpeg",
        MediaToolKind.Ffprobe => "ffprobe",
        MediaToolKind.Mpv => "mpv",
        _ => throw new ArgumentOutOfRangeException(nameof(kind), kind, "未知のツール種別です"),
    };

    private (string Path, MediaToolSource Source)? ResolvePathWithSource(MediaToolKind kind)
    {
        var fileName = kind == MediaToolKind.Mpv ? "mpv.exe" : GetToolName(kind) + ".exe";

        foreach (var root in EnumerateRoots())
        {
            foreach (var relative in RelativeCandidates(kind, fileName))
            {
                var candidate = Path.Combine(root, relative);
                if (File.Exists(candidate)) return (candidate, RootSource(root, kind));
            }
        }

        foreach (var directory in _pathDirectories)
        {
            var candidate = Path.Combine(directory, fileName);
            if (File.Exists(candidate)) return (candidate, MediaToolSource.PathEnvironment);
        }

        if (kind == MediaToolKind.Mpv)
        {
            foreach (var directory in _wellKnownDirectories)
            {
                var candidate = Path.Combine(directory, "MPV Player", "mpv.exe");
                if (File.Exists(candidate)) return (candidate, MediaToolSource.WellKnownLocation);
            }
        }

        return null;
    }

    private IEnumerable<string> EnumerateRoots()
    {
        if (_toolsOverrideDirectory.Length > 0) yield return _toolsOverrideDirectory;
        yield return _applicationDirectory;
        yield return _localAppDataToolsDirectory;
    }

    private static IEnumerable<string> RelativeCandidates(MediaToolKind kind, string fileName)
    {
        if (kind == MediaToolKind.Mpv)
        {
            yield return Path.Combine("tools", "mpv", fileName);
            yield return Path.Combine("mpv", fileName);
            yield return Path.Combine("tools", fileName);
            yield return fileName;
        }
        else
        {
            yield return Path.Combine("tools", "ffmpeg", "bin", fileName);
            yield return Path.Combine("tools", "ffmpeg", fileName);
            yield return Path.Combine("ffmpeg", "bin", fileName);
            yield return Path.Combine("ffmpeg", fileName);
            yield return Path.Combine("tools", fileName);
        }
    }

    private IEnumerable<string> EnumerateCandidates(MediaToolKind kind)
    {
        var fileName = kind == MediaToolKind.Mpv ? "mpv.exe" : GetToolName(kind) + ".exe";
        foreach (var root in EnumerateRoots())
        {
            foreach (var relative in RelativeCandidates(kind, fileName))
            {
                yield return Path.Combine(root, relative);
            }
        }

        foreach (var directory in _pathDirectories)
        {
            yield return Path.Combine(directory, fileName);
        }
    }

    private MediaToolSource RootSource(string root, MediaToolKind kind)
    {
        if (_toolsOverrideDirectory.Length > 0 && string.Equals(root, _toolsOverrideDirectory, StringComparison.OrdinalIgnoreCase))
            return MediaToolSource.EnvironmentOverride;
        if (string.Equals(root, _applicationDirectory, StringComparison.OrdinalIgnoreCase))
            return MediaToolSource.ApplicationDirectory;
        if (string.Equals(root, _localAppDataToolsDirectory, StringComparison.OrdinalIgnoreCase))
            return MediaToolSource.LocalAppData;
        return _pathDirectories.Contains(root, StringComparer.OrdinalIgnoreCase)
            ? MediaToolSource.PathEnvironment
            : MediaToolSource.WellKnownLocation;
    }

    private static MediaToolException CreateNotFound(MediaToolKind kind)
    {
        var name = GetToolName(kind);
        return new MediaToolException(
            $"必要なツール {name} が見つかりません。アプリの tools フォルダー、"
            + $"%LOCALAPPDATA%\\ClipTrim\\tools、PATH のいずれにも {name}.exe がありません。"
            + $"環境変数 {ToolsDirectoryEnvironmentVariable} で場所を指定できます。");
    }

    private static async Task<string> QueryVersionAsync(MediaToolKind kind, string executablePath, CancellationToken cancellationToken)
    {
        var arguments = kind == MediaToolKind.Mpv
            ? new[] { "--version" }
            : new[] { "-hide_banner", "-version" };

        var startInfo = Internal.ProcessRunner.CreateStartInfo(executablePath, arguments);
        var capture = await Internal.ProcessRunner
            .RunToEndAsync(startInfo, VersionQueryTimeout, ProcessPriorityClass.BelowNormal, cancellationToken)
            .ConfigureAwait(false);

        var text = string.IsNullOrWhiteSpace(capture.StandardOutput) ? capture.StandardError : capture.StandardOutput;
        return ParseVersion(text);
    }

    /// <summary>
    /// バージョン表記から数値文字列だけを取り出す。
    /// ffmpeg/ffprobe は "ffmpeg version 8.1.1-full_build-www.gyan.dev Copyright ..."、
    /// mpv は "mpv v0.42.0-3-g902818753 Copyright ..." の形で1行目を返す。
    /// </summary>
    public static string ParseVersion(string versionOutput)
    {
        if (string.IsNullOrWhiteSpace(versionOutput)) return string.Empty;
        var firstLine = versionOutput.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries).FirstOrDefault() ?? string.Empty;
        var tokens = firstLine.Split(new[] { ' ', '\t' }, StringSplitOptions.RemoveEmptyEntries)
            .Select(t => t.TrimEnd(',', ';'))
            .Where(t => t.Length > 0)
            .ToArray();
        if (tokens.Length == 0) return string.Empty;

        var versionIndex = Array.FindIndex(tokens, t => string.Equals(t, "version", StringComparison.OrdinalIgnoreCase));
        if (versionIndex >= 0 && versionIndex + 1 < tokens.Length)
        {
            return TrimVersionToken(tokens[versionIndex + 1]);
        }

        // "mpv v0.42.0-..." のように先頭がツール名の場合は2番目の要素がバージョン。
        if (tokens.Length > 1 && !tokens[0].Any(char.IsDigit)) return TrimVersionToken(tokens[1]);

        return TrimVersionToken(tokens[0]);
    }

    private static string TrimVersionToken(string token)
    {
        var text = token.Trim();
        if (text.StartsWith("v", StringComparison.OrdinalIgnoreCase) && text.Length > 1 && char.IsDigit(text[1]))
        {
            text = text.Substring(1);
        }

        return text;
    }

    private static string? NormalizeDirectory(string? value)
    {
        if (string.IsNullOrWhiteSpace(value)) return null;
        var trimmed = value.Trim().Trim('"');
        try
        {
            return Path.GetFullPath(trimmed);
        }
        catch (ArgumentException)
        {
            return null;
        }
        catch (NotSupportedException)
        {
            return null;
        }
        catch (PathTooLongException)
        {
            return null;
        }
    }

    private static IReadOnlyList<string> SplitPathVariable(string? pathVariable)
    {
        if (string.IsNullOrWhiteSpace(pathVariable)) return Array.Empty<string>();
        var list = new List<string>();
        foreach (var part in pathVariable.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            var normalized = NormalizeDirectory(part);
            if (normalized is not null) list.Add(normalized);
        }

        return list;
    }

    private static IReadOnlyList<string> BuildWellKnownDirectories()
    {
        var list = new List<string>();
        void Add(string? value)
        {
            var normalized = NormalizeDirectory(value);
            if (normalized is not null && !list.Contains(normalized, StringComparer.OrdinalIgnoreCase)) list.Add(normalized);
        }

        Add(Environment.GetEnvironmentVariable("ProgramFiles"));
        Add(Environment.GetEnvironmentVariable("ProgramFiles(x86)"));
        return list;
    }
}
