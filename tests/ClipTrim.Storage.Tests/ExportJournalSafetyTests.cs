using ClipTrim.Media.Win32;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 未完成出力の記録（ExportJournal）の安全な更新（technical-spec §8）。
/// mutex を取得できない・記録が読めない状態では、既存の記録を空リストで上書きしないことを固定する。
/// </summary>
public sealed class ExportJournalSafetyTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public ExportJournalSafetyTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-journal-" + Guid.NewGuid().ToString("N"));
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
        catch (UnauthorizedAccessException)
        {
        }
    }

    private string OutputDirectory
    {
        get
        {
            var directory = Path.Combine(_root, "out");
            Directory.CreateDirectory(directory);
            return directory;
        }
    }

    /// <summary>実体のある partial を作り、その実体情報を持つ記録を返す。</summary>
    private ExportJournalEntry CreateEntryForNewPartial(string outputDirectory, out string partialPath)
    {
        partialPath = Path.Combine(outputDirectory, ".clip." + Guid.NewGuid().ToString("N") + ".cliptrim-partial.mp4");
        File.WriteAllText(partialPath, "partial");
        var identity = Win32FileIdentityReader.Read(partialPath);
        return new ExportJournalEntry(
            "plan-1",
            Guid.NewGuid().ToString("D"),
            fullDirectory(outputDirectory),
            partialPath,
            "clip.mp4",
            identity.VolumeSerial,
            identity.FileId,
            identity.Size,
            DateTimeOffset.UtcNow.ToString("O", System.Globalization.CultureInfo.InvariantCulture));
    }

    private static string fullDirectory(string directory) => Path.GetFullPath(directory);

    /// <summary>存在しない partial を指す記録（走査で落ちる対象）。</summary>
    private ExportJournalEntry CreateStaleEntry(string outputDirectory) => new(
        "plan-2",
        Guid.NewGuid().ToString("D"),
        fullDirectory(outputDirectory),
        Path.Combine(outputDirectory, ".stale." + Guid.NewGuid().ToString("N") + ".cliptrim-partial.mp4"),
        "stale.mp4",
        "V1",
        "F1",
        0,
        DateTimeOffset.UtcNow.ToString("O", System.Globalization.CultureInfo.InvariantCulture));

    /// <summary>別スレッドで同じ名前の mutex を保持する（別プロセスの更新中を模す）。</summary>
    private static (Thread Thread, ManualResetEventSlim Release) HoldMutex(string journalPath)
    {
        var mutex = new Mutex(initiallyOwned: false, ExportJournal.GetMutexName(journalPath));
        var acquired = new ManualResetEventSlim(false);
        var release = new ManualResetEventSlim(false);
        var thread = new Thread(() =>
        {
            try
            {
                mutex.WaitOne();
                acquired.Set();
                release.Wait();
                mutex.ReleaseMutex();
            }
            finally
            {
                mutex.Dispose();
            }
        })
        {
            IsBackground = true,
            Name = "journal-mutex-holder",
        };
        thread.Start();
        if (!acquired.Wait(TimeSpan.FromSeconds(10)))
        {
            throw new TimeoutException("journal の mutex を取得できませんでした");
        }

        return (thread, release);
    }

    private static void ReleaseMutex((Thread Thread, ManualResetEventSlim Release) holder)
    {
        holder.Release.Set();
        holder.Thread.Join(TimeSpan.FromSeconds(10));
        holder.Release.Dispose();
    }

    [Fact]
    public void Add_WhenJournalMissing_CreatesRecord()
    {
        var journal = new ExportJournal(_paths);
        var entry = CreateEntryForNewPartial(OutputDirectory, out _);

        journal.Add(entry);

        Assert.True(File.Exists(journal.JournalPath));
        Assert.Single(journal.Load());
        Assert.Null(journal.LastError);
    }

    [Fact]
    public void Add_WhenMutexHeldElsewhere_ThrowsAndKeepsExistingRecords()
    {
        var journal = new ExportJournal(_paths);
        var first = CreateEntryForNewPartial(OutputDirectory, out _);
        journal.Add(first);
        var before = File.ReadAllText(journal.JournalPath);

        var holder = HoldMutex(journal.JournalPath);
        try
        {
            var blocked = new ExportJournal(_paths, mutexTimeout: TimeSpan.FromMilliseconds(200));
            var second = CreateEntryForNewPartial(OutputDirectory, out _);

            var exception = Assert.Throws<ExportJournalUnavailableException>(() => blocked.Add(second));

            Assert.Equal(ExportJournalUnavailableReason.MutexTimeout, exception.Reason);
            Assert.IsAssignableFrom<IOException>(exception);
            Assert.Equal(journal.JournalPath, exception.JournalPath);
            Assert.Equal(before, File.ReadAllText(journal.JournalPath));
            Assert.Single(blocked.Load());
        }
        finally
        {
            ReleaseMutex(holder);
        }

        // ロックが解けたら更新できる。
        var recovered = new ExportJournal(_paths, mutexTimeout: TimeSpan.FromMilliseconds(200));
        var third = CreateEntryForNewPartial(OutputDirectory, out _);
        recovered.Add(third);
        Assert.Equal(2, recovered.Load().Count);
    }

    [Fact]
    public void Add_WhenJournalCorrupt_ThrowsAndDoesNotOverwrite()
    {
        var journal = new ExportJournal(_paths);
        const string broken = "{ not json";
        File.WriteAllText(journal.JournalPath, broken);

        var entry = CreateEntryForNewPartial(OutputDirectory, out _);
        var exception = Assert.Throws<ExportJournalUnavailableException>(() => journal.Add(entry));

        Assert.Equal(ExportJournalUnavailableReason.Corrupt, exception.Reason);
        Assert.Equal(broken, File.ReadAllText(journal.JournalPath));
    }

    [Fact]
    public void Add_WhenJournalEntryIsIncomplete_TreatsAsCorrupt()
    {
        var journal = new ExportJournal(_paths);
        // 記録としては JSON だが、必要な項目が欠けている（旧形式・部分書き込み）。
        var original = "[{\"PartialPath\":\"\",\"OutputDirectory\":\"C:\\\\tmp\"}]";
        File.WriteAllText(journal.JournalPath, original);

        var entry = CreateEntryForNewPartial(OutputDirectory, out _);
        var exception = Assert.Throws<ExportJournalUnavailableException>(() => journal.Add(entry));

        Assert.Equal(ExportJournalUnavailableReason.Corrupt, exception.Reason);
        Assert.Equal(original, File.ReadAllText(journal.JournalPath));
    }

    [Fact]
    public void Add_WhenJournalUnreadable_ThrowsReadFailedAndDoesNotOverwrite()
    {
        var journal = new ExportJournal(_paths);
        var entry = CreateEntryForNewPartial(OutputDirectory, out _);
        journal.Add(entry);
        var before = File.ReadAllText(journal.JournalPath);

        using (var exclusive = new FileStream(journal.JournalPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            var blocked = new ExportJournal(_paths, mutexTimeout: TimeSpan.FromMilliseconds(200));
            var second = CreateEntryForNewPartial(OutputDirectory, out _);

            var exception = Assert.Throws<ExportJournalUnavailableException>(() => blocked.Add(second));

            Assert.Equal(ExportJournalUnavailableReason.ReadFailed, exception.Reason);
        }

        Assert.Equal(before, File.ReadAllText(journal.JournalPath));
        Assert.Single(journal.Load());
    }

    [Fact]
    public void Remove_WhenMutexHeldElsewhere_DoesNotThrowOrModify()
    {
        var journal = new ExportJournal(_paths);
        var entry = CreateEntryForNewPartial(OutputDirectory, out var partialPath);
        journal.Add(entry);
        var before = File.ReadAllText(journal.JournalPath);

        var holder = HoldMutex(journal.JournalPath);
        try
        {
            var blocked = new ExportJournal(_paths, mutexTimeout: TimeSpan.FromMilliseconds(200));
            blocked.Remove(partialPath);

            Assert.Equal(before, File.ReadAllText(journal.JournalPath));
            Assert.Single(blocked.Load());
            Assert.NotNull(blocked.LastError);
        }
        finally
        {
            ReleaseMutex(holder);
        }

        // ロックが解けたら消せる。
        new ExportJournal(_paths).Remove(partialPath);
        Assert.Empty(new ExportJournal(_paths).Load());
    }

    [Fact]
    public void Remove_WhenJournalCorrupt_DoesNotThrowOrOverwrite()
    {
        var journal = new ExportJournal(_paths);
        const string broken = "[{\"PartialPath\":";
        File.WriteAllText(journal.JournalPath, broken);

        journal.Remove(Path.Combine(OutputDirectory, "whatever.cliptrim-partial.mp4"));

        Assert.Equal(broken, File.ReadAllText(journal.JournalPath));
        Assert.NotNull(journal.LastError);
    }

    [Fact]
    public void FindResidual_WhenMutexHeldElsewhere_ReportsButDoesNotWriteBack()
    {
        var journal = new ExportJournal(_paths);
        var outputDirectory = OutputDirectory;
        var entry = CreateEntryForNewPartial(outputDirectory, out var partialPath);
        journal.Add(entry);
        journal.Add(CreateStaleEntry(outputDirectory));
        var before = File.ReadAllText(journal.JournalPath);
        Assert.Equal(2, journal.Load().Count);

        var holder = HoldMutex(journal.JournalPath);
        try
        {
            var blocked = new ExportJournal(_paths, mutexTimeout: TimeSpan.FromMilliseconds(200));
            var residuals = blocked.FindResidual(outputDirectory);

            Assert.Single(residuals);
            Assert.Equal(partialPath, residuals[0]);
            // 存在しない partial の記録は書き戻せないので残ったまま。
            Assert.Equal(before, File.ReadAllText(journal.JournalPath));
            Assert.NotNull(blocked.LastError);
        }
        finally
        {
            ReleaseMutex(holder);
        }

        // ロックが解けたら走査時に片付く。
        var recovered = new ExportJournal(_paths);
        Assert.Single(recovered.FindResidual(outputDirectory));
        Assert.Single(recovered.Load());
    }

    [Fact]
    public void FindResidual_WhenJournalCorrupt_ReturnsEmptyAndDoesNotOverwrite()
    {
        var journal = new ExportJournal(_paths);
        const string broken = "{ broken";
        File.WriteAllText(journal.JournalPath, broken);

        var residuals = journal.FindResidual(OutputDirectory);

        Assert.Empty(residuals);
        Assert.Equal(broken, File.ReadAllText(journal.JournalPath));
        Assert.NotNull(journal.LastError);
    }

    [Fact]
    public void Prune_WhenMutexHeldElsewhere_ReturnsZeroAndKeepsRecords()
    {
        var journal = new ExportJournal(_paths);
        var outputDirectory = OutputDirectory;
        var entry = CreateEntryForNewPartial(outputDirectory, out _);
        journal.Add(entry);
        journal.Add(CreateStaleEntry(outputDirectory));
        var before = File.ReadAllText(journal.JournalPath);

        var holder = HoldMutex(journal.JournalPath);
        try
        {
            var blocked = new ExportJournal(_paths, mutexTimeout: TimeSpan.FromMilliseconds(200));
            Assert.Equal(0, blocked.Prune(TimeSpan.FromHours(1)));
            Assert.Equal(before, File.ReadAllText(journal.JournalPath));
            Assert.NotNull(blocked.LastError);
        }
        finally
        {
            ReleaseMutex(holder);
        }

        // ロックが解けたら、存在しない partial の記録だけが落ちる。
        Assert.Equal(1, new ExportJournal(_paths).Prune(TimeSpan.FromHours(1)));
        Assert.Single(new ExportJournal(_paths).Load());
    }

    [Fact]
    public void TryLoad_ReportsErrorForCorruptJournalWhileLoadStaysEmpty()
    {
        var journal = new ExportJournal(_paths);
        File.WriteAllText(journal.JournalPath, "{ broken");

        var entries = journal.Load();
        Assert.Empty(entries);

        var tolerant = journal.TryLoad(out var error);
        Assert.Empty(tolerant);
        Assert.NotNull(error);
        Assert.Contains("JsonException", error!, StringComparison.Ordinal);
    }

    [Fact]
    public async Task BeginAsync_WhenJournalCorrupt_FailsBeforeLeavingPartialOrLease()
    {
        var journal = new ExportJournal(_paths);
        const string broken = "{ broken";
        File.WriteAllText(journal.JournalPath, broken);
        var outputDirectory = OutputDirectory;
        var factory = new ExportTransactionFactory(journal);

        var exception = await Assert.ThrowsAsync<ExportJournalUnavailableException>(
            () => factory.BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip.mp4"));

        // 保存経路では既存の IoError として扱われる（IOException 派生）。
        Assert.IsAssignableFrom<IOException>(exception);
        Assert.Equal(ExportJournalUnavailableReason.Corrupt, exception.Reason);
        Assert.Empty(Directory.GetFiles(outputDirectory, "*cliptrim-partial*"));
        Assert.Empty(Directory.GetFiles(outputDirectory, ".cliptrim-active-*.lock"));
        Assert.Equal(broken, File.ReadAllText(journal.JournalPath));
    }

    [Fact]
    public async Task Abort_WhenMutexHeldElsewhere_StillDeletesPartialAndReleasesLease()
    {
        var journal = new ExportJournal(_paths);
        var outputDirectory = OutputDirectory;
        var transaction = await new ExportTransactionFactory(journal)
            .BeginAsync(outputDirectory, "plan-1", Guid.NewGuid(), "clip.mp4");
        await File.WriteAllTextAsync(transaction.PartialPath, "partial");

        var holder = HoldMutex(journal.JournalPath);
        try
        {
            await transaction.AbortAsync();

            Assert.False(File.Exists(transaction.PartialPath));
            Assert.Empty(Directory.GetFiles(outputDirectory, ".cliptrim-active-*.lock"));
            // 記録は消せていない（best-effort）。既存の記録は壊さない。
            Assert.Single(new ExportJournal(_paths).Load());
            Assert.NotNull(journal.LastError);
        }
        finally
        {
            ReleaseMutex(holder);
        }
    }
}
