using System.Collections.Concurrent;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>設定の Fake。最後に選んだ保存先を保持し、SaveAsync の回数を数える。</summary>
public sealed class FakeAppSettingsStore : IAppSettingsStore
{
    private readonly ConcurrentDictionary<string, string?> _values = new(StringComparer.Ordinal);

    public string? LastOutputDirectory { get; private set; }

    public int SaveCount { get; private set; }

    public int KeepLastSeconds { get; private set; } = 30;

    public void SetKeepLastSeconds(int seconds) => KeepLastSeconds = seconds;

    public bool LevelOneNoticeShown { get; private set; }

    public void SetLevelOneNoticeShown(bool shown) => LevelOneNoticeShown = shown;

    /// <summary>SaveAsync を失敗させたいとき（永続化失敗の扱いを確認する）。</summary>
    public bool FailOnSave { get; set; }

    public void SetLastOutputDirectory(string? directory) => LastOutputDirectory = directory;

    public Task SaveAsync(CancellationToken cancellationToken = default)
    {
        if (FailOnSave) throw new IOException("設定を保存できませんでした（Fake）");
        SaveCount++;
        _values["output"] = LastOutputDirectory;
        return Task.CompletedTask;
    }

    /// <summary>保存済みの値を読む（実際の settings.json 相当）。</summary>
    public string? SavedOutputDirectory => _values.TryGetValue("output", out var value) ? value : null;
}
