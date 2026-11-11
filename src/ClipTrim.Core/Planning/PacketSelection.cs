using ClipTrim.Core.Time;

namespace ClipTrim.Core.Planning;

/// <summary>
/// 保存するパケット区間の決定（technical-spec §6/§7）。<see cref="ExportPlanBuilder"/> と
/// <see cref="Capacity.CapacityEstimator"/> で同じ選択規則を共有する。
/// </summary>
/// <remarks>
/// 映像: [startPts, endPtsExclusive) の PTS を持つ連続 ordinal。
/// 音声: 映像区間と重なる完全な access unit（開始に重なる先行 unit を含む）と、復号準備用の直前1パケット。
/// time_base の異なる比較は Int128 の交差乗算で行い、丸め誤差を入れない。
/// </remarks>
internal static class PacketSelection
{
    /// <summary>映像の連続区間。空なら (-1, 0)。startPts 等は映像 time_base。</summary>
    public static (int First, int Count) VideoRange(PacketTrack video, long startPts, long endPtsExclusive)
    {
        if (video.IsEmpty || endPtsExclusive <= startPts) return (-1, 0);
        var first = video.FirstIndexAtOrAfter(startPts);
        var afterLast = video.FirstIndexAtOrAfter(endPtsExclusive);
        return afterLast > first ? (first, afterLast - first) : (-1, 0);
    }

    /// <summary>
    /// 音声の連続区間。映像区間と重なる完全な access unit を返す。空なら (-1, 0)。
    /// startPts と endPtsExclusive は映像 time_base、比較は音声 time_base との交差乗算で行う。
    /// </summary>
    public static (int First, int Count) AudioRange(
        PacketTrack audio,
        long startPts,
        long endPtsExclusive,
        TimeBase videoTimeBase)
    {
        var packets = audio.Packets;
        if (packets.Count == 0 || endPtsExclusive <= startPts) return (-1, 0);
        var audioTimeBase = audio.TimeBase;

        // PTS が start 以上の最初の unit。
        var first = LowerBoundAtOrAfterPts(packets, startPts, audioTimeBase, videoTimeBase);
        // 開始に重なる先行 unit を完全な access unit として含める（technical-spec §7-1）。
        while (first > 0 && EndsAfter(packets[first - 1], startPts, audioTimeBase, videoTimeBase)) first--;
        // 終了より前に開始する unit を最後まで含める（終了に重なる unit も完全に保持する）。
        var last = first;
        while (last < packets.Count && StartsBefore(packets[last].Pts, endPtsExclusive, audioTimeBase, videoTimeBase)) last++;
        return last > first ? (first, last - first) : (-1, 0);
    }

    /// <summary>復号準備用の先行1パケットの ordinal。先頭なら -1（保持できない）。</summary>
    public static int PrimingOrdinal(int firstOrdinal) => firstOrdinal > 0 ? firstOrdinal - 1 : -1;

    /// <summary>連続区間の payload 合計。</summary>
    public static long SumBytes(PacketTrack track, int first, int count)
    {
        if (first < 0 || count <= 0) return 0;
        var total = 0L;
        var packets = track.Packets;
        for (var i = 0; i < count; i++) total = checked(total + packets[first + i].Size);
        return total;
    }

    /// <summary>PTS が startPts 以上の最初の ordinal（無ければ Count）。</summary>
    private static int LowerBoundAtOrAfterPts(
        IReadOnlyList<PacketEntry> packets,
        long startPts,
        TimeBase audioTimeBase,
        TimeBase videoTimeBase)
    {
        var lo = 0;
        var hi = packets.Count;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (CompareAudioToVideo(packets[mid].Pts, startPts, audioTimeBase, videoTimeBase) < 0) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    }

    /// <summary>unit の終端が映像時刻 startPts より後か（= 映像区間の開始に重なるか）。</summary>
    private static bool EndsAfter(PacketEntry packet, long startPts, TimeBase audioTimeBase, TimeBase videoTimeBase) =>
        CompareAudioToVideo((Int128)packet.Pts + packet.Duration, startPts, audioTimeBase, videoTimeBase) > 0;

    /// <summary>unit の開始が映像時刻 endPtsExclusive より前か。</summary>
    private static bool StartsBefore(long audioPts, long endPtsExclusive, TimeBase audioTimeBase, TimeBase videoTimeBase) =>
        CompareAudioToVideo(audioPts, endPtsExclusive, audioTimeBase, videoTimeBase) < 0;

    /// <summary>
    /// 音声 tick と映像 tick を時刻として比べる。分子も交差乗算に含める
    /// （<c>1001/30000</c> のように分子が 1 でない time_base で結果が別物になるため）。
    /// </summary>
    /// <remarks>
    /// 音声の秒 = <c>audioPts × audioTB.Numerator ÷ audioTB.Denominator</c>、
    /// 映像の秒 = <c>videoPts × videoTB.Numerator ÷ videoTB.Denominator</c> なので、
    /// 音声 &lt; 映像 ⟺
    /// <c>audioPts × audioTB.Numerator × videoTB.Denominator &lt; videoPts × videoTB.Numerator × audioTB.Denominator</c>。
    /// Int128 の中間積で桁あふれさせない。
    /// </remarks>
    private static int CompareAudioToVideo(Int128 audioPts, long videoPts, TimeBase audioTimeBase, TimeBase videoTimeBase)
    {
        var left = audioPts * audioTimeBase.Numerator * videoTimeBase.Denominator;
        var right = (Int128)videoPts * videoTimeBase.Numerator * audioTimeBase.Denominator;
        return left.CompareTo(right);
    }
}
