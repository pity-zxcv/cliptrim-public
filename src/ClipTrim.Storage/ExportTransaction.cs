using ClipTrim.Core;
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

        // partial より先に lease を取る。別プロセスが stale 判定を始める直前の隙間にも、
        // この範囲が実行中であることを見せる。
        var activeLeasePath = Path.Combine(
            outputDirectory,
            ".cliptrim-active-" + rangeId.ToString("N") + "-" + Guid.NewGuid().ToString("N") + ".lock");
        var activeLease = new FileStream(
            activeLeasePath,
            FileMode.CreateNew,
            FileAccess.ReadWrite,
            FileShare.None,
            1,
            FileOptions.DeleteOnClose);

        try
        {
            // 前回の保存が中断して残った、同じ範囲の partial を先に片付ける。
            // 残ったままだと出力検証の「残骸 partial なし」検査が毎回失敗し、
            // この範囲の保存と強検証が恒久的に通らなくなる（technical-spec §8）。
            RemoveStalePartials(outputDirectory, rangeId, activeLeasePath);

            // 排他的作成: 既存ファイルがあれば失敗する（上書きしない）。
            using (var stream = new FileStream(partialPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                stream.Flush(flushToDisk: true);
            }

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
            activeLease.Dispose();
            TryDelete(partialPath);
            throw;
        }

        return Task.FromResult<IExportTransaction>(new ExportTransaction(partialPath, desiredFileName, _journal, activeLease));
    }

    internal static string SanitizeFileName(string name)
    {
        if (string.IsNullOrWhiteSpace(name)) return "clip";
        var invalid = Path.GetInvalidFileNameChars();
        var chars = name.Trim().Select(ch => invalid.Contains(ch) ? '_' : ch).ToArray();
        var sanitized = new string(chars).Trim().TrimEnd('.');
        return sanitized.Length == 0 ? "clip" : sanitized;
    }

    /// <summary>
    /// 同じ範囲（rangeId を含む名前）の残った partial を片付ける。
    /// <para>
    /// 別プロセスが書きadzいている可能性があるので、排他で開けるものだけ消す
    /// （開けないものは触らない）。partial の名前には rangeId が入るので、
    /// 他の範囲の残骸には影響しない。
    /// </para>
    /// </summary>
    private void RemoveStalePartials(string outputDirectory, Guid rangeId, string ownActiveLeasePath)
    {
        var rangeTag = rangeId.ToString("N");
        string[] candidates;
        try
        {
            candidates = Directory.GetFiles(outputDirectory, "*cliptrim-partial*");
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return;
        }

        foreach (var candidate in candidates)
        {
            var name = Path.GetFileName(candidate);
            if (!name.Contains(rangeTag, StringComparison.OrdinalIgnoreCase)) continue;
            if (HasActiveLease(outputDirectory, rangeTag, ownActiveLeasePath)) continue;
            if (!TryDeleteIfUnused(candidate)) continue;
            TryDelete(candidate);
            _journal?.Remove(candidate);
        }
    }

    private static bool HasActiveLease(string outputDirectory, string rangeTag, string? ignoreLeasePath = null)
    {
        foreach (var leasePath in Directory.GetFiles(outputDirectory, ".cliptrim-active-" + rangeTag + "-*.lock"))
        {
            if (string.Equals(leasePath, ignoreLeasePath, StringComparison.OrdinalIgnoreCase)) continue;
            try
            {
                using var probe = new FileStream(leasePath, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
                TryDelete(leasePath);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                return true;
            }
        }
        return false;
    }

    /// <summary>他のプロセスが使っていない（排他で開ける）ときだけ true。</summary>
    private static bool TryDeleteIfUnused(string path)
    {
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
            return true;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            // 使用中（または権限が無い）なら消さない。
            return false;
        }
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
    private FileStream? _activeLease;
    private bool _committed;
    private bool _aborted;

    internal ExportTransaction(string partialPath, string desiredFileName, ExportJournal? journal, FileStream? activeLease = null)
    {
        PartialPath = partialPath;
        DesiredFileName = desiredFileName;
        _journal = journal;
        _activeLease = activeLease;
    }

    public string PartialPath { get; }

    public string DesiredFileName { get; }

    public Task<CommittedOutput> CommitAsync(CancellationToken cancellationToken = default) =>
        CommitAsync(null, cancellationToken);

    public async Task<CommittedOutput> CommitAsync(
        Func<CommittedOutput, CancellationToken, Task>? persistRecord,
        CancellationToken cancellationToken = default)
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
        CommittedOutput committed;
        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            attempt++;

            // rename は実体（volume serial / file id / サイズ）を変えないので、
            // partial の時点で正式名と記録の中身を確定できる。
            var identity = Win32FileIdentityReader.Read(PartialPath);
            committed = new CommittedOutput(finalPath, Path.GetFileName(finalPath), identity);

            // 記録（receipt）を rename の前に残す。rename と記録の間でプロセスが落ちても
            // 「出力があるのに記録が無い」状態にならないようにするため（technical-spec §8.6）。
            if (persistRecord is not null)
            {
                await persistRecord(committed, cancellationToken).ConfigureAwait(false);
            }

            try
            {
                // overwrite: false は上書き禁止の rename（既存ファイルがあれば IOException）。
                File.Move(PartialPath, finalPath, overwrite: false);
                break;
            }
            catch (IOException) when (File.Exists(finalPath) && attempt < 1000)
            {
                // 名前が衝突したら別名にして、記録も新しい名前で書き直す。
                fileName = MakeUniqueName(DesiredFileName, attempt + 1);
                finalPath = Path.GetFullPath(Path.Combine(directory, fileName));
            }
        }

        // rename は既に成立している。journal の後片付けに失敗しても保存自体を失敗扱いにしない。
        _committed = true;
        ReleaseLease();
        try
        {
            _journal?.Remove(PartialPath);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            // 残った記録は起動時の残骸整理が、実体の不存在を確認して削除する。
        }
        return committed;
    }

    public Task AbortAsync(CancellationToken cancellationToken = default)
    {
        if (_committed) return Task.CompletedTask;
        _aborted = true;
        try
        {
            ExportTransactionFactory.TryDelete(PartialPath);
            _journal?.Remove(PartialPath);
        }
        finally
        {
            // journal の更新失敗でも、中止した保存を実行中として残さない。
            ReleaseLease();
        }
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

    private void ReleaseLease()
    {
        _activeLease?.Dispose();
        _activeLease = null;
    }
}
