using System.Security.Cryptography;
using System.Text;
using ClipTrim.Media.Win32;

namespace ClipTrim.Storage;

/// <summary>未完成 partial の記録1件。アプリが作成したことを identity で確認できるようにする。</summary>
public sealed record ExportJournalEntry(
    string PlanId,
    string RangeId,
    string OutputDirectory,
    string PartialPath,
    string DesiredFileName,
    string VolumeSerial,
    string FileId,
    long SizeAtBegin,
    string CreatedAt);

/// <summary>
/// 未完成 partial の記録（technical-spec §8）。
/// <para>
/// 一時ファイル名を作った直後に記録し、commit か中止で消す。起動時の残骸検出は
/// この記録とファイル実体（volume serial / file id）が一致するものだけを対象にし、
/// アプリが作ったと確認できないファイルは整理対象にしない。
/// </para>
/// </summary>
public sealed class ExportJournal
{
    /// <summary>プロセス間 mutex の接頭辞。journal ファイルのパスから作る。</summary>
    private const string MutexNamePrefix = "Local\\ClipTrim.Journal.";

    private readonly string _journalPath;
    private readonly object _sync = new();
    private readonly Mutex? _crossProcessMutex;

    public ExportJournal(ClipTrimPaths? paths = null)
    {
        Paths = paths ?? ClipTrimPaths.Default;
        _journalPath = Paths.JournalFilePath;
        _crossProcessMutex = TryCreateMutex(_journalPath);
    }

    public ClipTrimPaths Paths { get; }

    public string JournalPath => _journalPath;

    public IReadOnlyList<ExportJournalEntry> Load()
    {
        lock (_sync)
        {
            return LoadCore();
        }
    }

    public void Add(ExportJournalEntry entry)
    {
        ArgumentNullException.ThrowIfNull(entry);
        lock (_sync)
        {
            // 読み→書きの区間をプロセス間でも直列化する。別プロセスとの競合で
            // 記録が失われると、孤児 partial が永久に回収されなくなる。
            WithCrossProcessMutex(() =>
            {
                var entries = LoadCore();
                entries.RemoveAll(existing => string.Equals(existing.PartialPath, entry.PartialPath, StringComparison.OrdinalIgnoreCase));
                entries.Add(entry);
                SaveCore(entries);
            });
        }
    }

    public void Remove(string partialPath)
    {
        if (string.IsNullOrWhiteSpace(partialPath)) return;
        lock (_sync)
        {
            WithCrossProcessMutex(() =>
            {
                var entries = LoadCore();
                var removed = entries.RemoveAll(existing => string.Equals(existing.PartialPath, partialPath, StringComparison.OrdinalIgnoreCase));
                if (removed > 0) SaveCore(entries);
            });
        }
    }

    /// <summary>
    /// アプリが作ったと確認できる残骸 partial を返す。記録と実体が一致しないものは記録から外す。
    /// </summary>
    public IReadOnlyList<string> FindResidual(string outputDirectory)
    {
        if (string.IsNullOrWhiteSpace(outputDirectory)) return Array.Empty<string>();
        var fullDirectory = Path.GetFullPath(outputDirectory);
        lock (_sync)
        {
            var residuals = new List<string>();
            WithCrossProcessMutex(() =>
            {
                var entries = LoadCore();
                var changed = false;
                foreach (var entry in entries.ToList())
                {
                    if (!File.Exists(entry.PartialPath))
                    {
                        entries.Remove(entry);
                        changed = true;
                        continue;
                    }

                    if (!string.Equals(Path.GetFullPath(entry.OutputDirectory), fullDirectory, StringComparison.OrdinalIgnoreCase))
                    {
                        continue;
                    }

                    var identity = Win32FileIdentityReader.TryRead(entry.PartialPath);
                    if (identity is null
                        || !string.Equals(identity.VolumeSerial, entry.VolumeSerial, StringComparison.OrdinalIgnoreCase)
                        || !string.Equals(identity.FileId, entry.FileId, StringComparison.OrdinalIgnoreCase))
                    {
                        // 記録したファイル実体と違う（差し替え・アプリ外の作成物）。整理対象にしない。
                        entries.Remove(entry);
                        changed = true;
                        continue;
                    }

                    residuals.Add(entry.PartialPath);
                }

                if (changed) SaveCore(entries);
            });

            return residuals;
        }
    }

    /// <summary>古い記録を落とす。存在しないファイルの記録も同時に片付ける。</summary>
    public int Prune(TimeSpan maxAge)
    {
        lock (_sync)
        {
            var removed = 0;
            WithCrossProcessMutex(() =>
            {
                var entries = LoadCore();
                var threshold = DateTimeOffset.UtcNow - maxAge;
                removed = entries.RemoveAll(entry =>
                    !File.Exists(entry.PartialPath)
                    || (!DateTimeOffset.TryParse(entry.CreatedAt, System.Globalization.CultureInfo.InvariantCulture, System.Globalization.DateTimeStyles.RoundtripKind, out var created)
                        || created < threshold));
                if (removed > 0) SaveCore(entries);
            });

            return removed;
        }
    }

    private List<ExportJournalEntry> LoadCore()
    {
        if (!File.Exists(_journalPath)) return new List<ExportJournalEntry>();
        try
        {
            return AtomicJsonFile.Read<List<ExportJournalEntry>>(_journalPath) ?? new List<ExportJournalEntry>();
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or System.Text.Json.JsonException)
        {
            return new List<ExportJournalEntry>();
        }
    }

    private void SaveCore(List<ExportJournalEntry> entries)
    {
        if (entries.Count == 0)
        {
            if (File.Exists(_journalPath)) File.Delete(_journalPath);
            return;
        }

        AtomicJsonFile.Write(_journalPath, entries);
    }

    /// <summary>プロセス間 mutex を作る。作れない環境ではプロセス内の lock だけで書き続ける。</summary>
    private static Mutex? TryCreateMutex(string fullPath)
    {
        try
        {
            var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(fullPath.ToLowerInvariant())));
            return new Mutex(initiallyOwned: false, MutexNamePrefix + hash[..24]);
        }
        catch (Exception exception) when (exception is UnauthorizedAccessException or IOException or WaitHandleCannotBeOpenedException)
        {
            return null;
        }
    }

    /// <summary>プロセス間 mutex 取って処理する（取れない環境ではそのまま実行する）。</summary>
    private void WithCrossProcessMutex(Action action)
    {
        var taken = false;
        if (_crossProcessMutex is not null)
        {
            try
            {
                taken = _crossProcessMutex.WaitOne(TimeSpan.FromSeconds(5));
            }
            catch (AbandonedMutexException)
            {
                // 前の保持者が終了した。ロックは引き継がれているので続行する。
                taken = true;
            }
            catch (ObjectDisposedException)
            {
                taken = false;
            }
        }

        try
        {
            action();
        }
        finally
        {
            if (taken && _crossProcessMutex is not null)
            {
                try
                {
                    _crossProcessMutex.ReleaseMutex();
                }
                catch (Exception exception) when (exception is ApplicationException or ObjectDisposedException)
                {
                }
            }
        }
    }
}
