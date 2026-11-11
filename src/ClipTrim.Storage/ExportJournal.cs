using System.Globalization;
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

/// <summary>未完成出力の記録を更新できなかった理由。</summary>
public enum ExportJournalUnavailableReason
{
    /// <summary>他プロセスが更新中で、待ち時間内に mutex を取得できなかった。</summary>
    MutexTimeout = 0,

    /// <summary>mutex 自体が使えない（破棄済みなど）。</summary>
    MutexUnavailable = 1,

    /// <summary>記録ファイルは存在するが読めない（共有違反・権限など）。</summary>
    ReadFailed = 2,

    /// <summary>記録ファイルの JSON・構造が壊れている。</summary>
    Corrupt = 3,

    /// <summary>記録ファイルへ書き込めない。</summary>
    WriteFailed = 4,
}

/// <summary>
/// 未完成出力の記録を安全に更新できなかったことを示す例外。
/// <para>
/// <see cref="IOException"/> を継承するので、保存経路では既存の「ファイル操作に失敗しました」
/// （<c>ExportErrorCodes.IoError</c>）として扱われ、<see cref="Reason"/> で理由を切り分けられる。
/// 既存の記録を空リストで上書きしないための例外であり、記録の中身は変更していない。
/// </para>
/// </summary>
public sealed class ExportJournalUnavailableException : IOException
{
    public ExportJournalUnavailableException(
        ExportJournalUnavailableReason reason,
        string message,
        string journalPath,
        Exception? innerException = null)
        : base(message, innerException)
    {
        Reason = reason;
        JournalPath = journalPath;
    }

    /// <summary>更新できなかった理由。</summary>
    public ExportJournalUnavailableReason Reason { get; }

    /// <summary>対象の記録ファイル。</summary>
    public string JournalPath { get; }
}

/// <summary>
/// 未完成 partial の記録（technical-spec §8）。
/// <para>
/// 一時ファイル名を作った直後に記録し、commit か中止で消す。起動時の残骸検出は
/// この記録とファイル実体（volume serial / file id）が一致するものだけを対象にし、
/// アプリが作ったと確認できないファイルは整理対象にしない。
/// </para>
/// <para>
/// 読み込みは 2 系統に分けている。参照用（<see cref="Load"/> / <see cref="TryLoad"/> /
/// <see cref="FindResidual"/>）は失敗しても空として扱う。更新用（<see cref="Add"/> /
/// <see cref="Remove"/> / <see cref="Prune"/> と <see cref="FindResidual"/> の書き戻し）は
/// 厳格で、記録ファイルが存在するのに読めない・JSON が壊れている・構造が不正なときは
/// 書き込まずに中止する（空リストで既存の記録を失わない）。
/// </para>
/// <para>
/// さらに更新系は、プロセス間 mutex を取得できたときだけ実行する。5 秒（<see cref="MutexTimeout"/>）
/// 待っても取得できない場合、<see cref="Add"/> は <see cref="ExportJournalUnavailableException"/> を
/// 投げ、<see cref="Remove"/> / <see cref="Prune"/> / 書き戻しは更新をあきらめて
/// <see cref="LastError"/> に理由を残す（保存そのものは壊さない）。記録が失われると
/// 孤児 partial を永久に回収できなくなるため、推測で書き込むより中止する方を選ぶ。
/// </para>
/// </summary>
public sealed class ExportJournal
{
    /// <summary>プロセス間 mutex の接頭辞。journal ファイルのパスから作る。</summary>
    public const string MutexNamePrefix = "Local\\ClipTrim.Journal.";

    /// <summary>mutex の既定の待ち時間。</summary>
    public static readonly TimeSpan DefaultMutexTimeout = TimeSpan.FromSeconds(5);

    private readonly string _journalPath;
    private readonly object _sync = new();
    private readonly Mutex? _crossProcessMutex;
    private string? _lastError;

    /// <param name="paths">保存領域。省略時は既定。</param>
    /// <param name="mutexTimeout">プロセス間 mutex の待ち時間。省略時は <see cref="DefaultMutexTimeout"/>。</param>
    public ExportJournal(ClipTrimPaths? paths = null, TimeSpan? mutexTimeout = null)
    {
        Paths = paths ?? ClipTrimPaths.Default;
        _journalPath = Paths.JournalFilePath;
        MutexTimeout = mutexTimeout ?? DefaultMutexTimeout;
        if (MutexTimeout <= TimeSpan.Zero || MutexTimeout.TotalMilliseconds > int.MaxValue)
        {
            throw new ArgumentOutOfRangeException(nameof(mutexTimeout), MutexTimeout, "mutexTimeout は 0 より大きく約 24.8 日未満の値が必要です");
        }

        _crossProcessMutex = TryCreateMutex(_journalPath);
    }

    public ClipTrimPaths Paths { get; }

    public string JournalPath => _journalPath;

    /// <summary>プロセス間 mutex の待ち時間。</summary>
    public TimeSpan MutexTimeout { get; }

    /// <summary>プロセス間 mutex を作れたか。false のときはプロセス内の lock だけで更新する。</summary>
    public bool HasCrossProcessMutex => _crossProcessMutex is not null;

    /// <summary>
    /// 直近の更新・読み込みで起きた失敗の説明。成功した更新のあとは null に戻る。
    /// best-effort の経路（<see cref="Remove"/> / <see cref="Prune"/> / 書き戻し）の失敗はここに残る。
    /// </summary>
    public string? LastError => Volatile.Read(ref _lastError);

    /// <summary>journal ファイルのパスからプロセス間 mutex の名前を作る（診断・試験用）。</summary>
    public static string GetMutexName(string journalPath)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(journalPath);
        var fullPath = Path.GetFullPath(journalPath);
        var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(fullPath.ToLowerInvariant())));
        return MutexNamePrefix + hash[..24];
    }

    /// <summary>参照用の寛容な読み込み。読めない場合は空として扱う。</summary>
    public IReadOnlyList<ExportJournalEntry> Load() => TryLoad(out _);

    /// <summary>
    /// 参照用の寛容な読み込み。読めなくても例外にせず、理由を <paramref name="error"/> で返す
    /// （呼び出し側が「記録が読めない」ことを案内できるようにする）。
    /// </summary>
    public IReadOnlyList<ExportJournalEntry> TryLoad(out string? error)
    {
        lock (_sync)
        {
            return TryLoadCore(out error);
        }
    }

    /// <summary>
    /// 記録を追加する。プロセス間 mutex を取得できない場合、または既存の記録を安全に読めない場合は
    /// 何も書き換えずに <see cref="ExportJournalUnavailableException"/> を投げる。
    /// </summary>
    public void Add(ExportJournalEntry entry)
    {
        ArgumentNullException.ThrowIfNull(entry);
        lock (_sync)
        {
            var owned = AcquireUpdateLockOrThrow();
            try
            {
                var entries = LoadForUpdate();
                entries.RemoveAll(existing => string.Equals(existing.PartialPath, entry.PartialPath, StringComparison.OrdinalIgnoreCase));
                entries.Add(entry);
                SaveForUpdate(entries);
            }
            finally
            {
                ReleaseUpdateLock(owned);
            }
        }
    }

    /// <summary>
    /// 記録を消す。mutex を取得できない・記録を読めない場合は何もせず <see cref="LastError"/> に残す
    /// （保存や中止の処理を例外で壊さない）。書き込み自体に失敗した場合は、
    /// 従来どおり <see cref="IOException"/> として伝播する。
    /// </summary>
    public void Remove(string partialPath)
    {
        if (string.IsNullOrWhiteSpace(partialPath)) return;
        lock (_sync)
        {
            if (!TryAcquireUpdateLock(out var owned, out var failure))
            {
                RecordLastError(failure!);
                return;
            }

            try
            {
                List<ExportJournalEntry> entries;
                try
                {
                    entries = LoadForUpdate();
                }
                catch (ExportJournalUnavailableException exception)
                {
                    // 読めない記録を推測で消さない。
                    RecordLastError(exception);
                    return;
                }

                var removed = entries.RemoveAll(existing => string.Equals(existing.PartialPath, partialPath, StringComparison.OrdinalIgnoreCase));
                if (removed == 0) return;
                SaveForUpdate(entries);
            }
            finally
            {
                ReleaseUpdateLock(owned);
            }
        }
    }

    /// <summary>
    /// アプリが作ったと確認できる残骸 partial を返す。記録と実体が一致しないものは記録から外す。
    /// <para>
    /// 参照用の経路なので例外は投げない。mutex を取得できない、または記録を読めない場合は
    /// 書き戻しだけを行わない（残骸の一覧は寛容な読み込みから作る）。
    /// </para>
    /// </summary>
    public IReadOnlyList<string> FindResidual(string outputDirectory)
    {
        if (string.IsNullOrWhiteSpace(outputDirectory)) return Array.Empty<string>();
        var fullDirectory = Path.GetFullPath(outputDirectory);
        lock (_sync)
        {
            var residuals = new List<string>();
            var owned = false;
            var canWriteBack = false;
            try
            {
                List<ExportJournalEntry> entries;
                if (TryAcquireUpdateLock(out owned, out var failure))
                {
                    try
                    {
                        entries = LoadForUpdate();
                        canWriteBack = true;
                    }
                    catch (ExportJournalUnavailableException exception)
                    {
                        // 更新できない状態。参照用に寛容な読み込みへ切り替え、書き戻しはしない。
                        RecordLastError(exception);
                        entries = LoadTolerantCore(out _);
                    }
                }
                else
                {
                    RecordLastError(failure!);
                    entries = LoadTolerantCore(out _);
                }

                var changed = false;
                foreach (var entry in entries.ToList())
                {
                    if (string.IsNullOrWhiteSpace(entry.PartialPath))
                    {
                        entries.Remove(entry);
                        changed = true;
                        continue;
                    }

                    if (!File.Exists(entry.PartialPath))
                    {
                        entries.Remove(entry);
                        changed = true;
                        continue;
                    }

                    if (!IsInDirectory(entry.OutputDirectory, fullDirectory)) continue;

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

                if (changed && canWriteBack)
                {
                    try
                    {
                        SaveCore(entries);
                        ClearLastError();
                    }
                    catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or NotSupportedException)
                    {
                        // 書き戻しは best-effort。残った記録は次回の走査で実体を確認して片付ける。
                        RecordLastError(exception);
                    }
                }

                return residuals;
            }
            finally
            {
                ReleaseUpdateLock(owned);
            }
        }
    }

    /// <summary>
    /// 古い記録を落とす。存在しないファイルの記録も同時に片付ける。
    /// mutex を取得できない・記録を読めない・書き戻せない場合は 0 を返し、<see cref="LastError"/> に残す。
    /// </summary>
    public int Prune(TimeSpan maxAge)
    {
        lock (_sync)
        {
            if (!TryAcquireUpdateLock(out var owned, out var failure))
            {
                RecordLastError(failure!);
                return 0;
            }

            try
            {
                List<ExportJournalEntry> entries;
                try
                {
                    entries = LoadForUpdate();
                }
                catch (ExportJournalUnavailableException exception)
                {
                    RecordLastError(exception);
                    return 0;
                }

                var threshold = DateTimeOffset.UtcNow - maxAge;
                var removed = entries.RemoveAll(entry =>
                    !File.Exists(entry.PartialPath)
                    || (!DateTimeOffset.TryParse(entry.CreatedAt, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var created)
                        || created < threshold));
                if (removed == 0) return 0;

                try
                {
                    SaveCore(entries);
                    ClearLastError();
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or NotSupportedException)
                {
                    // 書き戻せていないので「消した」とは報告しない。
                    RecordLastError(exception);
                    return 0;
                }

                return removed;
            }
            finally
            {
                ReleaseUpdateLock(owned);
            }
        }
    }

    private IReadOnlyList<ExportJournalEntry> TryLoadCore(out string? error)
    {
        error = null;
        if (!File.Exists(_journalPath)) return Array.Empty<ExportJournalEntry>();
        try
        {
            var entries = AtomicJsonFile.Read<List<ExportJournalEntry>>(_journalPath);
            if (entries is null)
            {
                error = "記録ファイルが空です: " + _journalPath;
                RecordLastError(error);
                return Array.Empty<ExportJournalEntry>();
            }

            // 参照用の読み込みでは LastError を消さない（直前の更新失敗の理由を残す）。
            return entries;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or System.Text.Json.JsonException or NotSupportedException)
        {
            error = exception.GetType().Name + ": " + exception.Message;
            RecordLastError(exception);
            return Array.Empty<ExportJournalEntry>();
        }
    }

    /// <summary>参照用の寛容な読み込み（理由は捨てる）。</summary>
    private List<ExportJournalEntry> LoadTolerantCore(out string? error) => new(TryLoadCore(out error));

    /// <summary>
    /// 更新用の厳格な読み込み。ファイルが無ければ空でよい。存在するのに読めない・壊れている場合は
    /// <see cref="ExportJournalUnavailableException"/> を投げ、呼び出し側の書き込みを中止させる。
    /// </summary>
    private List<ExportJournalEntry> LoadForUpdate()
    {
        if (!File.Exists(_journalPath)) return new List<ExportJournalEntry>();

        List<ExportJournalEntry>? entries;
        try
        {
            entries = AtomicJsonFile.Read<List<ExportJournalEntry>>(_journalPath);
        }
        catch (System.Text.Json.JsonException exception)
        {
            throw new ExportJournalUnavailableException(
                ExportJournalUnavailableReason.Corrupt,
                "未完成出力の記録が壊れているため、既存の記録を上書きしません: " + _journalPath + "（" + exception.Message + "）",
                _journalPath,
                exception);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or NotSupportedException)
        {
            if (!File.Exists(_journalPath)) return new List<ExportJournalEntry>();
            throw new ExportJournalUnavailableException(
                ExportJournalUnavailableReason.ReadFailed,
                "未完成出力の記録を読めないため、既存の記録を上書きしません: " + _journalPath + "（" + exception.Message + "）",
                _journalPath,
                exception);
        }

        if (entries is null)
        {
            throw new ExportJournalUnavailableException(
                ExportJournalUnavailableReason.Corrupt,
                "未完成出力の記録が空のため、既存の記録を上書きしません: " + _journalPath,
                _journalPath);
        }

        for (var index = 0; index < entries.Count; index++)
        {
            var entry = entries[index];
            // PartialPath は残骸を片付けるための必須項目。欠けている記録は「構造不正」として扱い、
            // 推測で書き換えない。OutputDirectory が空の記録は対応付けができないだけなので保持する
            // （保存そのものを止めないため、ここでは必須にしない）。
            if (entry is null || string.IsNullOrWhiteSpace(entry.PartialPath))
            {
                throw new ExportJournalUnavailableException(
                    ExportJournalUnavailableReason.Corrupt,
                    "未完成出力の記録 " + (index + 1).ToString(CultureInfo.InvariantCulture) + " 件目が不完全なため、既存の記録を上書きしません: " + _journalPath,
                    _journalPath);
            }
        }

        return entries;
    }

    private void SaveForUpdate(List<ExportJournalEntry> entries)
    {
        try
        {
            SaveCore(entries);
            ClearLastError();
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or NotSupportedException)
        {
            throw new ExportJournalUnavailableException(
                ExportJournalUnavailableReason.WriteFailed,
                "未完成出力の記録を書き込めませんでした: " + _journalPath + "（" + exception.Message + "）",
                _journalPath,
                exception);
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

    private static bool IsInDirectory(string? outputDirectory, string fullDirectory)
    {
        if (string.IsNullOrWhiteSpace(outputDirectory)) return false;
        try
        {
            return string.Equals(Path.GetFullPath(outputDirectory), fullDirectory, StringComparison.OrdinalIgnoreCase);
        }
        catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return false;
        }
    }

    /// <summary>プロセス間 mutex を作る。作れない環境ではプロセス内の lock だけで更新する。</summary>
    private static Mutex? TryCreateMutex(string fullPath)
    {
        try
        {
            return new Mutex(initiallyOwned: false, GetMutexName(fullPath));
        }
        catch (Exception exception) when (exception is UnauthorizedAccessException or IOException or WaitHandleCannotBeOpenedException)
        {
            return null;
        }
    }

    /// <summary>
    /// 更新用の mutex を取得する。<paramref name="owned"/> が true のときだけ解放が必要。
    /// mutex を作れない環境ではプロセス内の lock だけで続行する（取得扱い）。
    /// </summary>
    private bool TryAcquireUpdateLock(out bool owned, out ExportJournalUnavailableException? failure)
    {
        owned = false;
        failure = null;
        if (_crossProcessMutex is null) return true;

        try
        {
            if (_crossProcessMutex.WaitOne(MutexTimeout))
            {
                owned = true;
                return true;
            }
        }
        catch (AbandonedMutexException)
        {
            // 前の保持者が終了した。ロックは引き継がれているので続行する。
            owned = true;
            return true;
        }
        catch (ObjectDisposedException exception)
        {
            failure = new ExportJournalUnavailableException(
                ExportJournalUnavailableReason.MutexUnavailable,
                "未完成出力の記録の mutex が使用できません: " + exception.Message,
                _journalPath,
                exception);
            return false;
        }

        failure = new ExportJournalUnavailableException(
            ExportJournalUnavailableReason.MutexTimeout,
            "他の処理が未完成出力の記録を更新中のため、更新を中止しました（待機 "
            + MutexTimeout.TotalMilliseconds.ToString("0", CultureInfo.InvariantCulture)
            + " ms）。既存の記録は変更していません。",
            _journalPath);
        return false;
    }

    private bool AcquireUpdateLockOrThrow()
    {
        if (TryAcquireUpdateLock(out var owned, out var failure)) return owned;
        throw failure!;
    }

    private void ReleaseUpdateLock(bool owned)
    {
        if (!owned || _crossProcessMutex is null) return;
        try
        {
            _crossProcessMutex.ReleaseMutex();
        }
        catch (Exception exception) when (exception is ApplicationException or ObjectDisposedException)
        {
            // 解放の失敗は更新の失敗として扱わない。
        }
    }

    private void RecordLastError(Exception exception) =>
        Volatile.Write(ref _lastError, exception.GetType().Name + ": " + exception.Message);

    private void RecordLastError(string message) => Volatile.Write(ref _lastError, message);

    private void ClearLastError() => Volatile.Write(ref _lastError, null);
}
