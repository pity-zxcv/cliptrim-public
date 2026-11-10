using System.Globalization;

namespace ClipTrim.Storage;

/// <summary>
/// 再生成可能キャッシュ（索引・サムネイル・波形）の上限管理（technical-spec §10）。
/// 上限は初期値 256 MiB で、古いものから削除する。セッションと receipt は対象外。
/// </summary>
public sealed class CacheManager
{
    /// <summary>既定のキャッシュ上限（256 MiB）。</summary>
    public const long DefaultLimitBytes = 256L * 1024 * 1024;

    private readonly ClipTrimPaths _paths;

    public CacheManager(ClipTrimPaths? paths = null, long limitBytes = DefaultLimitBytes)
    {
        if (limitBytes <= 0) throw new ArgumentOutOfRangeException(nameof(limitBytes), limitBytes, "limitBytes must be positive");
        _paths = paths ?? ClipTrimPaths.Default;
        LimitBytes = limitBytes;
        Directory.CreateDirectory(_paths.CacheDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    public string CacheDirectory => _paths.CacheDirectory;

    public long LimitBytes { get; }

    /// <summary>キャッシュ1件分のパス。カテゴリは index / thumbnail / waveform。</summary>
    public string GetPath(string category, string key)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(category);
        ArgumentException.ThrowIfNullOrWhiteSpace(key);
        var safeCategory = CategoryDirectory(category);
        var safeKey = ExportTransactionFactory.SanitizeFileName(key);
        var directory = Path.Combine(_paths.CacheDirectory, safeCategory);
        Directory.CreateDirectory(directory);
        return Path.Combine(directory, safeKey);
    }

    /// <summary>キャッシュを書き込む。書き込み後に上限を超えた場合は古いものから削除する。</summary>
    public async Task<bool> TryPutAsync(string category, string key, ReadOnlyMemory<byte> content, CancellationToken cancellationToken = default)
    {
        if (content.Length > LimitBytes) return false;
        var path = GetPath(category, key);
        var directory = Path.GetDirectoryName(path)!;
        var tempPath = path + ".tmp-" + Guid.NewGuid().ToString("N");
        try
        {
            await using (var stream = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                await stream.WriteAsync(content, cancellationToken).ConfigureAwait(false);
                stream.Flush(flushToDisk: false);
            }

            File.Move(tempPath, path, overwrite: true);
        }
        finally
        {
            if (File.Exists(tempPath)) File.Delete(tempPath);
        }

        _ = directory;
        await EnforceLimitAsync(cancellationToken).ConfigureAwait(false);
        return File.Exists(path);
    }

    /// <summary>現在の合計サイズ。</summary>
    public long GetTotalBytes()
    {
        if (!Directory.Exists(_paths.CacheDirectory)) return 0;
        var total = 0L;
        foreach (var path in Directory.EnumerateFiles(_paths.CacheDirectory, "*", SearchOption.AllDirectories))
        {
            try
            {
                total += new FileInfo(path).Length;
            }
            catch (IOException)
            {
                // 読めないファイルは数えない。
            }
        }

        return total;
    }

    /// <summary>上限を超えた分を、更新時刻の古い順に削除する。削除件数を返す。</summary>
    public Task<int> EnforceLimitAsync(CancellationToken cancellationToken = default)
    {
        if (!Directory.Exists(_paths.CacheDirectory)) return Task.FromResult(0);
        var files = new List<(string Path, long Size, DateTime LastWrite)>();
        foreach (var path in Directory.EnumerateFiles(_paths.CacheDirectory, "*", SearchOption.AllDirectories))
        {
            try
            {
                var info = new FileInfo(path);
                files.Add((path, info.Length, info.LastWriteTimeUtc));
            }
            catch (IOException)
            {
            }
        }

        var total = files.Sum(file => file.Size);
        if (total <= LimitBytes) return Task.FromResult(0);

        var removed = 0;
        foreach (var file in files.OrderBy(item => item.LastWrite))
        {
            cancellationToken.ThrowIfCancellationRequested();
            if (total <= LimitBytes) break;
            try
            {
                File.Delete(file.Path);
                total -= file.Size;
                removed++;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                // 使用中のファイルは次回に回す。
            }
        }

        return Task.FromResult(removed);
    }

    /// <summary>キャッシュだけを全部消す（sessions / receipts は消さない）。</summary>
    public Task<int> ClearAsync(CancellationToken cancellationToken = default)
    {
        if (!Directory.Exists(_paths.CacheDirectory)) return Task.FromResult(0);
        var removed = 0;
        foreach (var path in Directory.EnumerateFiles(_paths.CacheDirectory, "*", SearchOption.AllDirectories))
        {
            cancellationToken.ThrowIfCancellationRequested();
            try
            {
                File.Delete(path);
                removed++;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
            }
        }

        return Task.FromResult(removed);
    }

    private static string CategoryDirectory(string category) => category switch
    {
        "index" => "index",
        "thumbnail" => "thumbnail",
        "waveform" => "waveform",
        _ => throw new ArgumentException("カテゴリは index / thumbnail / waveform のいずれかです", nameof(category)),
    };
}
