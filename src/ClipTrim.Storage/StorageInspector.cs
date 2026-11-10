using ClipTrim.Core.Abstractions;

namespace ClipTrim.Storage;

/// <summary>
/// 保存先の空き容量・書き込み可否・前回の未完成出力の案内（<see cref="IStorageService"/> の実装）。
/// 見積もりは絶対保証ではないため、書き込み中の容量不足は保存側で別途失敗として扱う（technical-spec §8.3）。
/// </summary>
public sealed class StorageInspector : IStorageService
{
    private readonly ExportJournal? _journal;

    public StorageInspector(ExportJournal? journal = null)
    {
        _journal = journal;
    }

    /// <summary>初期保存先: 元動画と同じフォルダーの Clips（ui-spec §6）。</summary>
    public string GetDefaultOutputDirectory(string sourcePath)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourcePath);
        var directory = Path.GetDirectoryName(Path.GetFullPath(sourcePath));
        if (string.IsNullOrEmpty(directory)) throw new ArgumentException("元動画のフォルダーを特定できません", nameof(sourcePath));
        return Path.Combine(directory, "Clips");
    }

    public Task EnsureDirectoryAsync(string outputDirectory, CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(outputDirectory);
        cancellationToken.ThrowIfCancellationRequested();
        Directory.CreateDirectory(outputDirectory);
        return Task.CompletedTask;
    }

    public Task<StorageStatus> InspectAsync(string outputDirectory, long requiredBytes, CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(outputDirectory);
        if (requiredBytes < 0) throw new ArgumentOutOfRangeException(nameof(requiredBytes), requiredBytes, "requiredBytes must not be negative");
        cancellationToken.ThrowIfCancellationRequested();

        var fullPath = Path.GetFullPath(outputDirectory);
        var directory = FindExistingDirectory(fullPath);
        if (directory is null)
        {
            return Task.FromResult(new StorageStatus(fullPath, 0, requiredBytes, false, "保存先のドライブを特定できません"));
        }

        long freeBytes = 0;
        string? problem = null;
        try
        {
            var root = Path.GetPathRoot(directory);
            if (string.IsNullOrEmpty(root))
            {
                problem = "保存先のドライブを特定できません";
            }
            else
            {
                freeBytes = new DriveInfo(root).AvailableFreeSpace;
            }
        }
        catch (Exception exception) when (exception is IOException or ArgumentException or UnauthorizedAccessException)
        {
            problem = $"空き容量を取得できません: {exception.Message}";
        }

        var canWrite = CanWrite(directory);
        if (!canWrite) problem ??= "保存先に書き込めません（権限または読み取り専用の可能性があります）";
        else if (!File.Exists(Path.Combine(fullPath, ".")) && problem is null && freeBytes < requiredBytes)
        {
            problem = null; // 容量不足は HasEnoughSpace で判定させる。
        }

        return Task.FromResult(new StorageStatus(fullPath, freeBytes, requiredBytes, canWrite, problem));
    }

    /// <summary>アプリが作ったと確認できる残骸 partial だけを返す（technical-spec §8）。</summary>
    public Task<IReadOnlyList<string>> FindResidualPartialFilesAsync(string outputDirectory, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (_journal is null) return Task.FromResult<IReadOnlyList<string>>(Array.Empty<string>());
        var residuals = _journal.FindResidual(outputDirectory);
        return Task.FromResult(residuals);
    }

    private static string? FindExistingDirectory(string path)
    {
        var current = path;
        while (!string.IsNullOrEmpty(current))
        {
            if (Directory.Exists(current)) return current;
            current = Path.GetDirectoryName(current);
        }

        return null;
    }

    private static bool CanWrite(string directory)
    {
        var probePath = Path.Combine(directory, ".cliptrim-write-test-" + Guid.NewGuid().ToString("N") + ".tmp");
        try
        {
            using (var stream = new FileStream(probePath, FileMode.CreateNew, FileAccess.Write, FileShare.None, 1, FileOptions.DeleteOnClose))
            {
                stream.WriteByte(0);
                stream.Flush(flushToDisk: true);
            }

            return true;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }
}
