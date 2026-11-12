namespace ClipTrim.Core.Learning;

/// <summary>
/// 安全境界で区切られた区間（セグメント）の列。学習の単位。
/// </summary>
/// <remarks>
/// <para>
/// このアプリで切れる位置は安全境界（映像の独立復号開始点）だけなので、「隣り合う境界に挟まれた区間ごとに
/// 残す／捨てるの2値」を当てれば保存範囲を決められる（docs/auto-cut-learning-plan.md §1）。
/// 保存範囲の端点は常に安全境界の上にある（<see cref="Planning.CutPlanner"/>）ため、
/// 保存に成功した範囲は必ずセグメントの整数個ぶんになる。これが誤差ゼロの正解ラベルになる根拠。
/// </para>
/// <para>
/// 点列は「映像先頭 → 各安全境界 → 映像終端」の昇順・重複なし。セグメント i は
/// <c>[点 i, 点 i+1)</c> で、<see cref="Count"/> は <c>点数 - 1</c>。
/// 負の PTS（B フレームの composition offset など）もそのまま扱う。
/// </para>
/// </remarks>
public sealed class SegmentGrid
{
    private readonly long[] _points;

    /// <param name="boundaryPts">安全境界の PTS（映像 time_base）。順不同・重複可。端点（先頭・終端）は含めない。</param>
    /// <param name="videoStartPts">映像先頭の PTS。</param>
    /// <param name="videoEndPts">映像終端の PTS（排他）。</param>
    public SegmentGrid(IEnumerable<long> boundaryPts, long videoStartPts, long videoEndPts)
    {
        ArgumentNullException.ThrowIfNull(boundaryPts);

        // 映像の外に出る境界は捨てる（壊れた索引でも区間長が負にならないようにする）。
        var interior = boundaryPts
            .Where(pts => pts > videoStartPts && pts < videoEndPts)
            .Distinct()
            .OrderBy(pts => pts)
            .ToArray();

        if (videoEndPts <= videoStartPts)
        {
            // 空の映像。セグメント 0 個として扱う（呼び出し側は Count == 0 を見る）。
            _points = new[] { videoStartPts };
            return;
        }

        _points = new long[interior.Length + 2];
        _points[0] = videoStartPts;
        interior.CopyTo(_points, 1);
        _points[^1] = videoEndPts;
    }

    /// <summary>区切りの点（昇順）。点数は <see cref="Count"/> + 1。</summary>
    public IReadOnlyList<long> Points => _points;

    /// <summary>セグメント数。</summary>
    public int Count => _points.Length - 1;

    public bool IsEmpty => Count == 0;

    /// <summary>セグメント <paramref name="index"/> の開始 PTS（包含）。</summary>
    public long StartPts(int index)
    {
        if ((uint)index >= (uint)Math.Max(Count, 0))
        {
            throw new ArgumentOutOfRangeException(nameof(index), index, "セグメントの範囲外です");
        }

        return _points[index];
    }

    /// <summary>セグメント <paramref name="index"/> の終了 PTS（排他）。</summary>
    public long EndPtsExclusive(int index)
    {
        if ((uint)index >= (uint)Math.Max(Count, 0))
        {
            throw new ArgumentOutOfRangeException(nameof(index), index, "セグメントの範囲外です");
        }

        return _points[index + 1];
    }

    /// <summary>点 <paramref name="pts"/> を含むセグメントの番号。<paramref name="pts"/> が映像終端以上なら <see cref="Count"/>。</summary>
    public int IndexContaining(long pts)
    {
        if (Count == 0) return 0;
        if (pts <= _points[0]) return 0;
        if (pts >= _points[^1]) return Count;

        // max{i | 点 i <= pts}
        var lo = 0;
        var hi = _points.Length;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (_points[mid] <= pts) lo = mid + 1;
            else hi = mid;
        }

        return lo - 1;
    }

    /// <summary>
    /// 範囲の端 <paramref name="pts"/> に対応する「区切りの番号」（0〜<see cref="Count"/>）。
    /// 保存範囲の端点は必ず安全境界・映像先頭・映像終端のいずれかなので、区切りの番号へ一意に写せる。
    /// </summary>
    /// <returns>一致する区切りが無ければ -1（安全境界の上に無い）。</returns>
    public int PointIndex(long pts)
    {
        var index = IndexContaining(pts);
        if (index < _points.Length && _points[index] == pts) return index;
        return -1;
    }

    /// <summary>
    /// 保存に成功した範囲（和集合）から、セグメントごとの「残す」ラベルを作る。
    /// 範囲は安全境界の上にある前提。境界上に無い端は最も近い内側の区切りへ丸める（ラベルを捨てない）。
    /// </summary>
    public bool[] BuildKeepMask(IEnumerable<(long StartPts, long EndPtsExclusive)> keptRanges)
    {
        ArgumentNullException.ThrowIfNull(keptRanges);

        var mask = new bool[Count];
        foreach (var (startPts, endPtsExclusive) in keptRanges)
        {
            if (endPtsExclusive <= startPts) continue;

            var first = IndexContaining(startPts);
            var last = IndexContaining(endPtsExclusive);
            if (first < 0) first = 0;
            if (last > Count) last = Count;
            for (var i = first; i < last; i++) mask[i] = true;
        }

        return mask;
    }

    /// <summary>
    /// 「残す」が連続する区間を、保存範囲（<see cref="StartPts"/> / <see cref="EndPtsExclusive"/>）へ戻す。
    /// 復号結果とラベルの両方をこの形で扱う（評価の IoU 計算も同じ表現）。
    /// </summary>
    public IReadOnlyList<(long StartPts, long EndPtsExclusive)> RunsOf(IReadOnlyList<bool> mask)
    {
        ArgumentNullException.ThrowIfNull(mask);
        if (mask.Count != Count) throw new ArgumentException("マスクの長さがセグメント数と一致しません", nameof(mask));

        var runs = new List<(long, long)>();
        var index = 0;
        while (index < mask.Count)
        {
            if (!mask[index])
            {
                index++;
                continue;
            }

            var start = index;
            while (index < mask.Count && mask[index]) index++;
            runs.Add((StartPts(start), EndPtsExclusive(index - 1)));
        }

        return runs;
    }

    /// <summary>セグメント <paramref name="index"/> の長さ（tick）。</summary>
    public long LengthTicks(int index) => EndPtsExclusive(index) - StartPts(index);

    /// <summary>点列の張り（tick）。最後の点 − 最初の点。</summary>
    public long SpanTicks => _points[^1] - _points[0];
}
