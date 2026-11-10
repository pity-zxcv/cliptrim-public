using ClipTrim.Core.Time;

namespace ClipTrim.Core;

[Flags]
public enum PacketFlags
{
    None = 0,

    /// <summary>ランダムアクセス開始点（ffprobe の K フラグ）。</summary>
    Key = 1,

    /// <summary>demux 時に捨てる指定（ffprobe の D フラグ）。</summary>
    Discard = 2,
}

/// <summary>
/// 圧縮パケット1件の所在。payload は file offset とサイズで特定する。
/// </summary>
public readonly record struct PacketEntry(
    int Ordinal,
    long Pts,
    long Dts,
    long Duration,
    long FileOffset,
    int Size,
    PacketFlags Flags)
{
    public bool IsKey => (Flags & PacketFlags.Key) != 0;

    public bool IsDiscard => (Flags & PacketFlags.Discard) != 0;

    public long EndPts => Pts + Duration;
}

/// <summary>ストリーム1本分のパケット列。昇順（DTS順）を前提とする。</summary>
public sealed class PacketTrack
{
    public PacketTrack(StreamDescriptor descriptor, IReadOnlyList<PacketEntry> packets)
    {
        Descriptor = descriptor ?? throw new ArgumentNullException(nameof(descriptor));
        Packets = packets ?? throw new ArgumentNullException(nameof(packets));
        var total = 0L;
        for (var i = 0; i < packets.Count; i++) total += packets[i].Size;
        TotalBytes = total;
    }

    public StreamDescriptor Descriptor { get; }

    public IReadOnlyList<PacketEntry> Packets { get; }

    public long TotalBytes { get; }

    public TimeBase TimeBase => Descriptor.TimeBase;

    public int Count => Packets.Count;

    public bool IsEmpty => Packets.Count == 0;

    public long StartPts => IsEmpty ? 0 : Packets[0].Pts;

    public long EndPts => IsEmpty ? 0 : Packets[^1].EndPts;

    public MediaTime StartTime => new(StartPts, TimeBase);

    public MediaTime EndTime => new(EndPts, TimeBase);

    /// <summary>PTS が <paramref name="pts"/> 以上の最初のパケット番号。無ければ Count。</summary>
    public int FirstIndexAtOrAfter(long pts)
    {
        var lo = 0;
        var hi = Packets.Count;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (Packets[mid].Pts < pts) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    }

    /// <summary>PTS が <paramref name="pts"/> 以下の最後のパケット番号。無ければ -1。</summary>
    public int LastIndexAtOrBefore(long pts)
    {
        var lo = 0;
        var hi = Packets.Count;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (Packets[mid].Pts <= pts) lo = mid + 1;
            else hi = mid;
        }
        return lo - 1;
    }

    /// <summary>範囲 [startPts, endPtsExclusive) と重なるパケットの連続区間。空なら (-1, -1)。</summary>
    public (int Start, int Count) IndexRangeOverlapping(long startPts, long endPtsExclusive)
    {
        if (IsEmpty || endPtsExclusive <= startPts) return (-1, 0);
        var start = FirstIndexAtOrAfter(startPts);
        // 境界をまたぐ先行パケット（PTS &lt; start かつ EndPts &gt; start）を含める。
        if (start > 0 && Packets[start - 1].EndPts > startPts) start -= 1;
        var end = start;
        while (end < Packets.Count && Packets[end].Pts < endPtsExclusive) end++;
        return end == start ? (-1, 0) : (start, end - start);
    }

    public long BytesInRange(long startPts, long endPtsExclusive)
    {
        var (start, count) = IndexRangeOverlapping(startPts, endPtsExclusive);
        var total = 0L;
        for (var i = 0; i < count; i++) total += Packets[start + i].Size;
        return total;
    }
}
