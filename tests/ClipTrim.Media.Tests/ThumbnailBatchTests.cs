using System.Diagnostics;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Imaging;
using ClipTrim.Media.Index;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

/// <summary>
/// サムネイルの一括生成（<see cref="IThumbnailBatchService"/>）の試験。
/// showinfo の解析は合成文字列で常時、実素材の生成は CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。
/// </summary>
[Collection(MediaIntegrationCollection.Name)]
public sealed class ThumbnailBatchTests
{
    private static readonly TimeBase VideoTimeBase = new(1, 15360);

    private readonly ITestOutputHelper _output;

    public ThumbnailBatchTests(ITestOutputHelper output) => _output = output;

    [Fact]
    public async Task Batch_空の要求は空の結果を返す()
    {
        using var cache = new TemporaryOutputDirectory("thumb-batch-empty");
        var service = new FfmpegThumbnailService(cacheDirectory: cache.Combine("thumb"));
        var items = await service.BatchAsync(Array.Empty<ThumbnailRequest>());
        Assert.Empty(items);
    }

    [Fact]
    public async Task Batch_存在しないファイルは例外()
    {
        using var cache = new TemporaryOutputDirectory("thumb-batch-missing");
        var service = new FfmpegThumbnailService(cacheDirectory: cache.Combine("thumb"));
        await Assert.ThrowsAsync<MediaInputException>(() =>
            service.BatchAsync(new[] { new ThumbnailRequest(Path.Combine(Path.GetTempPath(), "no-such-" + Guid.NewGuid().ToString("N") + ".mp4"), 0, VideoTimeBase, 160) }));
    }

    [Fact]
    public void ShowInfoの解析_複数フレームを順に読む()
    {
        const string stderr =
            "[Parsed_showinfo_1 @ 0000022813177700] config in time_base: 1/15360, frame_rate: 240/1\n" +
            "[Parsed_showinfo_1 @ 0000022813177700] n:   0 pts: 144000 pts_time:9.375 duration:64 fmt:bgra sar:1/1 s:160x90 i:P iskey:1 type:I\n" +
            "[Parsed_showinfo_1 @ 0000022813177700] color_range:pc color_space:gbr\n" +
            "[Parsed_showinfo_1 @ 0000022813177700] n:   1 pts: 160000 pts_time:10.416667 duration:64 fmt:bgra sar:1/1 s:160x90 i:P iskey:1 type:I\n" +
            "[Parsed_showinfo_1 @ 0000022813177700] alpha_mode:unspecified\n";

        var frames = FfmpegThumbnailService.ParseShowInfoFrames(stderr);
        Assert.Equal(2, frames.Count);
        Assert.Equal(144000, frames[0].Pts);
        Assert.Equal(160, frames[0].Width);
        Assert.Equal(90, frames[0].Height);
        Assert.Equal(160000, frames[1].Pts);
    }

    [Fact]
    public async Task Batch_実素材の全安全境界をまとめて生成する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var index = await new FfprobePacketIndexer().BuildDetailedAsync(MediaTestEnvironment.SamplePath);
        var boundaries = index.Index.SafeBoundaryPts;
        var requests = boundaries.Select(pts => new ThumbnailRequest(MediaTestEnvironment.SamplePath, pts, index.Index.Video.TimeBase, 160)).ToList();

        using var cache = new TemporaryOutputDirectory("thumb-batch-all");
        var service = new FfmpegThumbnailService(cacheDirectory: cache.Combine("thumb"));
        var progressReports = new List<ThumbnailBatchProgress>();
        var progress = new Progress<ThumbnailBatchProgress>(value => progressReports.Add(value));

        var stopwatch = Stopwatch.StartNew();
        var items = await service.BatchAsync(requests, progress);
        stopwatch.Stop();

        _output.WriteLine($"boundaries={requests.Count} batch_ms={stopwatch.Elapsed.TotalMilliseconds:0.0} avg_ms={stopwatch.Elapsed.TotalMilliseconds / requests.Count:0.0}");
        Assert.Equal(requests.Count, items.Count);
        Assert.Equal(requests.Count, items.Count(item => item.ActualVideoPts == item.Request.VideoPts));
        Assert.All(items, item =>
        {
            Assert.False(item.Result.IsEmpty);
            Assert.Equal(160, item.Result.Width);
            Assert.Equal(90, item.Result.Height);
            Assert.False(item.FromCache);
        });

        // 目標: 172 枚を 6 秒以内（1 枚ずつの実測は約 26 秒）。
        Assert.True(
            stopwatch.Elapsed.TotalSeconds < 6.0,
            $"{requests.Count} 枚の一括生成に {stopwatch.Elapsed.TotalSeconds:0.00} 秒かかりました（目標 6 秒以内）。");

        // 2 回目はすべてキャッシュから返り、画素も同じ。
        var secondStopwatch = Stopwatch.StartNew();
        var cachedItems = await service.BatchAsync(requests);
        secondStopwatch.Stop();
        _output.WriteLine($"cache_ms={secondStopwatch.Elapsed.TotalMilliseconds:0.0}");
        Assert.All(cachedItems, item => Assert.True(item.FromCache));
        for (var i = 0; i < items.Count; i++)
        {
            Assert.Equal(items[i].Result.BgraPixels, cachedItems[i].Result.BgraPixels);
        }
    }

    [Fact]
    public async Task Batch_ソフトウェア復号では1枚経路と同じ画素になる()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var index = await new FfprobePacketIndexer().BuildDetailedAsync(MediaTestEnvironment.SamplePath);
        var boundaries = index.Index.SafeBoundaryPts.Take(4).ToList();
        var timeBase = index.Index.Video.TimeBase;
        var requests = boundaries.Select(pts => new ThumbnailRequest(MediaTestEnvironment.SamplePath, pts, timeBase, 160)).ToList();

        using var batchCache = new TemporaryOutputDirectory("thumb-batch-sw");
        using var singleCache = new TemporaryOutputDirectory("thumb-batch-sw-single");
        var batch = new FfmpegThumbnailService(cacheDirectory: batchCache.Combine("thumb")) { DecodeMode = ThumbnailDecodeMode.Software };
        var single = new FfmpegThumbnailService(cacheDirectory: singleCache.Combine("thumb"));

        var items = await batch.BatchAsync(requests);
        Assert.All(items, item => Assert.False(item.FromCache));
        foreach (var (item, request) in items.Zip(requests))
        {
            var expected = await single.GetDetailedAsync(request);
            Assert.Equal(request.VideoPts, item.ActualVideoPts);
            Assert.Equal(expected.Result.BgraPixels, item.Result.BgraPixels);
        }
    }

    [Fact]
    public async Task Batch_キーフレームでない要求は1枚経路へ戻る()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        using var cache = new TemporaryOutputDirectory("thumb-batch-mixed");
        var service = new FfmpegThumbnailService(cacheDirectory: cache.Combine("thumb"));
        var requests = new List<ThumbnailRequest>
        {
            new(MediaTestEnvironment.SamplePath, 144000, VideoTimeBase, 160),
            new(MediaTestEnvironment.SamplePath, 160000, VideoTimeBase, 160),
            // 境界の 10 tick 後。1 枚経路の意味（要求以降で最初のフレーム）を保つ。
            new(MediaTestEnvironment.SamplePath, 144010, VideoTimeBase, 160),
        };

        var items = await service.BatchAsync(requests);
        _output.WriteLine($"actual={string.Join(", ", items.Select(item => item.ActualVideoPts))}");
        Assert.Equal(3, items.Count);
        Assert.Equal(144000, items[0].ActualVideoPts);
        Assert.Equal(160000, items[1].ActualVideoPts);
        Assert.True(items[2].ActualVideoPts >= 144010);
        Assert.NotEqual(144010, items[2].ActualVideoPts);
        Assert.All(items, item => Assert.False(item.Result.IsEmpty));
    }
}