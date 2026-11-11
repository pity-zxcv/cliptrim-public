using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;
using ClipTrim.Media.Export;
using ClipTrim.Media.Win32;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>保存トランザクション・journal・残骸検出（technical-spec §8）。</summary>
public sealed class ExportTransactionTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly ExportJournal _journal;

    public ExportTransactionTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-tx-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _paths.EnsureDirectories();
        _journal = new ExportJournal(_paths);
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    [Fact]
    public async Task Commit_RenamesToFinalNameAndClearsJournal()
    {
        var outputDirectory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        var rangeId = Guid.NewGuid();

        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", rangeId, "clip01.mp4");
        Assert.True(File.Exists(transaction.PartialPath));
        Assert.Contains("cliptrim-partial", Path.GetFileName(transaction.PartialPath), StringComparison.Ordinal);
        Assert.Single(_journal.Load());

        await File.WriteAllBytesAsync(transaction.PartialPath, new byte[] { 1, 2, 3, 4 });
        var committed = await transaction.CommitAsync();

        Assert.True(File.Exists(committed.Path));
        Assert.Equal("clip01.mp4", committed.FileName);
        Assert.False(File.Exists(transaction.PartialPath));
        Assert.Empty(_journal.Load());
        Assert.Equal(4L, committed.Identity.Size);
        Assert.Equal(4L, new FileInfo(committed.Path).Length);
    }

    [Fact]
    public async Task Begin_RemovesStalePartialOfTheSameRange()
    {
        // 前回の保存が中断して残った partial があると、出力検証の「残骸 partial なし」検査が
        // 毎回失敗し、この範囲の保存と強検証が恒久的に通らなくなる。
        var outputDirectory = Path.Combine(_root, "out");
        Directory.CreateDirectory(outputDirectory);
        var factory = new ExportTransactionFactory(_journal);
        var rangeId = Guid.NewGuid();

        var stalePath = Path.Combine(outputDirectory,
            ".clip01." + rangeId.ToString("N") + "." + Guid.NewGuid().ToString("N") + ".cliptrim-partial.mp4");
        await File.WriteAllBytesAsync(stalePath, new byte[] { 9, 9, 9 });
        // プロセス中断で lease が消え、partial だけが残った状態を再現する。

        Assert.True(File.Exists(stalePath));

        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", rangeId, "clip01.mp4");

        Assert.False(File.Exists(stalePath));
        Assert.True(File.Exists(transaction.PartialPath));
        // journal にも残った partial の記録が残らない。
        Assert.Single(_journal.Load());
    }

    [Fact]
    public async Task Begin_DoesNotRemovePartialOfLiveTransaction()
    {
        var outputDirectory = Path.Combine(_root, "out-live");
        var factory = new ExportTransactionFactory(_journal);
        var rangeId = Guid.NewGuid();

        await using var first = await factory.BeginAsync(outputDirectory, "plan-1", rangeId, "first.mp4");
        await File.WriteAllBytesAsync(first.PartialPath, new byte[] { 1, 2, 3 });

        await using var second = await factory.BeginAsync(outputDirectory, "plan-1", rangeId, "second.mp4");

        Assert.True(File.Exists(first.PartialPath), "実行中の partial を別の開始処理が削除してはいけません");
        Assert.True(File.Exists(second.PartialPath));
    }

    [Fact]
    public async Task Begin_KeepsPartialOfAnotherRange()    {
        var outputDirectory = Path.Combine(_root, "out");
        Directory.CreateDirectory(outputDirectory);
        var factory = new ExportTransactionFactory(_journal);

        string otherPath;
        var other = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "other.mp4");
        otherPath = other.PartialPath;
        await File.WriteAllBytesAsync(otherPath, new byte[] { 7 });
        // ここでは DisposeAsync しない（残骸として残す）。

        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");

        Assert.True(File.Exists(otherPath));
        Assert.True(File.Exists(transaction.PartialPath));
    }

    [Fact]
    public async Task Commit_PersistsRecordBeforeRenaming()
    {
        // rename と記録の間でプロセスが落ちても「出力があるのに記録が無い」状態にならないよう、
        // 記録は rename より前に残す。
        var outputDirectory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        var rangeId = Guid.NewGuid();

        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", rangeId, "clip01.mp4");
        await File.WriteAllBytesAsync(transaction.PartialPath, new byte[] { 1, 2, 3 });

        string? recordedPath = null;
        var partialStillThere = false;
        var committed = await transaction.CommitAsync((output, _) =>
        {
            recordedPath = output.Path;
            partialStillThere = File.Exists(transaction.PartialPath);
            return Task.CompletedTask;
        });

        Assert.Equal(committed.Path, recordedPath);
        Assert.True(partialStillThere);
        Assert.True(File.Exists(committed.Path));
        Assert.False(File.Exists(transaction.PartialPath));
    }

    [Fact]
    public async Task Commit_RemainsSuccessfulWhenJournalCleanupCannotWrite()
    {
        var outputDirectory = Path.Combine(_root, "out-journal-lock");
        var factory = new ExportTransactionFactory(_journal);
        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip.mp4");
        await File.WriteAllBytesAsync(transaction.PartialPath, new byte[] { 1, 2, 3 });

        using var journalReader = new FileStream(
            _paths.JournalFilePath, FileMode.Open, FileAccess.Read, FileShare.Read);
        var committed = await transaction.CommitAsync();

        Assert.True(File.Exists(committed.Path));
        Assert.False(File.Exists(transaction.PartialPath));
    }

    [Fact]
    public async Task Commit_WhenDesiredNameExists_DoesNotOverwrite()    {
        var outputDirectory = Path.Combine(_root, "out");
        Directory.CreateDirectory(outputDirectory);
        var existingPath = Path.Combine(outputDirectory, "clip01.mp4");
        await File.WriteAllTextAsync(existingPath, "existing");

        var factory = new ExportTransactionFactory(_journal);
        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");
        await File.WriteAllTextAsync(transaction.PartialPath, "new");
        var committed = await transaction.CommitAsync();

        Assert.NotEqual(existingPath, committed.Path);
        Assert.Equal("clip01_2.mp4", committed.FileName);
        Assert.Equal("existing", await File.ReadAllTextAsync(existingPath));
        Assert.Equal("new", await File.ReadAllTextAsync(committed.Path));
    }

    [Fact]
    public async Task Abort_DeletesPartialAndJournalEntry()
    {
        var outputDirectory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");
        var partial = transaction.PartialPath;
        await File.WriteAllTextAsync(partial, "partial");

        await transaction.AbortAsync();
        await transaction.DisposeAsync();

        Assert.False(File.Exists(partial));
        Assert.Empty(_journal.Load());
    }

    [Fact]
    public async Task Abort_WhenJournalIsLocked_StillReleasesActiveLease()
    {
        var outputDirectory = Path.Combine(_root, "out");
        var transaction = await new ExportTransactionFactory(_journal)
            .BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");
        try
        {
            using var journalLock = new FileStream(_journal.JournalPath, FileMode.Open, FileAccess.Read, FileShare.Read);
            await Assert.ThrowsAnyAsync<IOException>(() => transaction.AbortAsync());
            Assert.False(File.Exists(transaction.PartialPath));
            Assert.Empty(Directory.GetFiles(outputDirectory, ".cliptrim-active-*.lock"));
        }
        finally
        {
            await transaction.DisposeAsync();
        }
    }

    [Fact]
    public async Task DisposeWithoutCommit_DoesNotTreatAsSuccess()
    {
        var outputDirectory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");
        var partial = transaction.PartialPath;
        await File.WriteAllTextAsync(partial, "partial");

        await transaction.DisposeAsync();

        Assert.False(File.Exists(partial));
        Assert.Empty(Directory.GetFiles(outputDirectory, "clip01.mp4"));
    }

    [Fact]
    public async Task FindResidual_ReportsOnlyJournaledPartialFiles()
    {
        var outputDirectory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");
        await File.WriteAllTextAsync(transaction.PartialPath, "partial");

        // アプリが作っていない同名パターンのファイルは対象外。
        var manual = Path.Combine(outputDirectory, ".manual.deadbeef.cliptrim-partial.mp4");
        await File.WriteAllTextAsync(manual, "manual");

        var residuals = new ExportJournal(_paths).FindResidual(outputDirectory);
        Assert.Single(residuals);
        Assert.Equal(transaction.PartialPath, residuals[0]);

        await transaction.AbortAsync();
        Assert.Empty(new ExportJournal(_paths).FindResidual(outputDirectory));
    }

    [Fact]
    public async Task FindResidual_RemovesEntryWhenFileIdentityDoesNotMatch()
    {
        var outputDirectory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        await using var transaction = await factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip01.mp4");
        await File.WriteAllTextAsync(transaction.PartialPath, "partial");

        // 記録後に実体が差し替わった想定: ファイルを消して同名を新規作成する。
        File.Delete(transaction.PartialPath);
        await File.WriteAllTextAsync(transaction.PartialPath, "replaced");

        var journal = new ExportJournal(_paths);
        Assert.Empty(journal.FindResidual(outputDirectory));
        Assert.Empty(journal.Load());
    }
}

/// <summary>編集状態の自動保存・復元（ISessionStore）。</summary>
public sealed class SessionStoreTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly SessionStore _store;

    public SessionStoreTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-session-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _store = new SessionStore(_paths);
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    private static EditingSessionState CreateState(string sourcePath, long playhead, DateTimeOffset savedAt) => new(
        sourcePath,
        new SourceIdentity(sourcePath, "V1", "F1", 1000, DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, "abc"),
        new List<ClipRangeSnapshot>
        {
            new(Guid.NewGuid().ToString("D"), "名前", "100", "200", "0", "128"),
            new(Guid.NewGuid().ToString("D"), null, null, null, null, null),
        },
        null,
        playhead,
        2.5,
        savedAt);

    [Fact]
    public async Task SaveAndLoad_RoundTrips64BitValuesAndClips()
    {
        var sourcePath = Path.Combine(_root, "録画 2026-11-07.mp4");
        var state = CreateState(sourcePath, 1234567890123L, DateTimeOffset.Now);
        await _store.SaveAsync(state);

        var loaded = await _store.TryLoadAsync(sourcePath);
        Assert.NotNull(loaded);
        Assert.Equal(1234567890123L, loaded!.PlayheadPts);
        Assert.Equal(2.5, loaded.Zoom);
        Assert.Equal(2, loaded.Clips.Count);
        Assert.Equal("名前", loaded.Clips[0].Name);
        Assert.Equal("128", loaded.Clips[0].EndPts);
        Assert.Equal(state.Source.VolumeSerial, loaded.Source.VolumeSerial);
    }

    [Fact]
    public async Task Save_ReplacesAtomically_WithoutLeavingTempFiles()
    {
        var sourcePath = Path.Combine(_root, "source.mp4");
        await _store.SaveAsync(CreateState(sourcePath, 1, DateTimeOffset.Now));
        await _store.SaveAsync(CreateState(sourcePath, 2, DateTimeOffset.Now.AddSeconds(1)));

        var loaded = await _store.TryLoadAsync(sourcePath);
        Assert.Equal(2L, loaded!.PlayheadPts);
        Assert.Empty(Directory.GetFiles(_paths.SessionsDirectory, "*.tmp-*"));
    }

    [Fact]
    public async Task LoadRecent_OrdersBySavedAt()
    {
        var first = Path.Combine(_root, "a.mp4");
        var second = Path.Combine(_root, "b.mp4");
        await _store.SaveAsync(CreateState(first, 1, DateTimeOffset.Now.AddMinutes(-5)));
        await _store.SaveAsync(CreateState(second, 2, DateTimeOffset.Now));

        var recent = await _store.LoadRecentAsync(10);
        Assert.Equal(2, recent.Count);
        Assert.Equal(second, recent[0].SourcePath);
    }

    [Theory]
    [InlineData("{")]
    [InlineData("{}")]
    [InlineData("{\"SchemaVersion\":1,\"Source\":null,\"Clips\":[]}")]
    [InlineData("{\"SchemaVersion\":1,\"Source\":{\"CanonicalPath\":\"source.mp4\"},\"Clips\":null}")]
    [InlineData("{\"SchemaVersion\":1,\"Source\":{\"CanonicalPath\":\"source.mp4\"},\"Clips\":[null]}")]
    public async Task Load_CorruptSessionDoesNotHideHealthyHistory(string json)
    {
        var brokenSource = Path.Combine(_root, "broken.mp4");
        await _store.SaveAsync(CreateState(brokenSource, 1, DateTimeOffset.Now));
        var brokenFile = Assert.Single(Directory.GetFiles(_paths.SessionsDirectory, "*.json"));
        await File.WriteAllTextAsync(brokenFile, json);
        var healthySource = Path.Combine(_root, "healthy.mp4");
        await _store.SaveAsync(CreateState(healthySource, 2, DateTimeOffset.Now));

        Assert.Equal(healthySource, Assert.Single(await _store.LoadRecentAsync(10)).SourcePath);
        Assert.Null(await _store.TryLoadAsync(brokenSource));
        Assert.Equal(json, await File.ReadAllTextAsync(brokenFile));
    }

    [Fact]
    public async Task Forget_RemovesSession()
    {
        var sourcePath = Path.Combine(_root, "c.mp4");
        await _store.SaveAsync(CreateState(sourcePath, 1, DateTimeOffset.Now));
        await _store.ForgetAsync(sourcePath);
        Assert.Null(await _store.TryLoadAsync(sourcePath));
    }
}

/// <summary>保存・検証の記録（OutputReceiptStore）。</summary>
public sealed class OutputReceiptStoreTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly OutputReceiptStore _store;

    public OutputReceiptStoreTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-receipt-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _store = new OutputReceiptStore(_paths);
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public async Task SaveAndLoad_PreservesFieldsAndStringEncodesSize()
    {
        var planId = Guid.NewGuid().ToString("D");
        var rangeId = Guid.NewGuid();
        var receipt = new OutputReceipt(
            rangeId,
            Path.Combine(_root, "clip.mp4"),
            "V1",
            "F1",
            new string('a', 64),
            153920473L,
            planId,
            7,
            DateTimeOffset.Now,
            VerificationLevel.Strong,
            true,
            new string('b', 64));

        await _store.SaveAsync(receipt);
        var loaded = await _store.TryLoadAsync(planId, rangeId);
        Assert.NotNull(loaded);
        Assert.Equal(receipt.OutputPath, loaded!.OutputPath);
        Assert.Equal(153920473L, loaded.Size);
        Assert.Equal(VerificationLevel.Strong, loaded.VerifiedLevel);
        Assert.Equal(7, loaded.EditRevision);

        var file = Directory.GetFiles(_paths.ReceiptsDirectory, "*.json").Single();
        var json = await File.ReadAllTextAsync(file);
        Assert.Contains("\"Size\": \"153920473\"", json, StringComparison.Ordinal);
        Assert.Contains("\"VerifiedLevel\": \"Strong\"", json, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Cleanup_RemovesOnlyOldRecordsWithMissingOutputs()
    {
        var old = new OutputReceipt(Guid.NewGuid(), Path.Combine(_root, "missing.mp4"), "V", "F", "x", 1, "p1", 1, DateTimeOffset.Now.AddDays(-60), VerificationLevel.Standard, true, "s");
        var keep = new OutputReceipt(Guid.NewGuid(), Path.Combine(_root, "exists.mp4"), "V", "F", "x", 1, "p2", 1, DateTimeOffset.Now.AddDays(-60), VerificationLevel.Standard, true, "s");
        await File.WriteAllTextAsync(keep.OutputPath, "out");
        await _store.SaveAsync(old);
        await _store.SaveAsync(keep);

        var removed = await _store.CleanupAsync(DateTimeOffset.Now.AddDays(-30));
        Assert.Equal(1, removed);
        Assert.Null(await _store.TryLoadAsync(old.PlanId, old.RangeId));
        Assert.NotNull(await _store.TryLoadAsync(keep.PlanId, keep.RangeId));
    }
}

/// <summary>キャッシュ上限（256 MiB 相当の縮小試験）とセッション/receipt 非削除。</summary>
public sealed class CacheManagerTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public CacheManagerTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-cache-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _paths.EnsureDirectories();
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public async Task EnforceLimit_DeletesOldestRegenerableEntriesOnly()
    {
        var cache = new CacheManager(_paths, limitBytes: 1000);
        Assert.True(await cache.TryPutAsync("index", "a.bin", new byte[400]));
        var aPath = cache.GetPath("index", "a.bin");
        File.SetLastWriteTimeUtc(aPath, DateTime.UtcNow.AddHours(-3));

        Assert.True(await cache.TryPutAsync("thumbnail", "b.bin", new byte[400]));
        var bPath = cache.GetPath("thumbnail", "b.bin");
        File.SetLastWriteTimeUtc(bPath, DateTime.UtcNow.AddHours(-2));

        // セッションは削除対象にならない。
        var sessionStore = new SessionStore(_paths);
        await sessionStore.SaveAsync(new EditingSessionState(
            Path.Combine(_root, "s.mp4"),
            new SourceIdentity(Path.Combine(_root, "s.mp4"), "V", "F", 1, DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, ""),
            Array.Empty<ClipRangeSnapshot>(),
            null,
            0,
            1,
            DateTimeOffset.Now));

        Assert.True(await cache.TryPutAsync("waveform", "c.bin", new byte[400]));
        Assert.True(cache.GetTotalBytes() <= 1000);
        Assert.False(File.Exists(aPath));
        Assert.True(File.Exists(bPath));
        Assert.Single(Directory.GetFiles(_paths.SessionsDirectory, "*.json"));
    }

    [Fact]
    public async Task CacheManager_RejectsUnknownCategory()
    {
        var cache = new CacheManager(_paths);
        await Assert.ThrowsAsync<ArgumentException>(() => cache.TryPutAsync("sessions", "x", new byte[1]));
    }
}

/// <summary>空き容量・書き込み可否・既定保存先・残骸一覧（IStorageService）。</summary>
public sealed class StorageInspectorTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly ExportJournal _journal;
    private readonly StorageInspector _inspector;

    public StorageInspectorTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-inspect-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _journal = new ExportJournal(_paths);
        _inspector = new StorageInspector(_journal);
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public void GetDefaultOutputDirectory_IsClipsNextToSource()
    {
        var source = Path.Combine(_root, "録画 2026-11-07 15-13-25.mp4");
        Assert.Equal(Path.Combine(_root, "Clips"), _inspector.GetDefaultOutputDirectory(source));
    }

    [Fact]
    public async Task InspectAsync_ReportsFreeSpaceAndWritability()
    {
        var directory = Path.Combine(_root, "out");
        Directory.CreateDirectory(directory);
        var status = await _inspector.InspectAsync(directory, 1024);
        Assert.True(status.FreeBytes > 0);
        Assert.True(status.CanWrite);
        Assert.Null(status.Problem);
        Assert.True(status.HasEnoughSpace);
        Assert.True(status.IsUsable);
    }

    [Fact]
    public async Task InspectAsync_UsesExistingAncestorForMissingDirectory()
    {
        var directory = Path.Combine(_root, "new", "nested");
        var status = await _inspector.InspectAsync(directory, 1024);
        Assert.True(status.CanWrite);
        Assert.True(status.FreeBytes > 0);
        Assert.False(Directory.Exists(directory));
    }

    [Fact]
    public async Task FindResidualPartialFiles_ReturnsJournaledFilesOnly()
    {
        var directory = Path.Combine(_root, "out");
        var factory = new ExportTransactionFactory(_journal);
        await using var transaction = await factory.BeginAsync(directory, "plan", Guid.NewGuid(), "clip.mp4");
        await File.WriteAllTextAsync(transaction.PartialPath, "partial");

        var residuals = await _inspector.FindResidualPartialFilesAsync(directory);
        Assert.Single(residuals);
        Assert.Equal(transaction.PartialPath, residuals[0]);

        await transaction.AbortAsync();
        Assert.Empty(await _inspector.FindResidualPartialFilesAsync(directory));
    }

    [Fact]
    public void FileIdentity_DistinguishesFilesAndMatchesSameFile()
    {
        var first = Path.Combine(_root, "a.bin");
        var second = Path.Combine(_root, "b.bin");
        File.WriteAllText(first, "a");
        File.WriteAllText(second, "b");

        var firstIdentity = Win32FileIdentityReader.Read(first);
        var firstAgain = Win32FileIdentityReader.Read(first);
        var secondIdentity = Win32FileIdentityReader.Read(second);

        Assert.Equal(firstIdentity.VolumeSerial, firstAgain.VolumeSerial);
        Assert.Equal(firstIdentity.FileId, firstAgain.FileId);
        Assert.Equal(firstIdentity.Size, firstAgain.Size);
        Assert.NotEqual(firstIdentity.FileId, secondIdentity.FileId);
    }
}
