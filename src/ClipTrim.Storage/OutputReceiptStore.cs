using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Export;

namespace ClipTrim.Storage;

/// <summary>
/// 保存・検証の記録（<see cref="OutputReceipt"/>）の永続化。
/// <paramref name="receipt"/> の 64bit 整数は JSON 文字列で保存する（technical-spec §4）。
/// <para>
/// 元動画のパスは <see cref="OutputReceipt"/> の公開契約には含まれないため、この保存側で
/// 任意の追加情報として記録する（schemaVersion 1 のまま、無い記録は null として読める）。
/// 記録しておくと、起動時の整理で「元動画も出力も存在しない」ことを確認できる（technical-spec §10）。
/// </para>
/// </summary>
public sealed class OutputReceiptStore : IOutputReceiptSink
{
    private const int SchemaVersion = 1;

    private readonly ClipTrimPaths _paths;

    /// <summary>
    /// 記録の読み書きを直列化する。receipt は「読んで（source path を引き継ぎ）→ 書く」の
    /// 手順なので、途中で別の読み書きが挟まると source path が失われる。
    /// </summary>
    private readonly object _gate = new();

    public OutputReceiptStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.ReceiptsDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    public Task SaveAsync(OutputReceipt receipt, CancellationToken cancellationToken = default) =>
        SaveCoreAsync(receipt, sourcePath: null, cancellationToken);

    /// <summary>
    /// 元動画のパスも一緒に記録する。強検証後の更新など、元動画が分かる場面で使う。
    /// パスは削除可否の判断には使わない（存在確認だけに使う）。
    /// </summary>
    public Task SaveWithSourceAsync(OutputReceipt receipt, string? sourcePath, CancellationToken cancellationToken = default) =>
        SaveCoreAsync(receipt, sourcePath, cancellationToken);

    public Task<OutputReceipt?> TryLoadAsync(string planId, Guid rangeId, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        lock (_gate)
        {
            try
            {
                var record = AtomicJsonFile.Read<OutputReceiptFile>(GetPath(planId, rangeId));
                return Task.FromResult(record is null ? null : ToReceipt(record));
            }
            catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException or UnauthorizedAccessException)
            {
                // 読めない記録は「無いもの」として扱う（LoadAllAsync と同じ方針）。
                // ファイルは消さないので、削除判定側は記録不足として拒否する（fail-closed）。
                return Task.FromResult<OutputReceipt?>(null);
            }
        }
    }

    /// <summary>記録に残した元動画のパスを返す（記録が無い・旧形式のときは null）。</summary>
    public string? TryGetSourcePath(string planId, Guid rangeId)
    {
        try
        {
            lock (_gate)
            {
                var record = AtomicJsonFile.Read<OutputReceiptFile>(GetPath(planId, rangeId));
                return string.IsNullOrWhiteSpace(record?.SourcePath) ? null : record!.SourcePath;
            }
        }
        catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException)
        {
            return null;
        }
    }

    public Task<IReadOnlyList<OutputReceipt>> LoadAllAsync(CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            var receipts = new List<OutputReceipt>();
            if (!Directory.Exists(_paths.ReceiptsDirectory)) return Task.FromResult<IReadOnlyList<OutputReceipt>>(receipts);
            foreach (var path in Directory.EnumerateFiles(_paths.ReceiptsDirectory, "*.json"))
            {
                cancellationToken.ThrowIfCancellationRequested();
                try
                {
                    var record = AtomicJsonFile.Read<OutputReceiptFile>(path);
                    if (record is not null) receipts.Add(ToReceipt(record));
                }
                catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException)
                {
                    // 読めない記録は無視する（保存の成功判定には使わない）。
                }
            }

            return Task.FromResult<IReadOnlyList<OutputReceipt>>(receipts);
        }
    }

    /// <summary>
    /// 元動画と出力の両方が存在しない古い記録を整理する（technical-spec §10、初期値30日）。
    /// 詳細な理由が必要な場合は <see cref="CleanupWithReportAsync"/> を使う。
    /// </summary>
    public async Task<int> CleanupAsync(DateTimeOffset olderThan, CancellationToken cancellationToken = default)
    {
        var report = await CleanupWithReportAsync(olderThan, cancellationToken).ConfigureAwait(false);
        return report.Removed;
    }

    /// <summary>
    /// 整理の判断材料まで返す版。削除するのは次のすべてを満たす記録だけ:
    /// <list type="number">
    /// <item>記録の <c>CommittedAt</c> が読めて、基準時刻より前（新しい記録は消さない）。</item>
    /// <item><c>CommittedAt</c> が未来でない（時計ずれの記録は判断できないので残す）。</item>
    /// <item>出力パスが存在しない（ファイルもディレクトリも無い）。</item>
    /// <item>元動画のパスが記録されている場合は、その元動画も存在しない。
    /// 記録が無い旧形式は、出力が無いことだけを条件にする（動画そのものには触らない記録の整理のため）。</item>
    /// </list>
    /// 壊れた JSON・必須項目が読めない記録は消さない。削除に失敗した記録も残す（次回に回す）。
    /// </summary>
    public Task<ReceiptCleanupReport> CleanupWithReportAsync(DateTimeOffset olderThan, CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            return CleanupCoreAsync(olderThan, cancellationToken);
        }
    }

    private Task<ReceiptCleanupReport> CleanupCoreAsync(DateTimeOffset olderThan, CancellationToken cancellationToken)
    {
        var removedPaths = new List<string>();
        var scanned = 0;
        var keptOutputExists = 0;
        var keptSourceExists = 0;
        var keptTooNew = 0;
        var keptUnreadable = 0;
        if (!Directory.Exists(_paths.ReceiptsDirectory))
        {
            return Task.FromResult(new ReceiptCleanupReport(0, 0, 0, 0, 0, 0, removedPaths, olderThan));
        }

        foreach (var path in Directory.EnumerateFiles(_paths.ReceiptsDirectory, "*.json"))
        {
            cancellationToken.ThrowIfCancellationRequested();
            scanned++;
            OutputReceiptFile? record;
            try
            {
                record = AtomicJsonFile.Read<OutputReceiptFile>(path);
            }
            catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException or UnauthorizedAccessException)
            {
                keptUnreadable++;
                continue;
            }

            if (record is null
                || string.IsNullOrWhiteSpace(record.OutputPath)
                || ParseTimestamp(record.CommittedAt) is not { } committed)
            {
                keptUnreadable++;
                continue;
            }

            if (committed > DateTimeOffset.Now)
            {
                // 時計ずれ・改変。判断できない記録は残す。
                keptUnreadable++;
                continue;
            }

            if (committed >= olderThan)
            {
                keptTooNew++;
                continue;
            }

            if (File.Exists(record.OutputPath) || Directory.Exists(record.OutputPath))
            {
                keptOutputExists++;
                continue;
            }

            if (!string.IsNullOrWhiteSpace(record.SourcePath) && File.Exists(record.SourcePath))
            {
                keptSourceExists++;
                continue;
            }

            try
            {
                File.Delete(path);
                removedPaths.Add(path);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                // 次回の整理に任せる。
            }
        }

        return Task.FromResult(new ReceiptCleanupReport(
            scanned,
            removedPaths.Count,
            keptOutputExists,
            keptSourceExists,
            keptTooNew,
            keptUnreadable,
            removedPaths,
            olderThan));
    }

    private Task SaveCoreAsync(OutputReceipt receipt, string? sourcePath, CancellationToken cancellationToken)
    {
        ArgumentNullException.ThrowIfNull(receipt);
        cancellationToken.ThrowIfCancellationRequested();
        lock (_gate)
        {
            var path = GetPath(receipt.PlanId, receipt.RangeId);
            var resolvedSource = string.IsNullOrWhiteSpace(sourcePath) ? ReadExistingSourcePath(path) : Path.GetFullPath(sourcePath);
            AtomicJsonFile.Write(path, ToFile(receipt, resolvedSource));
        }

        return Task.CompletedTask;
    }

    private static string? ReadExistingSourcePath(string path)
    {
        try
        {
            var record = AtomicJsonFile.Read<OutputReceiptFile>(path);
            return string.IsNullOrWhiteSpace(record?.SourcePath) ? null : record!.SourcePath;
        }
        catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException)
        {
            return null;
        }
    }

    private string GetPath(string planId, Guid rangeId)
    {
        var safePlan = ExportTransactionFactory.SanitizeFileName(planId);
        return Path.Combine(_paths.ReceiptsDirectory, safePlan + "_" + rangeId.ToString("N") + ".json");
    }

    private static OutputReceiptFile ToFile(OutputReceipt receipt, string? sourcePath) => new(
        SchemaVersion,
        receipt.RangeId.ToString("D"),
        receipt.OutputPath,
        receipt.VolumeSerial,
        receipt.FileId,
        receipt.Sha256,
        receipt.Size.ToString(CultureInfo.InvariantCulture),
        receipt.PlanId,
        receipt.EditRevision,
        receipt.CommittedAt.ToString("O", CultureInfo.InvariantCulture),
        receipt.VerifiedLevel.ToString(),
        receipt.Verified,
        receipt.SourceSha256,
        sourcePath);

    private static OutputReceipt ToReceipt(OutputReceiptFile file) => new(
        Guid.TryParse(file.RangeId, out var rangeId) ? rangeId : Guid.Empty,
        file.OutputPath,
        file.VolumeSerial,
        file.FileId,
        file.Sha256,
        ParseLong(file.Size),
        file.PlanId,
        file.EditRevision,
        ParseTimestamp(file.CommittedAt) ?? DateTimeOffset.MinValue,
        Enum.TryParse<VerificationLevel>(file.VerifiedLevel, out var level) ? level : VerificationLevel.Standard,
        file.Verified,
        file.SourceSha256);

    private static long ParseLong(string? text) =>
        long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value) ? value : 0;

    private static DateTimeOffset? ParseTimestamp(string? text) =>
        DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var value) ? value : null;

    /// <summary>receipt の保存形式。末尾の <see cref="SourcePath"/> は後から足した任意項目。</summary>
    private sealed record OutputReceiptFile(
        int SchemaVersion,
        string RangeId,
        string OutputPath,
        string VolumeSerial,
        string FileId,
        string Sha256,
        string Size,
        string PlanId,
        int EditRevision,
        string CommittedAt,
        string VerifiedLevel,
        bool Verified,
        string SourceSha256,
        string? SourcePath = null);
}
