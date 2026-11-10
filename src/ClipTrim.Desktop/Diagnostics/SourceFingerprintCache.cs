using System.Collections.Concurrent;
using ClipTrim.Core;
using ClipTrim.Desktop.Interop;
using ClipTrim.Media.Probe;

namespace ClipTrim.Desktop.Diagnostics;

/// <summary>
/// 元動画の完全 SHA-256 を「開いた直後に低優先度で先読み」し、保存時に使う。
/// <para>
/// technical-spec §8.2 は保存の書き込み前に source の完全指紋を確定することを求める。
/// 2.38 GB の読み出しを保存開始時に行うと 1 秒以上待たされるため、開いた時点から裏で計算しておき、
/// 保存時は「サイズと更新時刻が変わっていないこと」を確認したうえで確定値として使う。
/// 変わっていた場合は指紋を使わず、保存側（FfmpegExportService）が変更検出で中止する。
/// </para>
/// </summary>
internal sealed class SourceFingerprintCache
{
    private sealed record Entry(long Size, long LastWriteUtcTicks, string Sha256);

    private readonly ConcurrentDictionary<string, Entry> _entries = new(StringComparer.OrdinalIgnoreCase);
    private readonly ConcurrentDictionary<string, Lazy<Task<string>>> _inflight = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>開いた直後に呼ぶ。結果は捨てる（失敗しても本処理に影響させない）。</summary>
    public void Prefetch(string path)
    {
        if (string.IsNullOrWhiteSpace(path)) return;
        _ = Task.Run(async () =>
        {
            try
            {
                await GetOrComputeAsync(path, CancellationToken.None).ConfigureAwait(false);
            }
            catch (Exception ex)
            {
                Log.Write("fingerprint prefetch failed: " + ex.Message);
            }
        });
    }

    /// <summary>指紋を返す。サイズ・更新時刻が変わっていれば計算し直す。</summary>
    public async Task<string> GetOrComputeAsync(string path, CancellationToken cancellationToken)
    {
        var full = Path.GetFullPath(path);
        var info = new FileInfo(full);
        if (!info.Exists) throw new FileNotFoundException("元動画が見つかりません", full);

        var size = info.Length;
        var ticks = info.LastWriteTimeUtc.Ticks;
        if (_entries.TryGetValue(full, out var cached) && cached.Size == size && cached.LastWriteUtcTicks == ticks)
        {
            return cached.Sha256;
        }

        var lazy = _inflight.GetOrAdd(full, _ => new Lazy<Task<string>>(
            async () =>
            {
                var current = new FileInfo(full);
                var currentSize = current.Length;
                var currentTicks = current.LastWriteTimeUtc.Ticks;
                var sha = await ComputeAsync(full, cancellationToken).ConfigureAwait(false);
                _entries[full] = new Entry(currentSize, currentTicks, sha);
                Log.Write($"fingerprint computed: {Path.GetFileName(full)} {sha[..16]}… ({currentSize} bytes)");
                return sha;
            },
            LazyThreadSafetyMode.ExecutionAndPublication));

        try
        {
            return await lazy.Value.ConfigureAwait(false);
        }
        finally
        {
            _inflight.TryRemove(full, out _);
        }
    }

    /// <summary>低優先度で読み切る。</summary>
    private static Task<string> ComputeAsync(string path, CancellationToken cancellationToken)
    {
        var completion = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        var thread = new Thread(() =>
        {
            try
            {
                var sha = FileFingerprint.ComputeSha256Async(path, cancellationToken: cancellationToken)
                    .GetAwaiter().GetResult();
                completion.TrySetResult(sha);
            }
            catch (Exception ex)
            {
                completion.TrySetException(ex);
            }
        })
        {
            IsBackground = true,
            Priority = ThreadPriority.BelowNormal,
            Name = "cliptrim-fingerprint",
        };
        thread.Start();
        return completion.Task;
    }

    /// <summary>この保存計画の元動画が、計画作成時から変わっていないか。</summary>
    public static bool MatchesPlan(SourceIdentity source, out string reason)
    {
        try
        {
            var info = new FileInfo(source.CanonicalPath);
            if (!info.Exists)
            {
                reason = "元動画が見つかりません";
                return false;
            }

            if (info.Length != source.Size)
            {
                reason = $"元動画のサイズが計画時と違います（計画 {source.Size}、現在 {info.Length}）";
                return false;
            }

            if (info.LastWriteTimeUtc.Ticks != source.LastWriteTime.UtcDateTime.Ticks)
            {
                reason = "元動画の更新時刻が計画時と違います";
                return false;
            }

            reason = string.Empty;
            return true;
        }
        catch (Exception ex)
        {
            reason = "元動画を確認できません: " + ex.Message;
            return false;
        }
    }
}
