namespace ClipTrim.Core.Planning;

/// <summary>
/// 安全境界（映像の独立復号開始点）の集合 K。昇順・重複なしを前提に二分探索を提供する。
/// 数式は technical-spec §6: Sin = max{k in K | k <= Rin}、Sout = min{k in K or videoEOF | k >= Rout}。
/// </summary>
public sealed class SafeBoundarySet
{
    private readonly long[] _boundaries;

    public SafeBoundarySet(IEnumerable<long> boundaries)
    {
        var sorted = boundaries.Distinct().OrderBy(x => x).ToArray();
        _boundaries = sorted;
    }

    public IReadOnlyList<long> Values => _boundaries;

    public int Count => _boundaries.Length;

    public bool IsEmpty => _boundaries.Length == 0;

    /// <summary>max{k in K | k &lt;= pts}。無ければ null。</summary>
    public long? Floor(long pts)
    {
        var idx = LastIndexAtOrBefore(pts);
        return idx >= 0 ? _boundaries[idx] : null;
    }

    /// <summary>min{k in K | k &gt;= pts}。無ければ null。</summary>
    public long? Ceiling(long pts)
    {
        var idx = FirstIndexAtOrAfter(pts);
        return idx < _boundaries.Length ? _boundaries[idx] : null;
    }

    /// <summary>pts より厳密に小さい最大の境界。</summary>
    public long? PreviousStrict(long pts)
    {
        // pts - 1 で long.MinValue を越えないようにする（CutPlanner と同じ契約）。
        if (pts == long.MinValue) return null;
        var idx = LastIndexAtOrBefore(pts - 1);
        return idx >= 0 ? _boundaries[idx] : null;
    }

    /// <summary>pts より厳密に大きい最小の境界。</summary>
    public long? NextStrict(long pts)
    {
        if (pts == long.MaxValue) return null;
        var idx = FirstIndexAtOrAfter(pts + 1);
        return idx < _boundaries.Length ? _boundaries[idx] : null;
    }

    /// <summary>[start, end) に含まれる境界の数。</summary>
    public int CountBetween(long start, long end)
    {
        if (end <= start) return 0;
        var first = FirstIndexAtOrAfter(start);
        var last = FirstIndexAtOrAfter(end);
        return last - first;
    }

    public bool Contains(long pts)
    {
        var idx = FirstIndexAtOrAfter(pts);
        return idx < _boundaries.Length && _boundaries[idx] == pts;
    }

    private int FirstIndexAtOrAfter(long pts)
    {
        var lo = 0;
        var hi = _boundaries.Length;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (_boundaries[mid] < pts) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    }

    private int LastIndexAtOrBefore(long pts)
    {
        var lo = 0;
        var hi = _boundaries.Length;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (_boundaries[mid] <= pts) lo = mid + 1;
            else hi = mid;
        }
        return lo - 1;
    }
}
