using ClipTrim.Core;
using ClipTrim.Core.Capacity;
using ClipTrim.Core.Editing;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 画面に出す容量見積もり。選んだ範囲に重なる圧縮パケットのバイト数から求める（design §7）。
/// 管理情報の余裕は Core の <see cref="CapacityEstimator"/> と同じ定数を使い、数値の食い違いを避ける。
/// </summary>
public static class UiCapacity
{
    public sealed record ClipBytes(Guid ClipId, long SampleBytes, long EstimatedBytes);

    public sealed record Estimate(IReadOnlyList<ClipBytes> Clips, long TotalSampleBytes, long TotalEstimatedBytes, long RequiredFreeBytes);

    public static long SampleBytes(PacketIndex index, long startPts, long endPtsExclusive)
    {
        var bytes = index.Video.BytesInRange(startPts, endPtsExclusive);
        foreach (var track in index.AudioTracks)
        {
            var audioStart = ToTrackTicks(startPts, index.Video.TimeBase, track.TimeBase);
            var audioEnd = ToTrackTicks(endPtsExclusive, index.Video.TimeBase, track.TimeBase);
            bytes += track.BytesInRange(audioStart, audioEnd);
        }
        return bytes;
    }

    public static long EstimateBytes(long sampleBytes)
    {
        var margin = Math.Max(
            (long)Math.Ceiling(sampleBytes * CapacityEstimator.ManagementRatio),
            CapacityEstimator.ManagementPerClip);
        return sampleBytes + margin;
    }

    public static Estimate EstimateProject(PacketIndex index, IEnumerable<CutRange> clips)
    {
        var list = new List<ClipBytes>();
        var ordered = clips
            .Where(c => c.IsComplete)
            .OrderBy(c => c.StartPts)
            .ToList();
        foreach (var clip in ordered)
        {
            var sample = SampleBytes(index, clip.StartPts!.Value, clip.EndPts!.Value);
            list.Add(new ClipBytes(clip.Id, sample, EstimateBytes(sample)));
        }

        var totalSample = list.Sum(c => c.SampleBytes);
        var totalEstimated = list.Sum(c => c.EstimatedBytes);
        var working = Math.Max(CapacityEstimator.WorkingMinimum, (long)Math.Ceiling(totalEstimated * CapacityEstimator.WorkingRatio));
        return new Estimate(list, totalSample, totalEstimated, totalEstimated + working);
    }

    private static long ToTrackTicks(long ticks, ClipTrim.Core.Time.TimeBase from, ClipTrim.Core.Time.TimeBase to) =>
        from == to ? ticks : ClipTrim.Core.Time.MediaMath.Rescale(ticks, from, to);
}
