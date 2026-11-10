using System.Text.Json;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.Storage;

/// <summary>
/// 端末内の小さな設定（%LOCALAPPDATA%\ClipTrim\settings.json）。
/// 保存先のように「次回も同じ場所を使いたい」値だけを持つ。失敗しても例外にしない。
/// </summary>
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
            Directory.CreateDirectory(_paths.BaseDirectory);
            var path = Path.Combine(_paths.BaseDirectory, "settings.json");
            var temp = path + ".tmp";
            File.WriteAllText(temp, JsonSerializer.Serialize(snapshot with { SchemaVersion = 1 }, JsonOptions));
            File.Move(temp, path, overwrite: true);
        }
        catch (Exception)
        {
            // 設定が書けなくてもアプリの動作は続ける（次回は既定の保存先に戻る）。
        }

        return Task.CompletedTask;
    }

    private static AppSettingsFile Load(ClipTrimPaths paths)
    {
        try
        {
            var path = Path.Combine(paths.BaseDirectory, "settings.json");
            if (!File.Exists(path)) return new AppSettingsFile();
            var json = File.ReadAllText(path);
            return JsonSerializer.Deserialize<AppSettingsFile>(json, JsonOptions) ?? new AppSettingsFile();
        }
        catch (Exception)
        {
            return new AppSettingsFile();
        }
    }

    private sealed record AppSettingsFile
    {
        public int SchemaVersion { get; init; } = 1;

        public string? LastOutputDirectory { get; init; }
    }
}
