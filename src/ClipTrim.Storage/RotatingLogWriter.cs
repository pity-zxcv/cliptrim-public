using System.Globalization;
using System.Security.Cryptography;
using System.Text;

namespace ClipTrim.Storage;

/// <summary>ログ 1 ファイル分の情報。</summary>
public sealed record LogFileInfo(string Path, long Size, bool IsCurrent);

/// <summary>
/// logs 配下のローテーションログ（technical-spec §10「logs/ ローテーションログ、合計最大 20 MiB」）。
/// <para>
/// 現在のファイル（<c>desktop.log</c>）が 1 ファイル分の上限に達したら
/// <c>desktop.1.log</c>（直近の退避）〜<c>desktop.N.log</c>（最も古い）へずらし、
/// 合計が上限を超える分は古い退避から削除する。1 ファイル分の上限は
/// 「合計上限 ÷ (退避数 + 1)」で、既定では 20 MiB ÷ 5 = 4 MiB、最大 5 ファイルで合計 20 MiB。
/// </para>
/// <para>
/// スレッド安全とプロセス間安全の両方を扱う。プロセス内は lock で直列化し、プロセス間は
/// 退避・整理のときだけログのフルパスから作る名前付き mutex を取る。追記は 1 行ごとに
/// 開いて閉じる（FileMode.Append）ので、他プロセスの読み取り・追記を長時間妨げず、
/// 共有違反でも落ちない（FileShare.ReadWrite | Delete）。ログ 1 行の費用を最適化前
/// （毎回の File.AppendAllText）と同程度に保つため、通常の追記では mutex を取らない。
/// 複数プロセスが同時に追記した場合の行の順序は保証しないが、行が混ざることはない
/// （1 回の書き込みは 1 回の Write で行う）。
/// ログ失敗はアプリの動作を止めない（<see cref="LastError"/> に残して次の書き込みへ進む）。
/// </para>
/// </summary>
public sealed class RotatingLogWriter : IDisposable
{
    /// <summary>既定のログファイル名。</summary>
    public const string DefaultFileName = "desktop.log";

    /// <summary>logs 合計の上限（20 MiB、technical-spec §10）。</summary>
    public const long DefaultMaxTotalBytes = 20L * 1024 * 1024;

    /// <summary>既定の退避ファイル数。現在のファイルと合わせて 5 ファイルで 20 MiB を満たす。</summary>
    public const int DefaultRotatedFileCount = 4;

    /// <summary>1 件のログの上限（既定 1 MiB）。これを超える長文は切り詰める。</summary>
    public const int DefaultMaxEntryBytes = 1024 * 1024;

    private const string MutexNamePrefix = "Local\\ClipTrim.Log.";

    private readonly object _processLock = new();
    private readonly Mutex? _crossProcessMutex;
    private readonly string _fileName;
    private readonly string _baseName;
    private readonly string _extension;
    private string? _lastError;
    private bool _startupLimitChecked;
    private bool _directoryVerified;
    private long _approxLength = -1;
    private int _writesSinceStat;

    /// <summary>
    /// ログの書き出し先を作る。ディレクトリは最初の書き込み時に作る（起動を遅らせない）。
    /// </summary>
    /// <param name="directory">logs ディレクトリ。</param>
    /// <param name="fileName">現在のログファイル名（例: desktop.log）。</param>
    /// <param name="maxTotalBytes">logs 合計の上限（既定 20 MiB）。</param>
    /// <param name="rotatedFileCount">退避ファイルの数（既定 4）。</param>
    /// <param name="maxEntryBytes">1 件の上限（既定 1 MiB）。</param>
    public RotatingLogWriter(
        string directory,
        string fileName = DefaultFileName,
        long maxTotalBytes = DefaultMaxTotalBytes,
        int rotatedFileCount = DefaultRotatedFileCount,
        int maxEntryBytes = DefaultMaxEntryBytes)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(directory);
        ArgumentException.ThrowIfNullOrWhiteSpace(fileName);
        if (fileName.IndexOfAny(new[] { Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar }) >= 0)
        {
            throw new ArgumentException("fileName にはディレクトリを含められません", nameof(fileName));
        }

        if (maxTotalBytes <= 0) throw new ArgumentOutOfRangeException(nameof(maxTotalBytes), maxTotalBytes, "maxTotalBytes は正の値が必要です");
        if (rotatedFileCount < 1) throw new ArgumentOutOfRangeException(nameof(rotatedFileCount), rotatedFileCount, "rotatedFileCount は 1 以上が必要です");
        if (maxEntryBytes <= 0) throw new ArgumentOutOfRangeException(nameof(maxEntryBytes), maxEntryBytes, "maxEntryBytes は正の値が必要です");

        DirectoryPath = Path.GetFullPath(directory);
        _fileName = fileName;
        _baseName = Path.GetFileNameWithoutExtension(fileName);
        _extension = Path.GetExtension(fileName);
        MaxTotalBytes = maxTotalBytes;
        RotatedFileCount = rotatedFileCount;
        MaxEntryBytes = maxEntryBytes;
        MaxFileBytes = Math.Max(1, maxTotalBytes / (rotatedFileCount + 1));
        _crossProcessMutex = TryCreateMutex(Path.Combine(DirectoryPath, fileName));
    }

    /// <summary>logs ディレクトリ。</summary>
    public string DirectoryPath { get; }

    /// <summary>現在書き込んでいるログファイルのフルパス。</summary>
    public string CurrentFilePath => Path.Combine(DirectoryPath, _fileName);

    /// <summary>logs 合計の上限（バイト）。</summary>
    public long MaxTotalBytes { get; }

    /// <summary>1 ファイル分の上限（バイト）。</summary>
    public long MaxFileBytes { get; }

    /// <summary>退避ファイルの数。</summary>
    public int RotatedFileCount { get; }

    /// <summary>1 件のログの上限（バイト）。</summary>
    public int MaxEntryBytes { get; }

    /// <summary>直近の書き込みで起きた例外の説明。成功したら null に戻る。</summary>
    public string? LastError => Volatile.Read(ref _lastError);

    /// <summary>退避ファイルのパス（index は 1 が直近、<see cref="RotatedFileCount"/> が最も古い）。</summary>
    public string GetRotatedPath(int index)
    {
        if (index < 1 || index > RotatedFileCount) throw new ArgumentOutOfRangeException(nameof(index), index, "退避番号が範囲外です");
        return Path.Combine(DirectoryPath, _baseName + "." + index.ToString(CultureInfo.InvariantCulture) + _extension);
    }

    /// <summary>現在のログに 1 行（複数行可）追記する。失敗しても例外は投げない。</summary>
    public void Write(string message) => Write(message, DateTime.Now);

    /// <summary>
    /// 呼び出し側が確定した時刻で 1 行追記する（<see cref="AsyncLogWriter"/> 用）。
    /// 非同期化しても時刻は「記録した瞬間」を表す必要があるため、キューへ積んだ時刻をそのまま使う。
    /// </summary>
    internal void Write(string message, DateTime timestamp)
    {
        if (message is null) return;
        var line = timestamp.ToString("yyyy-MM-dd HH:mm:ss.fff", CultureInfo.InvariantCulture) + " " + message;
        if (!line.EndsWith('\n')) line += Environment.NewLine;
        var bytes = Encode(line);

        lock (_processLock)
        {
            try
            {
                AppendCore(bytes);
                Volatile.Write(ref _lastError, null);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or NotSupportedException)
            {
                Volatile.Write(ref _lastError, exception.GetType().Name + ": " + exception.Message);
            }
        }
    }

    /// <summary>
    /// 合計が上限を超えている分を古い退避から削除する。起動時とローテーション後に呼ぶ。
    /// 削除した件数を返す。失敗しても例外は投げない。
    /// </summary>
    public int EnsureWithinLimits()
    {
        lock (_processLock)
        {
            var mutexTaken = TryEnterCrossProcess();
            try
            {
                var removed = EnforceTotalLimitCore(allowRotate: true);
                Volatile.Write(ref _lastError, null);
                return removed;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or NotSupportedException)
            {
                Volatile.Write(ref _lastError, exception.GetType().Name + ": " + exception.Message);
                return 0;
            }
            finally
            {
                ReleaseCrossProcess(mutexTaken);
            }
        }
    }

    /// <summary>logs 配下のこのライターが管理するファイル（現在のファイルが先頭）。</summary>
    public IReadOnlyList<LogFileInfo> GetLogFiles()
    {
        var files = new List<LogFileInfo>(RotatedFileCount + 1);
        files.Add(CreateInfo(CurrentFilePath, isCurrent: true));
        for (var index = 1; index <= RotatedFileCount; index++)
        {
            files.Add(CreateInfo(GetRotatedPath(index), isCurrent: false));
        }

        return files.Where(file => file.Size >= 0).ToList();
    }

    /// <summary>このライターが管理するファイルの合計サイズ。</summary>
    public long GetTotalBytes() => GetLogFiles().Sum(file => Math.Max(0, file.Size));

    public void Dispose()
    {
        _crossProcessMutex?.Dispose();
    }

    private static LogFileInfo CreateInfo(string path, bool isCurrent)
    {
        try
        {
            var info = new FileInfo(path);
            // 存在しないファイルは Size = -1 で表し、呼び出し側で除く。
            return info.Exists ? new LogFileInfo(path, info.Length, isCurrent) : new LogFileInfo(path, -1, isCurrent);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return new LogFileInfo(path, -1, isCurrent);
        }
    }

    private byte[] Encode(string line)
    {
        var bytes = Encoding.UTF8.GetBytes(line);
        if (bytes.Length <= MaxEntryBytes) return bytes;

        // 1 件が上限を超える極端な長文（例外のスタックなど）は切る。行の途中で切れたことを示す。
        var keep = Math.Max(1, MaxEntryBytes - 64);
        var head = Encoding.UTF8.GetString(bytes, 0, keep);
        var suffix = "…（長すぎるため省略）" + Environment.NewLine;
        return Encoding.UTF8.GetBytes(head + suffix);
    }

    private void AppendCore(byte[] bytes)
    {
        // ディレクトリ作成も初回だけ（1 行ごとに呼ぶとログ 1 行の費用が増える）。
        if (!_directoryVerified)
        {
            Directory.CreateDirectory(DirectoryPath);
            _directoryVerified = true;
        }

        // 通常の追記ではプロセス間 mutex を取らない（1 行ごとの開閉はファイル共有で安全に直列化される）。
        // mutex を取るのは、サイズ確認の結果として退避・整理が必要なときだけ。ログ 1 行あたりの
        // 費用を最適化前（毎回の File.AppendAllText）と同程度に保つための切り分け。
        if (!_startupLimitChecked)
        {
            // 起動直後の最初の書き込みで、前回終了時の超過分を片付ける（technical-spec §10）。
            _startupLimitChecked = true;
            WithCrossProcessMutex(() =>
            {
                EnforceTotalLimitCore(allowRotate: true);
                _approxLength = GetLength(CurrentFilePath);
            });
        }

        if (_approxLength < 0)
        {
            _approxLength = GetLength(CurrentFilePath);
        }
        else if (++_writesSinceStat >= 64)
        {
            // 他プロセスが同じログへ追記している場合に備え、64 行ごとに実サイズで補正する。
            _writesSinceStat = 0;
            _approxLength = GetLength(CurrentFilePath);
        }

        if (_approxLength > 0 && _approxLength + bytes.Length > MaxFileBytes)
        {
            // 退避はプロセス間 mutex の中で行い、実サイズで判断し直す（他プロセスの追記を数え直す）。
            WithCrossProcessMutex(() =>
            {
                var actual = GetLength(CurrentFilePath);
                if (actual > 0 && actual + bytes.Length > MaxFileBytes)
                {
                    RotateCore();
                    _approxLength = 0;
                }
                else
                {
                    _approxLength = actual;
                }
            });
        }

        // 追記は開いて閉じるだけにし、他プロセスの読み取り/追記を長時間妨げない。
        using var stream = new FileStream(
            CurrentFilePath,
            FileMode.Append,
            FileAccess.Write,
            FileShare.ReadWrite | FileShare.Delete,
            bufferSize: 4096,
            FileOptions.None);
        stream.Write(bytes, 0, bytes.Length);
        _approxLength += bytes.Length;
    }

    /// <summary>プロセス間 mutex を取って処理する（取れない環境ではそのまま実行する）。</summary>
    private void WithCrossProcessMutex(Action action)
    {
        var taken = TryEnterCrossProcess();
        try
        {
            action();
        }
        finally
        {
            ReleaseCrossProcess(taken);
        }
    }

    private long GetLength(string path)
    {
        try
        {
            var info = new FileInfo(path);
            return info.Exists ? info.Length : 0;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return 0;
        }
    }

    /// <summary>現在のログを退避し、番号を 1 つずつ繰り上げる。最も古い退避は削除する。</summary>
    private void RotateCore()
    {
        Directory.CreateDirectory(DirectoryPath);

        var oldest = GetRotatedPath(RotatedFileCount);
        if (File.Exists(oldest)) File.Delete(oldest);

        for (var index = RotatedFileCount - 1; index >= 1; index--)
        {
            var from = GetRotatedPath(index);
            if (!File.Exists(from)) continue;
            File.Move(from, GetRotatedPath(index + 1), overwrite: true);
        }

        var current = CurrentFilePath;
        if (File.Exists(current)) File.Move(current, GetRotatedPath(1), overwrite: true);
    }

    /// <summary>
    /// 合計が上限を超える分を古い退避から削除する。
    /// <paramref name="allowRotate"/> が true のときは、現在のログ 1 本だけで上限を超えている
    /// 古い状態（過去バージョンの単一ファイル追記など）も退避してから削除する。
    /// </summary>
    private int EnforceTotalLimitCore(bool allowRotate)
    {
        Directory.CreateDirectory(DirectoryPath);
        var removed = 0;
        var total = GetTotalBytes();
        if (total <= MaxTotalBytes) return 0;

        for (var index = RotatedFileCount; index >= 1; index--)
        {
            if (total <= MaxTotalBytes) break;
            var path = GetRotatedPath(index);
            var size = GetLength(path);
            if (size <= 0) continue;
            if (!File.Exists(path)) continue;
            if (!TryDelete(path)) continue;
            total -= size;
            removed++;
        }

        if (total <= MaxTotalBytes || !allowRotate) return removed;

        // ここに来るのは「現在のログ 1 本だけで上限を超えている」場合だけ。
        var currentLength = GetLength(CurrentFilePath);
        if (currentLength <= 0) return removed;
        RotateCore();
        var newest = GetRotatedPath(1);
        var newestSize = GetLength(newest);
        if (newestSize > 0 && TryDelete(newest))
        {
            removed++;
        }

        return removed;
    }

    private static bool TryDelete(string path)
    {
        try
        {
            File.Delete(path);
            return true;
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    private static Mutex? TryCreateMutex(string fullPath)
    {
        try
        {
            var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(fullPath.ToLowerInvariant())));
            return new Mutex(initiallyOwned: false, MutexNamePrefix + hash[..24]);
        }
        catch (Exception exception) when (exception is UnauthorizedAccessException or IOException or WaitHandleCannotBeOpenedException)
        {
            // 名前付き mutex が作れない環境（権限など）でもプロセス内の lock で書き続ける。
            return null;
        }
    }

    private bool TryEnterCrossProcess()
    {
        if (_crossProcessMutex is null) return false;
        try
        {
            return _crossProcessMutex.WaitOne(TimeSpan.FromSeconds(5));
        }
        catch (AbandonedMutexException)
        {
            // 前の保持者が終了した。ロックは引き継がれているので続行する。
            return true;
        }
        catch (ObjectDisposedException)
        {
            return false;
        }
    }

    private void ReleaseCrossProcess(bool taken)
    {
        if (!taken || _crossProcessMutex is null) return;
        try
        {
            _crossProcessMutex.ReleaseMutex();
        }
        catch (Exception exception) when (exception is ApplicationException or ObjectDisposedException)
        {
            // 解放の失敗はログの失敗として扱わない。
        }
    }
}
