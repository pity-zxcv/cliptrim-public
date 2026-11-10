using System.Diagnostics;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// まとめて生成するサムネイルの Fake。実測（172 境界を 1 回の ffmpeg で 2.1〜3.4 秒、
/// 単発は 150ms/枚）に合わせ、1 枚あたりの時間を単発の約 1/8 にする。
/// 生成する画素は <see cref="FakeThumbnailService"/> と同じ。
/// </summary>
public sealed class FakeThumbnailBatchService : IThumbnailBatchService
{
    private readonly FakeThumbnailService _single = new() { Latency = TimeSpan.Zero };

    /// <summary>1 枚あたりの生成時間（バッチ）。既定は単発 12ms に対して 1.5ms。</summary>
    public TimeSpan PerItemTime { get; set; } = TimeSpan.FromMilliseconds(1.5);

    /// <summary>プロセスを 1 回起動する分の固定費。</summary>
    public TimeSpan StartupTime { get; set; } = TimeSpan.FromMilliseconds(10);

    public async Task<IReadOnlyList<ThumbnailBatchItem>> BatchAsync(
        IReadOnlyList<ThumbnailRequest> requests,
        IProgress<ThumbnailBatchProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(requests);
        if (requests.Count == 0) return Array.Empty<ThumbnailBatchItem>();

        if (StartupTime > TimeSpan.Zero) await Task.Delay(StartupTime, cancellationToken).ConfigureAwait(false);

        var results = new List<ThumbnailBatchItem>(requests.Count);
        for (var i = 0; i < requests.Count; i++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var watch = Stopwatch.StartNew();
            if (PerItemTime > TimeSpan.Zero) await Task.Delay(PerItemTime, cancellationToken).ConfigureAwait(false);
            var result = await _single.GetAsync(requests[i], cancellationToken).ConfigureAwait(false);
            watch.Stop();
            results.Add(new ThumbnailBatchItem(requests[i], result, requests[i].VideoPts, false, watch.Elapsed));
            progress?.Report(new ThumbnailBatchProgress(i + 1, requests.Count));
        }

        return results;
    }
}
