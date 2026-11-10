using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.Core.Capacity;

/// <summary>
/// 容量見積もり（technical-spec §8.3）。
/// sample bytes + max(2%, 4 MiB/クリップ) の管理情報余裕、さらに max(256 MiB, 合計の5%) の作業余裕。
/// </summary>
/// <remarks>
/// <para>
/// sample bytes は実際に書き出す圧縮パケットのサイズ合計。映像は [start, end) の提示フレーム、
/// 音声は区間と重なる完全な access unit と復号準備用の先行1パケットを含む（technical-spec §7）。
/// </para>
/// <para>
/// 見積もりは絶対保証ではない。書き込み中の容量不足は別途処理する（technical-spec §8.3）。
/// 丸めは常に切り上げ、必要バイトを下回らない側へ倒す。
/// </para>
/// </remarks>
public static class CapacityEstimator
{
    /// <summary>1クリップあたりの管理情報余裕の下限（4 MiB）。</summary>
    public const long ManagementPerClip = 4L * 1024 * 1024;

    /// <summary>管理情報余裕の比率（sample bytes の 2%）。</summary>
    public const double ManagementRatio = 0.02;

    /// <summary>作業余裕の下限（256 MiB）。</summary>
    public const long WorkingMinimum = 256L * 1024 * 1024;

    /// <summary>作業余裕の比率（合計見積もりの 5%）。</summary>
    public const double WorkingRatio = 0.05;

    public sealed record ClipEstimate(Guid RangeId, long SampleBytes, long EstimatedBytes);

    public sealed record Estimate(
        IReadOnlyList<ClipEstimate> Clips,
        long TotalSampleBytes,
        long TotalEstimatedBytes,
        long RequiredFreeBytes);

    /// <summary>
    /// 1クリップ分の見積もり。startPts と endPtsExclusive は映像 time_base。
    /// 音声トラックは複数指定でき、それぞれの time_base へ換算して選択する。
    /// </summary>
    public static ClipEstimate EstimateClip(
        Guid rangeId,
        PacketTrack video,
        long startPts,
        long endPtsExclusive,
        IReadOnlyList<PacketTrack> audioTracks)
    {
        ArgumentNullException.ThrowIfNull(video);
        ArgumentNullException.ThrowIfNull(audioTracks);

        var sampleBytes = MeasureClip(video, startPts, endPtsExclusive, audioTracks);
        return new ClipEstimate(rangeId, sampleBytes, EstimateBytes(sampleBytes));
    }

    /// <summary>
    /// 見積もり対象のクリップ集合から全体の必要容量を出す。開始・終了が未完成、または空・逆転の
    /// クリップは保存対象外として数えない（ui-spec §4.5: 未完成は除外を明示して保存する）。
    /// </summary>
    public static Estimate EstimateProject(PacketIndex index, IEnumerable<CutRange> clips)
    {
        ArgumentNullException.ThrowIfNull(index);
        ArgumentNullException.ThrowIfNull(clips);

        var video = index.Video;
        var estimates = new List<ClipEstimate>();
        var totalSample = 0L;
        var totalEstimated = 0L;
        foreach (var clip in clips)
        {
            if (clip.StartPts is not { } start || clip.EndPts is not { } end) continue;
            if (end <= start) continue;
            var estimate = EstimateClip(clip.Id, video, start, end, index.AudioTracks);
            estimates.Add(estimate);
            totalSample = checked(totalSample + estimate.SampleBytes);
            totalEstimated = checked(totalEstimated + estimate.EstimatedBytes);
        }

        var working = Math.Max(WorkingMinimum, RoundUp(totalEstimated, WorkingRatio));
        var required = checked(totalEstimated + working);
        return new Estimate(estimates, totalSample, totalEstimated, required);
    }

    /// <summary>
    /// sample bytes から管理情報余裕を含む出力見積もりを出す。
    /// sampleBytes + max(2%, 4 MiB)。
    /// </summary>
    public static long EstimateBytes(long sampleBytes)
    {
        if (sampleBytes < 0) throw new ArgumentOutOfRangeException(nameof(sampleBytes), sampleBytes, "sampleBytes must not be negative");
        var management = Math.Max(ManagementPerClip, RoundUp(sampleBytes, ManagementRatio));
        return checked(sampleBytes + management);
    }

    /// <summary>
    /// 元動画を削除した場合の容量の増減。
    /// <paramref name="sameVolume"/> が true のときは同一ボリュームの純増減（負値が解放）、
    /// false のときは出力先ボリュームの増分（正値が使用）を返す。別ボリュームでは
    /// 「元のボリュームで解放」と「出力先で使用」が同時に起きるため、ui-spec §6 に従い
    /// 呼び出し側が <paramref name="sourceSize"/> と合わせて分けて表示する。
    /// </summary>
    public static long NetChangeAfterSourceDeletion(long sourceSize, long outputTotal, bool sameVolume)
    {
        if (sourceSize < 0) throw new ArgumentOutOfRangeException(nameof(sourceSize), sourceSize, "sourceSize must not be negative");
        if (outputTotal < 0) throw new ArgumentOutOfRangeException(nameof(outputTotal), outputTotal, "outputTotal must not be negative");
        return sameVolume
            ? checked(outputTotal - sourceSize)
            : outputTotal;
    }

    /// <summary>実際に書き出すパケットの payload 合計。</summary>
    private static long MeasureClip(PacketTrack video, long startPts, long endPtsExclusive, IReadOnlyList<PacketTrack> audioTracks)
    {
        var (videoFirst, videoCount) = PacketSelection.VideoRange(video, startPts, endPtsExclusive);
        var total = PacketSelection.SumBytes(video, videoFirst, videoCount);
        foreach (var audio in audioTracks)
        {
            var (first, count) = PacketSelection.AudioRange(audio, startPts, endPtsExclusive, video.TimeBase);
            if (first < 0 || count <= 0) continue;
            var priming = PacketSelection.PrimingOrdinal(first);
            if (priming >= 0) total = checked(total + audio.Packets[priming].Size);
            total = checked(total + PacketSelection.SumBytes(audio, first, count));
        }
        return total;
    }

    /// <summary>ratio を掛けて切り上げる（0 のときは 0）。</summary>
    private static long RoundUp(long value, double ratio)
    {
        if (value <= 0) return 0;
        var scaled = (decimal)value * (decimal)ratio;
        return (long)decimal.Ceiling(scaled);
    }
}
