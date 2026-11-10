using System.Diagnostics;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Imaging;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

/// <summary>実素材でのサムネイルと波形の実測。CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。</summary>
[Collection(MediaIntegrationCollection.Name)]
public sealed class ImagingIntegrationTests
{
    /// <summary>本素材の安全境界。144000 tick / 15360 = 9.375 秒。</summary>
    private const long BoundaryPts = 144000;

    private static readonly TimeBase VideoTimeBase = new(1, 15360);

    private readonly ITestOutputHelper _output;

    public ImagingIntegrationTests(ITestOutputHelper output) => _output = output;

    [Fact]
    public async Task Thumbnail_安全境界1枚を生成して寸法とバイト数を実測する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        using var cache = new TemporaryOutputDirectory("thumb-cache");
        var service = new FfmpegThumbnailService(cacheDirectory: cache.Combine("thumb"));
        var request = new ThumbnailRequest(MediaTestEnvironment.SamplePath, BoundaryPts, VideoTimeBase, 160);

        var details = await service.GetDetailedAsync(request);
        _output.WriteLine($"elapsed_ms={details.Elapsed.TotalMilliseconds:0.0} fromCache={details.FromCache}");
        _output.WriteLine($"width={details.Result.Width} height={details.Result.Height} bytes={details.Result.BgraPixels.Length}");
        _output.WriteLine($"requestedPts={BoundaryPts} actualPts={details.ActualVideoPts} actualSeconds={details.ActualSeconds:0.######}");

        Assert.False(details.Result.IsEmpty);
        Assert.Equal(160, details.Result.Width);
        Assert.Equal(90, details.Result.Height);
        Assert.Equal(160 * 90 * 4, details.Result.BgraPixels.Length);
        Assert.Equal(BoundaryPts, details.ActualVideoPts);
        Assert.Equal(9.375, details.ActualSeconds, 4);
        Assert.False(details.FromCache);

        // 2回目はキャッシュから返る。
        var second = await service.GetDetailedAsync(request);
        _output.WriteLine($"second elapsed_ms={second.Elapsed.TotalMilliseconds:0.0} fromCache={second.FromCache}");
        Assert.True(second.FromCache);
        Assert.Equal(details.Result.BgraPixels.Length, second.Result.BgraPixels.Length);
        Assert.True(second.Elapsed < details.Elapsed, "2回目が1回目より遅いのはキャッシュが効いていない兆候です。");
    }

    [Fact]
    public async Task Thumbnail_境界でない位置では次のフレームが返ることを記録する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        using var cache = new TemporaryOutputDirectory("thumb-cache2");
        var service = new FfmpegThumbnailService(cacheDirectory: cache.Combine("thumb"));

        // 144010 tick は境界の 10 tick 後。入力 -ss + accurate_seek は「要求以降の最初のフレーム」を返すため、
        // 実際の PTS は 144064（次のフレーム）になる。要求と実際がずれることを検出できることを確かめる。
        var details = await service.GetDetailedAsync(new ThumbnailRequest(MediaTestEnvironment.SamplePath, 144010, VideoTimeBase, 160));
        _output.WriteLine($"requested=144010 actual={details.ActualVideoPts} seconds={details.ActualSeconds:0.######}");

        Assert.False(details.Result.IsEmpty);
        Assert.True(details.ActualVideoPts >= 144010, $"実際の PTS {details.ActualVideoPts} が要求より前です。");
        Assert.Equal(0, details.ActualVideoPts % 64);
        Assert.NotEqual(144010, details.ActualVideoPts);
    }

    [Fact]
    public async Task Thumbnail_存在しないファイルは例外()
    {
        var service = new FfmpegThumbnailService(cacheDirectory: Path.Combine(Path.GetTempPath(), "cliptrim-thumb-" + Guid.NewGuid().ToString("N")));
        await Assert.ThrowsAsync<MediaInputException>(() =>
            service.GetAsync(new ThumbnailRequest(Path.Combine(Path.GetTempPath(), "no-such.mp4"), 0, VideoTimeBase, 160)));
    }

    [Fact]
    public async Task Waveform_実素材のピークを実測する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var service = new FfmpegWaveformService();

        // UI の波形レーンが使う本数の目安（200）でも実測する。
        var coarseStopwatch = Stopwatch.StartNew();
        var coarse = await service.GetAsync(MediaTestEnvironment.SamplePath, 200);
        coarseStopwatch.Stop();
        Assert.NotNull(coarse);
        _output.WriteLine($"buckets=200 elapsed_ms={coarseStopwatch.ElapsedMilliseconds} max={coarse!.Peaks.Max():0.000} nonZero={coarse.Peaks.Count(p => p > 0)}");

        var stopwatch = Stopwatch.StartNew();
        var data = await service.GetAsync(MediaTestEnvironment.SamplePath, 1000);
        stopwatch.Stop();

        Assert.NotNull(data);
        _output.WriteLine($"elapsed_ms={stopwatch.ElapsedMilliseconds} buckets={data!.BucketCount}");
        _output.WriteLine($"peaks[0..9]={string.Join(", ", data.Peaks.Take(10).Select(p => p.ToString("0.000")))}");
        _output.WriteLine($"max={data.Peaks.Max():0.000} nonZero={data.Peaks.Count(p => p > 0)}");

        Assert.Equal(1000, data.BucketCount);
        Assert.Equal(1000, data.Peaks.Length);
        Assert.All(data.Peaks, peak => Assert.InRange(peak, 0f, 1f));
        Assert.True(data.Peaks.Max() > 0.01f, "ピークがすべてほぼ無音です。");
        Assert.True(data.Peaks.Max() <= 1.0f);
    }
}
