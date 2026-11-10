using ClipTrim.Core.Capacity;
using Xunit;
using ClipTrim.Core.Editing;

namespace ClipTrim.Core.Tests;

/// <summary>technical-spec §8.3 の容量見積もり式。</summary>
public sealed class CapacityEstimatorTests
{
    [Fact]
    public void 見積もりはsampleバイトに管理余裕4MiBを足す()
    {
        var index = TestMedia.Small(videoPacketBytes: 1_000, audioPacketBytes: 400);

        var estimate = CapacityEstimator.EstimateClip(Guid.NewGuid(), index.Video, 0, 16000, index.AudioTracks);

        // 映像 250 パケット x 1,000 = 250,000
        // 音声 [0,50000) は 49 パケット x 400 = 19,600（先頭なので priming なし）
        Assert.Equal(269_600, estimate.SampleBytes);
        Assert.Equal(269_600 + (4L * 1024 * 1024), estimate.EstimatedBytes);
    }

    [Fact]
    public void 途中の区間はprimingパケット分もsampleバイトに含める()
    {
        var index = TestMedia.Small(videoPacketBytes: 1_000, audioPacketBytes: 400);

        var estimate = CapacityEstimator.EstimateClip(Guid.NewGuid(), index.Video, 16000, 32000, index.AudioTracks);

        // 映像 250 パケット = 250,000
        // 音声 [50000,100000) = unit 48..97 の 50 + priming 1 = 51 パケット x 400 = 20,400
        Assert.Equal(270_400, estimate.SampleBytes);
        Assert.Equal(270_400 + (4L * 1024 * 1024), estimate.EstimatedBytes);
    }

    [Fact]
    public void 複数の音声トラックを合算する()
    {
        var index = TestMedia.Small(videoPacketBytes: 1_000, audioTrackCount: 2, audioPacketBytes: 400);

        var estimate = CapacityEstimator.EstimateClip(Guid.NewGuid(), index.Video, 0, 16000, index.AudioTracks);

        Assert.Equal(250_000 + (2 * 19_600), estimate.SampleBytes);
    }

    [Fact]
    public void 管理余裕は2パーセントが4MiBを超えると2パーセントになる()
    {
        const long sampleBytes = 300L * 1024 * 1024;   // 314,572,800

        Assert.Equal(300L * 1024 * 1024, sampleBytes);
        Assert.Equal(sampleBytes + 6_291_456, CapacityEstimator.EstimateBytes(sampleBytes));
    }

    [Fact]
    public void 管理余裕はsampleバイトが小さくても4MiBを下回らない()
    {
        Assert.Equal(4L * 1024 * 1024, CapacityEstimator.EstimateBytes(0));
        Assert.Equal(1_000 + (4L * 1024 * 1024), CapacityEstimator.EstimateBytes(1_000));
        Assert.Throws<ArgumentOutOfRangeException>(() => CapacityEstimator.EstimateBytes(-1));
    }

    [Fact]
    public void 全体の必要容量は合計に半端ない作業余裕を足す()
    {
        var index = TestMedia.Small();
        var timeBase = index.Video.TimeBase;
        var clips = new[]
        {
            new CutRange(Guid.NewGuid(), null, null, null, 0, 16000, timeBase),
            new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase),
        };

        var estimate = CapacityEstimator.EstimateProject(index, clips);

        Assert.Equal(2, estimate.Clips.Count);
        Assert.Equal(estimate.Clips.Sum(c => c.SampleBytes), estimate.TotalSampleBytes);
        Assert.Equal(estimate.Clips.Sum(c => c.EstimatedBytes), estimate.TotalEstimatedBytes);
        Assert.Equal(estimate.TotalEstimatedBytes + CapacityEstimator.WorkingMinimum, estimate.RequiredFreeBytes);
    }

    [Fact]
    public void 合計が大きいときは作業余裕が5パーセントになる()
    {
        var index = TestMedia.Create(new long[] { 0 }, 250, videoPacketBytes: 100_000_000, audioPacketBytes: 1);
        var timeBase = index.Video.TimeBase;
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 0, 16000, timeBase);

        var estimate = CapacityEstimator.EstimateProject(index, new[] { clip });

        const long sampleBytes = (250L * 100_000_000) + 49;              // 25,000,000,049
        const long estimatedBytes = sampleBytes + 500_000_001;           // ceil(2%)
        const long working = 1_275_000_003;                              // ceil(5% of estimated)
        Assert.Equal(sampleBytes, estimate.TotalSampleBytes);
        Assert.Equal(estimatedBytes, estimate.TotalEstimatedBytes);
        Assert.Equal(estimatedBytes + working, estimate.RequiredFreeBytes);
    }

    [Fact]
    public void 未完成と空のクリップは見積もりに数えない()
    {
        var index = TestMedia.Small();
        var timeBase = index.Video.TimeBase;
        var clips = new[]
        {
            new CutRange(Guid.NewGuid(), null, null, null, 0, null, timeBase),
            new CutRange(Guid.NewGuid(), null, null, null, 32000, 32000, timeBase),
            new CutRange(Guid.NewGuid(), null, null, null, 0, 16000, timeBase),
        };

        var estimate = CapacityEstimator.EstimateProject(index, clips);

        Assert.Single(estimate.Clips);
    }

    [Fact]
    public void 元動画を削除した場合の純増減は同一ボリュームなら出力から元を引く()
    {
        Assert.Equal(-1_728_388_311, CapacityEstimator.NetChangeAfterSourceDeletion(2_378_388_311, 650_000_000, sameVolume: true));
        Assert.Equal(650_000_000, CapacityEstimator.NetChangeAfterSourceDeletion(2_378_388_311, 650_000_000, sameVolume: false));
        Assert.Equal(0, CapacityEstimator.NetChangeAfterSourceDeletion(1, 1, sameVolume: true));
    }
}
