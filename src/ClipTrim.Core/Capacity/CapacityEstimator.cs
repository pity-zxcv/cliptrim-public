using ClipTrim.Core.Editing;

namespace ClipTrim.Core.Capacity;

/// <summary>
/// 容量見積もり（technical-spec §8.3）。
/// sample bytes + max(2%, 4 MiB/クリップ) の管理情報余裕、さらに max(256 MiB, 合計の5%) の作業余裕。
/// </summary>
public static class CapacityEstimator
{
    public const long ManagementPerClip = 4L * 1024 * 1024;

    public const double ManagementRatio = 0.02;

    public const long WorkingMinimum = 256L * 1024 * 1024;

    public const double WorkingRatio = 0.05;

    public sealed record ClipEstimate(Guid RangeId, long SampleBytes, long EstimatedBytes);

    public sealed record Estimate(
        IReadOnlyList<ClipEstimate> Clips,
        long TotalSampleBytes,
        long TotalEstimatedBytes,
        long RequiredFreeBytes);

    public static ClipEstimate EstimateClip(Guid rangeId, PacketTrack video, long startPts, long endPtsExclusive, IReadOnlyList<PacketTrack> audioTracks)
    {
        throw new NotImplementedException("ClipTrim.Core: CapacityEstimator.EstimateClip");
    }

    public static Estimate EstimateProject(PacketIndex index, IEnumerable<CutRange> clips)
    {
        throw new NotImplementedException("ClipTrim.Core: CapacityEstimator.EstimateProject");
    }

    /// <summary>元動画を削除した場合の純増減。同一ボリュームかで意味が変わる（ui-spec §6）。</summary>
    public static long NetChangeAfterSourceDeletion(long sourceSize, long outputTotal, bool sameVolume)
    {
        throw new NotImplementedException("ClipTrim.Core: CapacityEstimator.NetChangeAfterSourceDeletion");
    }
}
