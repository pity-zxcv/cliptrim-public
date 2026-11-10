using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Export;
using ClipTrim.Media.Probe;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>テスト用の一時ディレクトリ（各テストクラスで 1 つ作る）。</summary>
internal sealed class TempDirectory : IDisposable
{
    public TempDirectory(string prefix)
    {
        Root = Path.Combine(Path.GetTempPath(), prefix + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(Root);
    }

    public string Root { get; }

    public string Combine(params string[] parts) => Path.Combine(new[] { Root }.Concat(parts).ToArray());

    public void Dispose()
    {
        try
        {
            Directory.Delete(Root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }
}

/// <summary>ログのローテーション（technical-spec §10: logs 合計最大 20 MiB）。</summary>
public sealed class LogRotationTests : IDisposable
{
    private readonly TempDirectory _temp = new("cliptrim-log-");

    public void Dispose() => _temp.Dispose();

    [Fact]
    public void DefaultLimits_MatchTechnicalSpec()
    {
        using var writer = new RotatingLogWriter(_temp.Combine("logs"));
        Assert.Equal(20L * 1024 * 1024, writer.MaxTotalBytes);
        Assert.Equal(4, writer.RotatedFileCount);
        // 現在のファイル + 退避 4 本で合計上限を満たす。
        Assert.Equal(writer.MaxTotalBytes / 5, writer.MaxFileBytes);
        Assert.Equal(_temp.Combine("logs", "desktop.log"), writer.CurrentFilePath);
        Assert.Equal(_temp.Combine("logs", "desktop.1.log"), writer.GetRotatedPath(1));
        Assert.Equal(_temp.Combine("logs", "desktop.4.log"), writer.GetRotatedPath(4));
    }

    [Fact]
    public void Write_RotatesWhenFileReachesPerFileLimit()
    {
        var directory = _temp.Combine("logs");
        using var writer = new RotatingLogWriter(directory, maxTotalBytes: 4 * 1024, rotatedFileCount: 3);
        Assert.Equal(1024, writer.MaxFileBytes);

        for (var index = 0; index < 40; index++)
        {
            writer.Write("line-" + index.ToString("D4", System.Globalization.CultureInfo.InvariantCulture) + " " + new string('x', 80));
        }

        Assert.True(File.Exists(writer.CurrentFilePath), "現在のログがある");
        Assert.True(File.Exists(writer.GetRotatedPath(1)), "1 本目の退避がある");
        Assert.InRange(writer.GetTotalBytes(), 1, writer.MaxTotalBytes);
        foreach (var file in writer.GetLogFiles())
        {
            Assert.True(file.Size <= writer.MaxFileBytes, $"{file.Path} が 1 ファイル上限を超えています: {file.Size}");
        }
    }

    [Fact]
    public void Write_KeepsNewestEntries()
    {
        var directory = _temp.Combine("logs");
        using var writer = new RotatingLogWriter(directory, maxTotalBytes: 2 * 1024, rotatedFileCount: 1);

        writer.Write("FIRST-ENTRY");
        for (var index = 0; index < 40; index++)
        {
            writer.Write("fill-" + index.ToString("D3", System.Globalization.CultureInfo.InvariantCulture) + " " + new string('y', 60));
        }

        writer.Write("LAST-ENTRY");

        var all = string.Concat(writer.GetLogFiles().Where(f => f.Size > 0).Select(f => File.ReadAllText(f.Path)));
        Assert.Contains("LAST-ENTRY", all, StringComparison.Ordinal);
        // 最古の行は退避から押し出されて消えている（合計上限を守るため）。
        Assert.DoesNotContain("FIRST-ENTRY", all, StringComparison.Ordinal);
    }

    [Fact]
    public void Write_KeepsTotalUnderDefaultTwentyMiB()
    {
        var directory = _temp.Combine("logs-default");
        using var writer = new RotatingLogWriter(directory);
        var payload = new string('z', 60 * 1024); // 1 行 約 60 KiB

        var stopwatch = Stopwatch.StartNew();
        for (var index = 0; index < 400; index++) // 合計 約 24 MiB を書く
        {
            writer.Write(payload);
        }

        stopwatch.Stop();
        var total = writer.GetTotalBytes();
        Assert.Null(writer.LastError);
        Assert.True(total <= writer.MaxTotalBytes, $"logs 合計が 20 MiB を超えています: {total} bytes（{stopwatch.ElapsedMilliseconds} ms）");
        Assert.True(total > 0);
        Assert.True(writer.GetLogFiles().Count(file => file.Size > 0) >= 2, "ローテーションで複数ファイルになっている");
        foreach (var file in writer.GetLogFiles())
        {
            Assert.True(file.Size <= writer.MaxFileBytes, $"{file.Path} が 1 ファイル上限を超えています: {file.Size}");
        }
    }

    [Fact]
    public void EnsureWithinLimits_TrimsLegacySingleHugeFile()
    {
        var directory = _temp.Combine("logs-legacy");
        Directory.CreateDirectory(directory);
        using var writer = new RotatingLogWriter(directory);

        // ローテーション導入前の単一ファイル追記を模す（20 MiB を超える 1 本）。
        var legacyPath = writer.CurrentFilePath;
        using (var stream = new FileStream(legacyPath, FileMode.Create, FileAccess.Write, FileShare.None))
        {
            var chunk = new byte[1024 * 1024];
            for (var index = 0; index < 25; index++) stream.Write(chunk, 0, chunk.Length);
        }

        Assert.True(new FileInfo(legacyPath).Length > writer.MaxTotalBytes);
        var removed = writer.EnsureWithinLimits();

        Assert.True(removed >= 1);
        Assert.True(writer.GetTotalBytes() <= writer.MaxTotalBytes, "整理後の合計が上限を超えています: " + writer.GetTotalBytes());
    }

    [Fact]
    public void Write_TruncatesExtremelyLongEntryAndNeverExceedsLimit()
    {
        var directory = _temp.Combine("logs-long");
        using var writer = new RotatingLogWriter(directory, maxEntryBytes: 512);
        writer.Write(new string('a', 5000));

        var text = File.ReadAllText(writer.CurrentFilePath);
        Assert.Contains("省略", text, StringComparison.Ordinal);
        Assert.True(writer.GetTotalBytes() < 1024, "切り詰め後のサイズ: " + writer.GetTotalBytes());
    }

    [Fact]
    public void Write_DoesNotThrowWhenDirectoryUnavailable()
    {
        // logs の位置にファイルがある（ディレクトリを作れない）状態でもログは落ちない。
        var blocked = _temp.Combine("logs-blocked");
        File.WriteAllText(blocked, "not a directory");
        using var writer = new RotatingLogWriter(blocked);

        writer.Write("must not throw");

        Assert.NotNull(writer.LastError);
        Assert.Equal(0L, writer.GetTotalBytes());
    }

    [Fact]
    public async Task ConcurrentWriters_KeepWholeLinesAndTotalLimit()
    {
        var directory = _temp.Combine("logs-concurrent");
        using var writer = new RotatingLogWriter(directory, maxTotalBytes: 16 * 1024, rotatedFileCount: 3);
        const int threads = 4;
        const int linesPerThread = 200;
        var payload = new string('q', 90);

        var tasks = Enumerable.Range(0, threads).Select(thread => Task.Run(() =>
        {
            for (var index = 0; index < linesPerThread; index++)
            {
                writer.Write("t" + thread.ToString(System.Globalization.CultureInfo.InvariantCulture) + "-" + index.ToString("D3", System.Globalization.CultureInfo.InvariantCulture) + " " + payload);
            }
        })).ToArray();
        await Task.WhenAll(tasks);

        Assert.Null(writer.LastError);
        Assert.True(writer.GetTotalBytes() <= writer.MaxTotalBytes, "合計が上限を超えています: " + writer.GetTotalBytes());

        // 行が混ざっていないこと（1 行は必ず時刻 + メッセージの形）。
        var rows = writer.GetLogFiles()
            .Where(file => file.Size > 0)
            .SelectMany(file => File.ReadAllLines(file.Path))
            .Where(line => line.Length > 0)
            .ToList();
        Assert.NotEmpty(rows);
        foreach (var row in rows)
        {
            Assert.Matches(@"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3} t\d-\d{3} q{90}$", row);
        }
    }
}

/// <summary>receipt の整理（technical-spec §10: source と出力が無い記録を 30 日後に整理）。</summary>
public sealed class ReceiptMaintenanceTests : IDisposable
{
    private readonly TempDirectory _temp = new("cliptrim-receipt-");
    private readonly ClipTrimPaths _paths;
    private readonly OutputReceiptStore _store;

    public ReceiptMaintenanceTests()
    {
        _paths = new ClipTrimPaths(_temp.Combine("appdata"));
        _paths.EnsureDirectories();
        _store = new OutputReceiptStore(_paths);
    }

    public void Dispose() => _temp.Dispose();

    private OutputReceipt CreateReceipt(DateTimeOffset committedAt, string? outputPath = null, Guid? rangeId = null)
    {
        var id = rangeId ?? Guid.NewGuid();
        return new OutputReceipt(
            id,
            outputPath ?? _temp.Combine("clips", id.ToString("N") + ".mp4"),
            "V",
            "F",
            new string('a', 64),
            1024,
            "plan-" + id.ToString("N"),
            1,
            committedAt,
            VerificationLevel.Standard,
            true,
            new string('b', 64));
    }

    [Fact]
    public async Task Cleanup_DeletesOldReceiptWhenSourceAndOutputMissing()
    {
        var receipt = CreateReceipt(DateTimeOffset.Now.AddDays(-60));
        var missingSource = _temp.Combine("rec", "old.mp4");
        await _store.SaveWithSourceAsync(receipt, missingSource);

        var report = await _store.CleanupWithReportAsync(DateTimeOffset.Now.AddDays(-30));

        Assert.Equal(1, report.Scanned);
        Assert.Equal(1, report.Removed);
        Assert.Null(await _store.TryLoadAsync(receipt.PlanId, receipt.RangeId));
        Assert.Empty(Directory.GetFiles(_paths.ReceiptsDirectory, "*.json"));
    }

    [Fact]
    public async Task Cleanup_KeepsReceiptWhenSourceStillExists()
    {
        var source = _temp.Combine("rec", "keep.mp4");
        Directory.CreateDirectory(Path.GetDirectoryName(source)!);
        await File.WriteAllTextAsync(source, "rec");
        var receipt = CreateReceipt(DateTimeOffset.Now.AddDays(-60));
        await _store.SaveWithSourceAsync(receipt, source);

        var report = await _store.CleanupWithReportAsync(DateTimeOffset.Now.AddDays(-30));

        Assert.Equal(0, report.Removed);
        Assert.Equal(1, report.KeptSourceExists);
        Assert.NotNull(await _store.TryLoadAsync(receipt.PlanId, receipt.RangeId));
        Assert.True(File.Exists(source), "元動画には触らない");
    }

    [Fact]
    public async Task Cleanup_KeepsReceiptWhenOutputStillExists()
    {
        var receipt = CreateReceipt(DateTimeOffset.Now.AddDays(-60));
        Directory.CreateDirectory(Path.GetDirectoryName(receipt.OutputPath)!);
        await File.WriteAllTextAsync(receipt.OutputPath, "out");
        await _store.SaveAsync(receipt);

        var report = await _store.CleanupWithReportAsync(DateTimeOffset.Now.AddDays(-30));

        Assert.Equal(0, report.Removed);
        Assert.Equal(1, report.KeptOutputExists);
        Assert.NotNull(await _store.TryLoadAsync(receipt.PlanId, receipt.RangeId));
    }

    [Fact]
    public async Task Cleanup_KeepsNewReceiptEvenWhenBothMissing()
    {
        var receipt = CreateReceipt(DateTimeOffset.Now.AddDays(-5));
        await _store.SaveAsync(receipt);

        var report = await _store.CleanupWithReportAsync(DateTimeOffset.Now.AddDays(-30));

        Assert.Equal(0, report.Removed);
        Assert.Equal(1, report.KeptTooNew);
        Assert.NotNull(await _store.TryLoadAsync(receipt.PlanId, receipt.RangeId));
    }

    [Fact]
    public async Task Cleanup_KeepsCorruptAndFutureDatedRecords()
    {
        var corrupt = Path.Combine(_paths.ReceiptsDirectory, "broken.json");
        await File.WriteAllTextAsync(corrupt, "{ not json");

        var future = CreateReceipt(DateTimeOffset.Now.AddDays(400));
        await _store.SaveAsync(future);

        var report = await _store.CleanupWithReportAsync(DateTimeOffset.Now.AddDays(-30));

        Assert.Equal(0, report.Removed);
        Assert.Equal(2, report.KeptUnreadable);
        Assert.True(File.Exists(corrupt), "読めない記録は消さない");
        Assert.NotNull(await _store.TryLoadAsync(future.PlanId, future.RangeId));
    }

    [Fact]
    public async Task SaveWithSource_IsPreservedByLaterPlainSave()
    {
        var source = _temp.Combine("rec", "src.mp4");
        Directory.CreateDirectory(Path.GetDirectoryName(source)!);
        await File.WriteAllTextAsync(source, "rec");
        var receipt = CreateReceipt(DateTimeOffset.Now.AddDays(-60));
        await _store.SaveWithSourceAsync(receipt, source);

        // 強検証後の更新（SaveAsync）でも元動画のパスを失わない。
        await _store.SaveAsync(receipt with { VerifiedLevel = VerificationLevel.Strong, Verified = true });

        Assert.Equal(Path.GetFullPath(source), _store.TryGetSourcePath(receipt.PlanId, receipt.RangeId));
        var report = await _store.CleanupWithReportAsync(DateTimeOffset.Now.AddDays(-30));
        Assert.Equal(0, report.Removed);
        Assert.Equal(1, report.KeptSourceExists);
    }

    [Fact]
    public async Task MaintenanceService_UsesThirtyDaysAndLogs()
    {
        var old = CreateReceipt(DateTimeOffset.Now.AddDays(-31), outputPath: _temp.Combine("clips", "gone.mp4"));
        var recent = CreateReceipt(DateTimeOffset.Now.AddDays(-29));
        await _store.SaveAsync(old);
        await _store.SaveAsync(recent);

        var messages = new List<string>();
        var service = new ReceiptMaintenanceService(_store);
        var report = await service.CleanupAsync(messages.Add);

        Assert.Equal(TimeSpan.FromDays(30), service.Retention);
        Assert.Equal(1, report.Removed);
        Assert.Contains(messages, message => message.Contains("receipt 整理", StringComparison.Ordinal));
        Assert.Null(await _store.TryLoadAsync(old.PlanId, old.RangeId));
        Assert.NotNull(await _store.TryLoadAsync(recent.PlanId, recent.RangeId));
    }
}

/// <summary>起動時の未完成出力の案内（technical-spec §8、design §7）。</summary>
public sealed class ResidualOutputScannerTests : IDisposable
{
    private readonly TempDirectory _temp = new("cliptrim-residual-");
    private readonly ClipTrimPaths _paths;
    private readonly ExportJournal _journal;
    private readonly StorageInspector _inspector;
    private readonly SessionStore _sessions;
    private readonly ResidualOutputScanner _scanner;

    public ResidualOutputScannerTests()
    {
        _paths = new ClipTrimPaths(_temp.Combine("appdata"));
        _paths.EnsureDirectories();
        _journal = new ExportJournal(_paths);
        _inspector = new StorageInspector(_journal);
        _sessions = new SessionStore(_paths);
        _scanner = new ResidualOutputScanner(_paths, _journal, _inspector, _sessions);
    }

    public void Dispose() => _temp.Dispose();

    private async Task<string> CreatePartialAsync(string outputDirectory, int bytes = 32)
    {
        var factory = new ExportTransactionFactory(_journal);
        var transaction = await factory.BeginAsync(outputDirectory, "plan", Guid.NewGuid(), "clip.mp4");
        await File.WriteAllBytesAsync(transaction.PartialPath, new byte[bytes]);
        return transaction.PartialPath;
    }

    [Fact]
    public async Task Scan_FindsJournaledPartialAndReportsSize()
    {
        var outputDirectory = _temp.Combine("out");
        var partial = await CreatePartialAsync(outputDirectory, bytes: 64);

        var scan = await _scanner.ScanAsync();

        var file = Assert.Single(scan.Files);
        Assert.Equal(partial, file.Path);
        Assert.Equal(64, file.Size);
        Assert.Equal(Path.GetFullPath(outputDirectory), file.OutputDirectory);
        Assert.True(scan.HasResiduals);
        Assert.Contains(Path.GetFullPath(outputDirectory), scan.ScannedDirectories);
        Assert.Contains("未完成出力", scan.Summary, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Scan_EmptyWhenNoResiduals()
    {
        var scan = await _scanner.ScanAsync();
        Assert.False(scan.HasResiduals);
        Assert.Equal(0, scan.TotalBytes);
        Assert.Equal("前回の未完成出力はありません", scan.Summary);
    }

    [Fact]
    public async Task Scan_IgnoresUnjournaledFilesButScansSessionOutputDirectory()
    {
        // 最近のセッションの元動画から決まる既定保存先（元動画と同じフォルダーの Clips）を走査対象にする。
        var source = _temp.Combine("rec", "Replay 2026-11-07.mp4");
        Directory.CreateDirectory(Path.GetDirectoryName(source)!);
        await File.WriteAllTextAsync(source, "rec");
        var outputDirectory = Path.Combine(Path.GetDirectoryName(source)!, "Clips");
        Directory.CreateDirectory(outputDirectory);

        // アプリが作っていない似た名前のファイル（journal に記録が無い）。
        var orphan = Path.Combine(outputDirectory, "clip.cliptrim-partial.mp4");
        await File.WriteAllTextAsync(orphan, "not ours");

        await _sessions.SaveAsync(new EditingSessionState(
            source,
            new SourceIdentity(source, "V", "F", 3, DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, ""),
            Array.Empty<ClipTrim.Core.Editing.ClipRangeSnapshot>(),
            null,
            0,
            1.0,
            DateTimeOffset.UtcNow));

        var scan = await _scanner.ScanAsync();

        Assert.Contains(Path.GetFullPath(outputDirectory), scan.ScannedDirectories);
        Assert.False(scan.HasResiduals);
        Assert.Empty(scan.Files);
        Assert.DoesNotContain(orphan, scan.Files.Select(file => file.Path));

        // 承認しても、アプリ作成分と確認できないものは削除しない。
        var cleanup = await _scanner.DeleteApprovedAsync(new[] { orphan });
        Assert.Equal(0, cleanup.Deleted);
        Assert.Single(cleanup.Failed);
        Assert.True(File.Exists(orphan));
    }

    [Fact]
    public async Task DeleteApproved_RemovesOnlyJournalVerifiedFiles()
    {
        var outputDirectory = _temp.Combine("out");
        var partial = await CreatePartialAsync(outputDirectory, bytes: 128);
        var orphan = Path.Combine(outputDirectory, "manual.cliptrim-partial.mp4");
        await File.WriteAllTextAsync(orphan, "manual");

        var scan = await _scanner.ScanAsync();
        var approved = scan.Files.Select(file => file.Path).Concat(new[] { orphan }).ToList();
        var cleanup = await _scanner.DeleteApprovedAsync(approved);

        Assert.Equal(1, cleanup.Deleted);
        Assert.Equal(128, cleanup.FreedBytes);
        Assert.Single(cleanup.Failed);
        Assert.False(File.Exists(partial));
        Assert.True(File.Exists(orphan));
        Assert.Empty(_journal.Load());
    }

    [Fact]
    public async Task DeleteApproved_DoesNotDeleteFileReplacedAfterScan()
    {
        var outputDirectory = _temp.Combine("out");
        var partial = await CreatePartialAsync(outputDirectory, bytes: 16);
        var scan = await _scanner.ScanAsync();
        Assert.Single(scan.Files);

        // 走査後にアプリ外で差し替えられた（実体 ID が変わる）。
        File.Delete(partial);
        await File.WriteAllTextAsync(partial, "replaced");

        var cleanup = await _scanner.DeleteApprovedAsync(new[] { partial });

        Assert.Equal(0, cleanup.Deleted);
        Assert.Single(cleanup.Failed);
        Assert.True(File.Exists(partial));
    }
}

/// <summary>編集中の元動画の読み取り保持（technical-spec §9）。</summary>
public sealed class SourceFileLeaseTests : IDisposable
{
    private readonly TempDirectory _temp = new("cliptrim-lease-");
    private readonly string _path;

    public SourceFileLeaseTests()
    {
        _path = _temp.Combine("Replay 2026-11-07 15-13-25.mp4");
        File.WriteAllBytes(_path, new byte[4096]);
    }

    public void Dispose() => _temp.Dispose();

    private static Exception? TryRun(Action action)
    {
        try
        {
            action();
            return null;
        }
        catch (Exception exception)
        {
            return exception;
        }
    }

    private static void AssertBlocked(Exception? exception, string what)
    {
        Assert.NotNull(exception);
        Assert.True(
            exception is IOException or UnauthorizedAccessException,
            $"{what} は共有違反で失敗するはず: {exception!.GetType().Name}: {exception.Message}");
    }

    [Fact]
    public void Acquire_HoldsReadOnlyHandleAndReportsIdentity()
    {
        using var lease = SourceFileLease.TryAcquire(_path).Lease;
        Assert.NotNull(lease);
        Assert.True(lease!.IsHeld);
        Assert.Equal(Path.GetFullPath(_path), lease.Path);
        Assert.NotNull(lease.Identity);
        Assert.Equal(4096, lease.Identity!.Size);
        Assert.True(SourceFileLease.IsHeldByThisProcess(_path));
    }

    [Fact]
    public void Lease_BlocksExternalWriteAndDelete()
    {
        using var lease = SourceFileLease.TryAcquire(_path).Lease;
        Assert.NotNull(lease);

        AssertBlocked(TryRun(() => File.AppendAllText(_path, "x")), "追記");
        AssertBlocked(TryRun(() =>
        {
            using var stream = new FileStream(_path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite);
        }), "書き込みオープン");
        AssertBlocked(TryRun(() =>
        {
            using var stream = new FileStream(_path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
        }), "読み書きオープン");
        AssertBlocked(TryRun(() => File.Delete(_path)), "削除");
        Assert.True(File.Exists(_path));
    }

    [Fact]
    public void Lease_AllowsOwnReads()
    {
        using var lease = SourceFileLease.TryAcquire(_path).Lease;
        Assert.NotNull(lease);

        // アプリ自身の読み取り（FileShare.Read で開く指紋計算・広い共有で開く検証）は止められない。
        Assert.Null(TryRun(() => Assert.Equal(4096, File.ReadAllBytes(_path).Length)));
        Assert.Null(TryRun(() =>
        {
            using var stream = new FileStream(_path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            Assert.Equal(4096, stream.Length);
        }));
        Assert.Equal(64, FileFingerprint.ComputeSha256(_path).Length);
        var identity = ClipTrim.Media.Win32.Win32FileIdentityReader.Read(_path);
        Assert.Equal(4096, identity.Size);
    }

    [Fact]
    public void AfterDispose_WriteAndDeleteArePossible()
    {
        var lease = SourceFileLease.TryAcquire(_path).Lease;
        Assert.NotNull(lease);
        lease!.Dispose();

        Assert.False(lease.IsHeld);
        Assert.Null(TryRun(() => File.AppendAllText(_path, "x")));
        Assert.Null(TryRun(() => File.Delete(_path)));
        Assert.False(File.Exists(_path));
        Assert.False(SourceFileLease.IsHeldByThisProcess(_path));
    }

    [Fact]
    public void DoubleAcquire_IsRejected()
    {
        using var first = SourceFileLease.TryAcquire(_path).Lease;
        Assert.NotNull(first);

        var second = SourceFileLease.TryAcquire(_path);

        Assert.False(second.Succeeded);
        Assert.Equal(SourceLeaseFailure.AlreadyHeld, second.Failure);
        Assert.Contains("既に", second.Message!, StringComparison.Ordinal);
    }

    [Fact]
    public void Acquire_ReportsInUseWhileAnotherHandleWrites()
    {
        // 録画中を模す: 書き込みアクセスで開いているハンドルがある。
        using var writer = new FileStream(_path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite);
        var result = SourceFileLease.TryAcquire(_path);

        Assert.False(result.Succeeded);
        Assert.Equal(SourceLeaseFailure.InUse, result.Failure);
        Assert.Contains("書き込み中", result.Message!, StringComparison.Ordinal);
    }

    [Fact]
    public void Acquire_ReportsNotFoundForMissingFile()
    {
        var result = SourceFileLease.TryAcquire(_temp.Combine("missing.mp4"));
        Assert.False(result.Succeeded);
        Assert.Equal(SourceLeaseFailure.NotFound, result.Failure);
        Assert.Contains("見つかりません", result.Message!, StringComparison.Ordinal);
    }

    [Fact]
    public void Manager_SwitchReleasesPreviousFileAndFailureLeavesNothingHeld()
    {
        var other = _temp.Combine("other.mp4");
        File.WriteAllBytes(other, new byte[8]);
        using var manager = new SourceFileLeaseManager();

        var first = manager.Acquire(_path);
        Assert.True(first.Succeeded);
        Assert.True(manager.IsHeld);
        Assert.Equal(Path.GetFullPath(_path), manager.CurrentPath);

        // 切り替え: 前のファイルは書けるようになる。
        var second = manager.Acquire(other);
        Assert.True(second.Succeeded);
        Assert.Null(TryRun(() => File.WriteAllText(_path, "released")));
        Assert.Equal(Path.GetFullPath(other), manager.CurrentPath);

        // 失敗したら保持は残らない（古い保持を残さない）。
        var failed = manager.Acquire(_temp.Combine("missing.mp4"));
        Assert.False(failed.Succeeded);
        Assert.False(manager.IsHeld);
        Assert.Null(TryRun(() => File.WriteAllText(other, "released too")));

        manager.Release();
        Assert.False(manager.IsHeld);
    }
}
