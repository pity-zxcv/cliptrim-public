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
    private readonly string _journalPath;
    private readonly object _sync = new();

    public ExportJournal(ClipTrimPaths? paths = null)
    {
        Paths = paths ?? ClipTrimPaths.Default;
        _journalPath = Paths.JournalFilePath;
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
            var entries = LoadCore();
            entries.RemoveAll(existing => string.Equals(existing.PartialPath, entry.PartialPath, StringComparison.OrdinalIgnoreCase));
            entries.Add(entry);
            SaveCore(entries);
        }
    }

    public void Remove(string partialPath)
    {
        if (string.IsNullOrWhiteSpace(partialPath)) return;
        lock (_sync)
        {
            var entries = LoadCore();
            var removed = entries.RemoveAll(existing => string.Equals(existing.PartialPath, partialPath, StringComparison.OrdinalIgnoreCase));
            if (removed > 0) SaveCore(entries);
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
            var entries = LoadCore();
            var residuals = new List<string>();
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
            return residuals;
        }
    }

    /// <summary>古い記録を落とす。存在しないファイルの記録も同時に片付ける。</summary>
    public int Prune(TimeSpan maxAge)
    {
        lock (_sync)
        {
            var entries = LoadCore();
            var threshold = DateTimeOffset.UtcNow - maxAge;
            var removed = entries.RemoveAll(entry =>
                !File.Exists(entry.PartialPath)
                || (!DateTimeOffset.TryParse(entry.CreatedAt, System.Globalization.CultureInfo.InvariantCulture, System.Globalization.DateTimeStyles.RoundtripKind, out var created)
                    || created < threshold));
            if (removed > 0) SaveCore(entries);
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
}
