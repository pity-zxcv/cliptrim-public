using ClipTrim.Media.Export;
using ClipTrim.Media.Win32;

namespace ClipTrim.Storage;

/// <summary>
/// 一時ファイル（.cliptrim-partial.mp4）の作成と、正式名への上書きなし commit を行う
/// （technical-spec §8.4〜§8.6）。冪等性は「commit 済みなら何もしない」「成功扱いにしない」で担保する。
/// </summary>
public sealed class ExportTransactionFactory : IExportTransactionFactory
{
    private readonly ExportJournal? _journal;

    public ExportTransactionFactory(ExportJournal? journal = null)
    {
        _journal = journal;
    }

    public Task<IExportTransaction> BeginAsync(
        string outputDirectory,
        string planId,
        Guid rangeId,
        string desiredFileName,
        CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(outputDirectory);
        ArgumentException.ThrowIfNullOrWhiteSpace(desiredFileName);
        cancellationToken.ThrowIfCancellationRequested();

        Directory.CreateDirectory(outputDirectory);
        var safeBase = SanitizeFileName(Path.GetFileNameWithoutExtension(desiredFileName));
        var partialName = "." + safeBase + "." + rangeId.ToString("N") + "." + Guid.NewGuid().ToString("N") + ".cliptrim-partial.mp4";
        var partialPath = Path.GetFullPath(Path.Combine(outputDirectory, partialName));

        // 排他的作成: 既存ファイルがあれば失敗する（上書きしない）。
        using (var stream = new FileStream(partialPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
        {
            stream.Flush(flushToDisk: true);
        }

        try
        {
            var identity = Win32FileIdentityReader.Read(partialPath);
            _journal?.Add(new ExportJournalEntry(
                planId,
                rangeId.ToString("D"),
                Path.GetFullPath(outputDirectory),
                partialPath,
                desiredFileName,
                identity.VolumeSerial,
                identity.FileId,
                identity.Size,
                DateTimeOffset.UtcNow.ToString("O", System.Globalization.CultureInfo.InvariantCulture)));
        }
        catch
        {
            TryDelete(partialPath);
            throw;
        }

        return Task.FromResult<IExportTransaction>(new ExportTransaction(partialPath, desiredFileName, _journal));
    }

    internal static string SanitizeFileName(string name)
    {
        if (string.IsNullOrWhiteSpace(name)) return "clip";
        var invalid = Path.GetInvalidFileNameChars();
        var chars = name.Trim().Select(ch => invalid.Contains(ch) ? '_' : ch).ToArray();
        var sanitized = new string(chars).Trim().TrimEnd('.');
        return sanitized.Length == 0 ? "clip" : sanitized;
    }

    internal static void TryDelete(string path)
    {
        try
        {
            if (File.Exists(path)) File.Delete(path);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            // 残骸は起動時の検出で扱う。
        }
    }
}

/// <summary>1クリップ分の保存トランザクション。</summary>
public sealed class ExportTransaction : IExportTransaction
{
    private readonly ExportJournal? _journal;
    private bool _committed;
    private bool _aborted;

    internal ExportTransaction(string partialPath, string desiredFileName, ExportJournal? journal)
    {
        PartialPath = partialPath;
        DesiredFileName = desiredFileName;
        _journal = journal;
    }

    public string PartialPath { get; }

    public string DesiredFileName { get; }

    public Task<CommittedOutput> CommitAsync(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (_committed) throw new InvalidOperationException("既に commit 済みです。");
        if (_aborted) throw new InvalidOperationException("中止済みのトランザクションは commit できません。");
        if (!File.Exists(PartialPath))
        {
            throw new IOException($"未完成の出力が見つかりません: {PartialPath}");
        }

        // FlushFileBuffers: OS の書き込みバッファをディスクへ押し出す（technical-spec §8.6）。
        using (var stream = new FileStream(PartialPath, FileMode.Open, FileAccess.ReadWrite, FileShare.Read))
        {
            stream.Flush(flushToDisk: true);
        }

        var directory = Path.GetDirectoryName(PartialPath)!;
        var fileName = DesiredFileName;
        var finalPath = Path.GetFullPath(Path.Combine(directory, fileName));
        var attempt = 0;
        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            attempt++;
            try
            {
                // overwrite: false は上書き禁止の rename（既存ファイルがあれば IOException）。
                File.Move(PartialPath, finalPath, overwrite: false);
                break;
            }
            catch (IOException) when (File.Exists(finalPath) && attempt < 1000)
            {
                fileName = MakeUniqueName(DesiredFileName, attempt + 1);
                finalPath = Path.GetFullPath(Path.Combine(directory, fileName));
            }
        }

        var identity = Win32FileIdentityReader.Read(finalPath);
        _journal?.Remove(PartialPath);
        _committed = true;
        return Task.FromResult(new CommittedOutput(finalPath, Path.GetFileName(finalPath), identity));
    }

    public Task AbortAsync(CancellationToken cancellationToken = default)
    {
        if (_committed) return Task.CompletedTask;
        _aborted = true;
        ExportTransactionFactory.TryDelete(PartialPath);
        _journal?.Remove(PartialPath);
        return Task.CompletedTask;
    }

    public async ValueTask DisposeAsync()
    {
        if (!_committed) await AbortAsync().ConfigureAwait(false);
    }

    private static string MakeUniqueName(string desiredFileName, int suffix)
    {
        var extension = Path.GetExtension(desiredFileName);
        var baseName = Path.GetFileNameWithoutExtension(desiredFileName);
        return baseName + "_" + suffix.ToString(System.Globalization.CultureInfo.InvariantCulture) + extension;
    }
}
