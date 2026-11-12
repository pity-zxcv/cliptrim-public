namespace ClipTrim.Core.Learning.Models;

/// <summary>
/// 過去クリップの形の統計（docs/auto-cut-learning-plan.md §5.2・§5.4）。
/// 復号の後処理（最短長・本数上限）と、理由文の生成に使う。
/// </summary>
/// <remarks>
/// 記録が無いときは安全側（短すぎるクリップを捨てない・本数を絞らない）へ倒す。
/// 「まだ分からないから何もしない」が既定で、勝手に切り捨てない。
/// </remarks>
public sealed record ClipShapeStatistics(
    IReadOnlyList<double> ClipLengthsSeconds,
    IReadOnlyList<int> ClipCountsPerRecording)
{
    /// <summary>最短長の分位（計画書 §5.4 の 5 パーセンタイル）。</summary>
    public const double MinimumLengthQuantile = 0.05;

    /// <summary>最短長の下限（秒）。1 セグメントを下回らないようにする。</summary>
    public const double MinimumLengthFloorSeconds = 0.0;

    /// <summary>記録が無いときの値。</summary>
    public static ClipShapeStatistics Empty { get; } = new(Array.Empty<double>(), Array.Empty<int>());

    /// <summary>過去クリップ長の 5 パーセンタイル（秒）。記録が無ければ 0。</summary>
    public double MinimumClipLengthSeconds => Quantile(ClipLengthsSeconds, MinimumLengthQuantile);

    /// <summary>1 録画あたりの最大クリップ数。記録が無ければ 0（上限なしとして扱う）。</summary>
    public int MaximumClipCount => ClipCountsPerRecording.Count == 0 ? 0 : ClipCountsPerRecording.Max();

    /// <summary>1 録画あたりのクリップ数の中央値。理由文用。</summary>
    public double MedianClipCount => ClipCountsPerRecording.Count == 0 ? 0 : RobustScale.Median(ClipCountsPerRecording.Select(value => (double)value).ToArray());

    /// <summary>クリップ長の中央値（秒）。</summary>
    public double MedianClipLengthSeconds => Quantile(ClipLengthsSeconds, 0.5);

    public bool IsEmpty => ClipLengthsSeconds.Count == 0 && ClipCountsPerRecording.Count == 0;

    /// <summary>分位（0〜1）。空なら 0。</summary>
    public static double Quantile(IReadOnlyList<double> values, double quantile)
    {
        ArgumentNullException.ThrowIfNull(values);
        if (values.Count == 0) return 0;
        if (values.Count == 1) return values[0];

        var sorted = values.ToArray();
        Array.Sort(sorted);
        var position = Math.Clamp(quantile, 0, 1) * (sorted.Length - 1);
        var lower = (int)Math.Floor(position);
        var upper = Math.Min(lower + 1, sorted.Length - 1);
        var fraction = position - lower;
        return sorted[lower] + ((sorted[upper] - sorted[lower]) * fraction);
    }
}