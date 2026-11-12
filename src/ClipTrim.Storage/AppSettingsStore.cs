using System.Text.Json;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.Storage;

/// <summary>
/// 端末内の小さな設定（%LOCALAPPDATA%\ClipTrim\settings.json）。
/// 保存先のように「次回も同じ場所を使いたい」値だけを持つ。失敗しても例外にしない。
/// </summary>
/// <remarks>
/// <para>
/// 保存は <see cref="AtomicJsonFile"/>（一時ファイル → flush → 置換）で行う。以前は
/// <c>File.WriteAllText</c> と <c>File.Move(overwrite: true)</c> を直に使っていたため、
/// 書き込み途中で落ちると settings.json が途中までの JSON になっていた。自動化レベルなど、
/// 失うと学習の前提が変わる値をここへ載せる予定なので、他の保存経路と同じ原子性に揃える
/// （docs/auto-cut-learning-plan.md §2 A5）。
/// </para>
/// <para>
/// 失敗は例外にせず <see cref="Log"/> へ流す。既定の保存先に戻るだけで、アプリの動作は続く。
/// </para>
/// </remarks>
public sealed class AppSettingsStore : IAppSettingsStore
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    private readonly object _gate = new();
    private readonly ClipTrimPaths _paths;
    private AppSettingsFile _file;

    public AppSettingsStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        _file = Load(_paths);
    }

    /// <summary>
    /// 保存の失敗を伝える先（ホストがログへ差し込む）。null のときは何もしない。
    /// Storage はログの実装を持たないので、呼び出し側から受け取る。
    /// </summary>
    public Action<string>? Log { get; set; }

    public string? LastOutputDirectory
    {
        get
        {
            lock (_gate) return string.IsNullOrWhiteSpace(_file.LastOutputDirectory) ? null : _file.LastOutputDirectory;
        }
    }

    public void SetLastOutputDirectory(string? directory)
    {
        lock (_gate) _file = _file with { LastOutputDirectory = string.IsNullOrWhiteSpace(directory) ? null : directory };
    }

    public Task SaveAsync(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        AppSettingsFile snapshot;
        lock (_gate) snapshot = _file;
        try
        {
            // 100ms 程度しか待たない atomic 置換は、UI スレッドで待っても編集を止めない。
            // 既存の settings.json と同じ表記（インデント・非 ASCII そのまま）を保つ。
            AtomicJsonFile.Write(SettingsPath(_paths), snapshot with { SchemaVersion = 1 }, JsonOptions);
        }
        catch (Exception exception)
        {
            // 設定が書けなくてもアプリの動作は続ける（次回は既定の保存先に戻る）。
            // 原因だけは残す。握り潰すと「保存先が覚えられない」報告の切り分けができない。
            Log?.Invoke($"settings: 保存できませんでした ({Path.GetFileName(SettingsPath(_paths))}): {exception.GetType().Name}: {exception.Message}");
        }

        return Task.CompletedTask;
    }

    private static string SettingsPath(ClipTrimPaths paths) => Path.Combine(paths.BaseDirectory, "settings.json");

    private static AppSettingsFile Load(ClipTrimPaths paths)
    {
        try
        {
            var path = SettingsPath(paths);
            if (!File.Exists(path)) return new AppSettingsFile();
            var json = File.ReadAllText(path);
            return JsonSerializer.Deserialize<AppSettingsFile>(json, JsonOptions) ?? new AppSettingsFile();
        }
        catch (Exception)
        {
            // 壊れた設定は既定値で開き直す（設定は再設定できるので、消さずに上書きで回復させる）。
            return new AppSettingsFile();
        }
    }

    private sealed record AppSettingsFile
    {
        public int SchemaVersion { get; init; } = 1;

        public string? LastOutputDirectory { get; init; }
    }
}
