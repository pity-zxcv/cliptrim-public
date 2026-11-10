using ClipTrim.Core.Abstractions;

namespace ClipTrim.Storage;

/// <summary>前回の未完成出力（アプリが作ったと確認できる partial）1 件。</summary>
public sealed record ResidualOutputFile(string Path, long Size, DateTimeOffset LastWriteTime, string OutputDirectory);

/// <summary>起動時の残骸走査の結果。UI は <see cref="Files"/> を案内として使い、整理は利用者の確認後に <see cref="ResidualOutputScanner.DeleteApprovedAsync"/> で行う。</summary>
public sealed record ResidualOutputScan(
    IReadOnlyList<ResidualOutputFile> Files,
    IReadOnlyList<string> ScannedDirectories,
    IReadOnlyList<string> Warnings)
{
    public bool HasResiduals => Files.Count > 0;

    public long TotalBytes => Files.Sum(file => file.Size);

    /// <summary>通知帯に出す 1 行の説明。</summary>
    public string Summary => HasResiduals
        ? "前回の未完成出力が " + Files.Count.ToString(System.Globalization.CultureInfo.InvariantCulture) + " 件あります（合計 " + FormatBytes(TotalBytes) + "）"
        : "前回の未完成出力はありません";

    internal static string FormatBytes(long bytes)
    {
        if (bytes < 1024) return bytes.ToString(System.Globalization.CultureInfo.InvariantCulture) + " B";
        if (bytes < 1024L * 1024) return (bytes / 1024.0).ToString("0.0", System.Globalization.CultureInfo.InvariantCulture) + " KiB";
        if (bytes < 1024L * 1024 * 1024) return (bytes / (1024.0 * 1024)).ToString("0.0", System.Globalization.CultureInfo.InvariantCulture) + " MiB";
        return (bytes / (1024.0 * 1024 * 1024)).ToString("0.00", System.Globalization.CultureInfo.InvariantCulture) + " GiB";
    }
}

/// <summary>残骸の整理結果。</summary>
public sealed record ResidualCleanupResult(int Deleted, long FreedBytes, IReadOnlyList<string> Failed);

/// <summary>
/// 起動時に前回の未完成出力を案内するための走査（technical-spec §8、design §7「起動時に前回の未完成出力を案内する」）。
/// <para>
/// 対象にするのは、アプリが作ったと確認できるファイルだけ。すなわち <see cref="ExportJournal"/> に
/// 記録があり、記録した volume serial / file id と実体が一致する partial だけを返す。
/// アプリ外で作られた似た名前のファイルや、記録後に差し替えられたファイルは対象にしない。
/// </para>
/// <para>
/// 走査する保存先は 2 つを合わせる。1 つは journal に記録された出力フォルダー（中断直後に確実に分かる）、
/// もう 1 つは最近のセッションの元動画から決まる既定保存先（元動画と同じフォルダーの Clips、ui-spec §6）。
/// </para>
/// <para>
/// このクラスは検出と、利用者が承認した分の削除だけを行う。起動時に勝手に消すことはしない。
/// </para>
/// </summary>
public sealed class ResidualOutputScanner
{
    /// <summary>既定で参照する最近のセッション数。</summary>
    public const int DefaultRecentSessionCount = 10;

    private readonly ExportJournal _journal;
    private readonly IStorageService _storage;
    private readonly ISessionStore? _sessions;

    public ResidualOutputScanner(
        ClipTrimPaths? paths = null,
        ExportJournal? journal = null,
        IStorageService? storage = null,
        ISessionStore? sessions = null)
    {
        var resolvedPaths = paths ?? ClipTrimPaths.Default;
        _journal = journal ?? new ExportJournal(resolvedPaths);
        _storage = storage ?? new StorageInspector(_journal);
        _sessions = sessions;
    }

    /// <summary>残骸を検出する。ファイルは消さない。</summary>
    public async Task<ResidualOutputScan> ScanAsync(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        var warnings = new List<string>();
        var directories = new List<string>();

        foreach (var entry in SafeLoadJournal(warnings))
        {
            AddDirectory(directories, entry.OutputDirectory);
        }

        if (_sessions is not null)
        {
            IReadOnlyList<EditingSessionState> recent;
            try
            {
                recent = await _sessions.LoadRecentAsync(DefaultRecentSessionCount, cancellationToken).ConfigureAwait(false);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                warnings.Add("最近のセッションを読めません: " + exception.Message);
                recent = Array.Empty<EditingSessionState>();
            }

            foreach (var state in recent)
            {
                if (string.IsNullOrWhiteSpace(state.SourcePath)) continue;
                try
                {
                    AddDirectory(directories, _storage.GetDefaultOutputDirectory(state.SourcePath));
                }
                catch (ArgumentException)
                {
                    // パスが壊れているセッションは無視する。
                }
            }
        }

        var files = new List<ResidualOutputFile>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var directory in directories)
        {
            cancellationToken.ThrowIfCancellationRequested();
            IReadOnlyList<string> residuals;
            try
            {
                residuals = await _storage.FindResidualPartialFilesAsync(directory, cancellationToken).ConfigureAwait(false);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                warnings.Add("保存先を走査できません (" + directory + "): " + exception.Message);
                continue;
            }

            foreach (var path in residuals)
            {
                if (!seen.Add(path)) continue;
                var info = CreateFileInfo(path);
                if (info is null) continue;
                files.Add(new ResidualOutputFile(path, info.Length, info.LastWriteTime, directory));
            }
        }

        return new ResidualOutputScan(files, directories, warnings);
    }

    /// <summary>
    /// 利用者が承認した分だけを削除する。削除の直前に journal の記録と実体の一致を再確認するため、
    /// 走査後に差し替えられたファイルや、アプリが作っていないファイルは削除しない。
    /// </summary>
    public async Task<ResidualCleanupResult> DeleteApprovedAsync(IReadOnlyCollection<string> approvedPaths, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(approvedPaths);
        var deleted = 0;
        var freed = 0L;
        var failed = new List<string>();
        var verifiedByDirectory = new Dictionary<string, IReadOnlyList<string>>(StringComparer.OrdinalIgnoreCase);

        foreach (var approved in approvedPaths.Distinct(StringComparer.OrdinalIgnoreCase))
        {
            cancellationToken.ThrowIfCancellationRequested();
            string fullPath;
            try
            {
                fullPath = Path.GetFullPath(approved);
            }
            catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
            {
                failed.Add(approved);
                continue;
            }

            var directory = Path.GetDirectoryName(fullPath);
            if (string.IsNullOrEmpty(directory))
            {
                failed.Add(fullPath);
                continue;
            }

            if (!verifiedByDirectory.TryGetValue(directory, out var verified))
            {
                try
                {
                    verified = _journal.FindResidual(directory);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    verified = Array.Empty<string>();
                }

                verifiedByDirectory[directory] = verified;
            }

            if (!verified.Contains(fullPath, StringComparer.OrdinalIgnoreCase))
            {
                // アプリが作ったと確認できない（または記録後に差し替えられた）ので触らない。
                failed.Add(fullPath);
                continue;
            }

            var size = CreateFileInfo(fullPath)?.Length ?? 0;
            try
            {
                File.Delete(fullPath);
                _journal.Remove(fullPath);
                verifiedByDirectory.Remove(directory);
                deleted++;
                freed += size;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                failed.Add(fullPath);
            }
        }

        await Task.CompletedTask.ConfigureAwait(false);
        return new ResidualCleanupResult(deleted, freed, failed);
    }

    private IEnumerable<ExportJournalEntry> SafeLoadJournal(List<string> warnings)
    {
        try
        {
            return _journal.Load();
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            warnings.Add("未完成出力の記録を読めません: " + exception.Message);
            return Array.Empty<ExportJournalEntry>();
        }
    }

    private static void AddDirectory(List<string> directories, string? directory)
    {
        if (string.IsNullOrWhiteSpace(directory)) return;
        string fullPath;
        try
        {
            fullPath = Path.GetFullPath(directory);
        }
        catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return;
        }

        if (directories.Contains(fullPath, StringComparer.OrdinalIgnoreCase)) return;
        directories.Add(fullPath);
    }

    private static FileInfo? CreateFileInfo(string path)
    {
        try
        {
            var info = new FileInfo(path);
            return info.Exists ? info : null;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }
}
