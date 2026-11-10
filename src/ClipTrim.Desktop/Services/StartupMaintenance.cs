using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;
using ClipTrim.Storage;

namespace ClipTrim.Desktop.Services;

/// <summary>起動時の後片付けの結果。UI は未完成出力の一覧を案内表示に使う。</summary>
internal sealed record StartupMaintenanceReport(
    int LogFilesRemoved,
    long LogTotalBytes,
    ReceiptCleanupReport Receipts,
    ResidualOutputScan Residuals,
    long ElapsedMilliseconds)
{
    /// <summary>ログに残す 1 行の要約。</summary>
    public string Summary =>
        "startup maintenance: logs削除 " + LogFilesRemoved.ToString(System.Globalization.CultureInfo.InvariantCulture) + " 件"
        + "（合計 " + LogTotalBytes.ToString(System.Globalization.CultureInfo.InvariantCulture) + " bytes）"
        + " / " + Receipts.Summary
        + " / " + Residuals.Summary
        + " / " + ElapsedMilliseconds.ToString(System.Globalization.CultureInfo.InvariantCulture) + " ms";
}

/// <summary>
/// 起動時に一度だけ行う後片付け（technical-spec §8 の未完成出力の案内、§10 のログ容量と receipt 整理）。
/// <para>
/// どの処理も失敗しても起動は止めない。ファイルは勝手に消さない（未完成出力の削除は
/// <see cref="CleanupResidualsAsync"/> を利用者の確認後に呼ぶ）。
/// </para>
/// <para>
/// 使い方（ホスト側の配線は 1 行）。
/// <code>_ = StartupMaintenance.RunAsync();</code>
/// 何度呼んでも同じ 1 回の結果を返す。<see cref="Completed"/> で結果を受け取れるほか、
/// <see cref="LastReport"/> からも読める。処理は短い（ログ・receipt のディレクトリ列挙と
/// journal の読み込みだけで、動画の中身は読まない）。
/// </para>
/// </summary>
internal static class StartupMaintenance
{
    private static readonly object Gate = new();
    private static Task<StartupMaintenanceReport>? _running;

    /// <summary>直近の結果。未実行のときは null。</summary>
    public static StartupMaintenanceReport? LastReport { get; private set; }

    /// <summary>後片付けが終わったときに 1 回だけ発生する（UI スレッドへは呼び出し側で渡す）。</summary>
    public static event EventHandler<StartupMaintenanceReport>? Completed;

    /// <summary>一度だけ実行する。2 回目以降は最初の結果を返す。</summary>
    public static Task<StartupMaintenanceReport> RunAsync(
        ISessionStore? sessions = null,
        ClipTrimPaths? paths = null,
        CancellationToken cancellationToken = default)
    {
        lock (Gate)
        {
            return _running ??= Task.Run(() => RunCoreAsync(sessions, paths, cancellationToken), cancellationToken);
        }
    }

    /// <summary>
    /// 検出済みの未完成出力を、利用者が承認した分だけ削除する（<see cref="ResidualOutputScanner.DeleteApprovedAsync"/>）。
    /// 削除直前に journal と実体の一致を再確認するため、差し替えられたファイルは消さない。
    /// </summary>
    public static async Task<ResidualCleanupResult> CleanupResidualsAsync(
        IReadOnlyCollection<string> approvedPaths,
        ClipTrimPaths? paths = null,
        CancellationToken cancellationToken = default)
    {
        var resolvedPaths = paths ?? ClipTrimPaths.Default;
        var journal = new ExportJournal(resolvedPaths);
        var scanner = new ResidualOutputScanner(resolvedPaths, journal);
        var result = await scanner.DeleteApprovedAsync(approvedPaths, cancellationToken).ConfigureAwait(false);
        Log.Write($"residual cleanup: deleted={result.Deleted} freed={result.FreedBytes} failed={result.Failed.Count}");
        foreach (var path in result.Failed)
        {
            Log.Write("residual cleanup: 削除できません " + path);
        }

        return result;
    }

    private static async Task<StartupMaintenanceReport> RunCoreAsync(
        ISessionStore? sessions,
        ClipTrimPaths? paths,
        CancellationToken cancellationToken)
    {
        var stopwatch = System.Diagnostics.Stopwatch.StartNew();
        var resolvedPaths = paths ?? ClipTrimPaths.Default;

        // 1) ログ: 前回終了時までの超過分を片付ける（書き込み時にも自動で確認する）。
        var logRemoved = 0;
        long logTotal = 0;
        try
        {
            logRemoved = Log.TrimToLimit();
            logTotal = Log.TotalBytes;
        }
        catch (Exception ex)
        {
            Log.WriteException("startup: ログの整理に失敗", ex);
        }

        // 2) receipt: 元動画と出力が存在しない古い記録を 30 日後に整理する。
        ReceiptCleanupReport receipts;
        try
        {
            var maintenance = new ReceiptMaintenanceService(new OutputReceiptStore(resolvedPaths));
            receipts = await maintenance.CleanupAsync(message => Log.Write("startup: " + message), cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            Log.WriteException("startup: receipt の整理に失敗", ex);
            receipts = new ReceiptCleanupReport(0, 0, 0, 0, 0, 0, Array.Empty<string>(), DateTimeOffset.Now - ReceiptMaintenanceService.DefaultRetention);
        }

        // 3) 前回の未完成出力の検出（消さない。案内だけ）。
        ResidualOutputScan residuals;
        try
        {
            var journal = new ExportJournal(resolvedPaths);
            var storage = new StorageInspector(journal);
            var sessionStore = sessions ?? new SessionStore(resolvedPaths);
            var scanner = new ResidualOutputScanner(resolvedPaths, journal, storage, sessionStore);
            residuals = await scanner.ScanAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            Log.WriteException("startup: 未完成出力の検出に失敗", ex);
            residuals = new ResidualOutputScan(Array.Empty<ResidualOutputFile>(), Array.Empty<string>(), new[] { ex.Message });
        }

        stopwatch.Stop();
        var report = new StartupMaintenanceReport(logRemoved, logTotal, receipts, residuals, stopwatch.ElapsedMilliseconds);

        // 要約（report.Summary）は Completed の購読者か RunAsync の呼び出し側が 1 回だけ記録する。
        // ここでも書くと二重になるため、ここでは内訳だけを残す。
        foreach (var file in residuals.Files)
        {
            Log.Write($"startup: 未完成出力 {file.Path} ({file.Size} bytes, {file.LastWriteTime:yyyy-MM-dd HH:mm})");
        }

        foreach (var warning in residuals.Warnings)
        {
            Log.Write("startup: " + warning);
        }

        LastReport = report;
        try
        {
            Completed?.Invoke(null, report);
        }
        catch (Exception ex)
        {
            Log.WriteException("startup: 結果通知に失敗", ex);
        }

        return report;
    }
}
