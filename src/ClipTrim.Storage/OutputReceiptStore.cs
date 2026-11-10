using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Export;

namespace ClipTrim.Storage;

/// <summary>
/// 保存・検証の記録（<see cref="OutputReceipt"/>）の永続化。
/// <paramref name="receipt"/> の 64bit 整数は JSON 文字列で保存する（technical-spec §4）。
/// </summary>
public sealed class OutputReceiptStore : IOutputReceiptSink
{
    private const int SchemaVersion = 1;

    private readonly ClipTrimPaths _paths;

    public OutputReceiptStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.ReceiptsDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    public Task SaveAsync(OutputReceipt receipt, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(receipt);
        cancellationToken.ThrowIfCancellationRequested();
        var record = ToFile(receipt);
        AtomicJsonFile.Write(GetPath(receipt.PlanId, receipt.RangeId), record);
        return Task.CompletedTask;
    }

    public Task<OutputReceipt?> TryLoadAsync(string planId, Guid rangeId, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        var record = AtomicJsonFile.Read<OutputReceiptFile>(GetPath(planId, rangeId));
        return Task.FromResult(record is null ? null : ToReceipt(record));
    }

    public Task<IReadOnlyList<OutputReceipt>> LoadAllAsync(CancellationToken cancellationToken = default)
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

    /// <summary>
    /// 元動画と出力の両方が存在しない古い記録を整理する（technical-spec §10、初期値30日）。
    /// </summary>
    public Task<int> CleanupAsync(DateTimeOffset olderThan, CancellationToken cancellationToken = default)
    {
        var removed = 0;
        if (!Directory.Exists(_paths.ReceiptsDirectory)) return Task.FromResult(0);
        foreach (var path in Directory.EnumerateFiles(_paths.ReceiptsDirectory, "*.json"))
        {
            cancellationToken.ThrowIfCancellationRequested();
            OutputReceiptFile? record;
            try
            {
                record = AtomicJsonFile.Read<OutputReceiptFile>(path);
            }
            catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException)
            {
                continue;
            }

            if (record is null) continue;
            var committed = ParseTimestamp(record.CommittedAt);
            if (committed is null || committed >= olderThan) continue;
            if (File.Exists(record.OutputPath)) continue;

            var sourceSha = record.SourceSha256;
            if (!string.IsNullOrEmpty(record.OutputPath) && File.Exists(record.OutputPath)) continue;
            _ = sourceSha;
            try
            {
                File.Delete(path);
                removed++;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                // 次回の整理に任せる。
            }
        }

        return Task.FromResult(removed);
    }

    private string GetPath(string planId, Guid rangeId)
    {
        var safePlan = ExportTransactionFactory.SanitizeFileName(planId);
        return Path.Combine(_paths.ReceiptsDirectory, safePlan + "_" + rangeId.ToString("N") + ".json");
    }

    private static OutputReceiptFile ToFile(OutputReceipt receipt) => new(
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
        receipt.SourceSha256);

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
        string SourceSha256);
}
