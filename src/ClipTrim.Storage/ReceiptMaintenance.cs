namespace ClipTrim.Storage;

/// <summary>receipt 整理の結果。ログと UI にそのまま出せる件数を持つ。</summary>
public sealed record ReceiptCleanupReport(
    int Scanned,
    int Removed,
    int KeptOutputExists,
    int KeptSourceExists,
    int KeptTooNew,
    int KeptUnreadable,
    IReadOnlyList<string> RemovedReceipts,
    DateTimeOffset OlderThan)
{
    /// <summary>ログ用の 1 行説明。</summary>
    public string Summary =>
        "receipt 整理: 走査 " + Scanned.ToString(System.Globalization.CultureInfo.InvariantCulture)
        + " 件 / 削除 " + Removed.ToString(System.Globalization.CultureInfo.InvariantCulture)
        + " 件 / 保持（出力あり " + KeptOutputExists.ToString(System.Globalization.CultureInfo.InvariantCulture)
        + "・元動画あり " + KeptSourceExists.ToString(System.Globalization.CultureInfo.InvariantCulture)
        + "・新しい " + KeptTooNew.ToString(System.Globalization.CultureInfo.InvariantCulture)
        + "・判断不能 " + KeptUnreadable.ToString(System.Globalization.CultureInfo.InvariantCulture)
        + "）";
}

/// <summary>
/// 起動時の receipt 整理の導線（technical-spec §10「receipt は source と出力が存在しない記録を 30 日後に整理する方針」）。
/// <para>
/// 削除条件は <see cref="OutputReceiptStore.CleanupWithReportAsync"/> に集約している。
/// 新しい記録・出力が残っている記録・元動画が残っている記録・判断できない記録は消さない。
/// 誤って有効な記録を消すと「強検証済みの証拠」が失われ、元動画の削除可否（technical-spec §9）を
/// 判断できなくなるため、条件は保守側に倒す。
/// </para>
/// </summary>
public sealed class ReceiptMaintenanceService
{
    /// <summary>整理までの保持期間（初期値 30 日）。</summary>
    public static readonly TimeSpan DefaultRetention = TimeSpan.FromDays(30);

    private readonly OutputReceiptStore _store;

    public ReceiptMaintenanceService(OutputReceiptStore? store = null, ClipTrimPaths? paths = null)
    {
        _store = store ?? new OutputReceiptStore(paths);
    }

    public TimeSpan Retention { get; init; } = DefaultRetention;

    /// <summary>現在時刻を基準に保持期間を過ぎた記録だけを整理する。</summary>
    public Task<ReceiptCleanupReport> CleanupAsync(Action<string>? log = null, CancellationToken cancellationToken = default) =>
        CleanupAsync(DateTimeOffset.Now - Retention, log, cancellationToken);

    /// <summary>基準時刻を明示して整理する（試験・診断用）。</summary>
    public async Task<ReceiptCleanupReport> CleanupAsync(DateTimeOffset olderThan, Action<string>? log = null, CancellationToken cancellationToken = default)
    {
        var report = await _store.CleanupWithReportAsync(olderThan, cancellationToken).ConfigureAwait(false);
        log?.Invoke(report.Summary);
        foreach (var path in report.RemovedReceipts)
        {
            log?.Invoke("receipt 整理で削除: " + path);
        }

        return report;
    }
}
