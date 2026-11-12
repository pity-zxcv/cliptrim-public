namespace ClipTrim.Core.Learning;

/// <summary>
/// 録画内正規化に使う頑健統計（docs/auto-cut-learning-plan.md §5.1）。
/// </summary>
/// <remarks>
/// <para>
/// 音量・ビットレートは録画ごとに水準が違う（マイクのゲイン、OBS の設定、ゲームごとの画質）。
/// 生の値をそのまま学習すると「録画の違い」を覚えてしまい、別の録画で当たらない。
/// 中央値と MAD による頑健 z 値と、録画内順位へ変換して水準差を吸収する。
/// </para>
/// <para>
/// すべて決定的に計算する（同じ入力なら同じ出力）。並べ替えは値の昇順・同値は元の順序を保つ。
/// </para>
/// </remarks>
public static class RobustScale
{
    /// <summary>MAD を標準偏差へ換算する係数（正規分布のとき 1.4826）。</summary>
    public const double MadToSigma = 1.4826;

    /// <summary>z 値の上限。外れ値1個で列全体が潰れるのを防ぐ。</summary>
    public const double MaximumZ = 8.0;

    /// <summary>MAD がこれ未満なら「ばらつきが無い」とみなし、標準偏差で代用する。</summary>
    private const double MinimumSpread = 1e-9;

    /// <summary>中央値。空なら 0。</summary>
    public static double Median(IReadOnlyList<double> values)
    {
        ArgumentNullException.ThrowIfNull(values);
        if (values.Count == 0) return 0;

        var sorted = values.ToArray();
        Array.Sort(sorted);
        var middle = sorted.Length / 2;
        return sorted.Length % 2 == 1 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
    }

    /// <summary>中央値絶対偏差（MAD）。</summary>
    public static double Mad(IReadOnlyList<double> values)
    {
        ArgumentNullException.ThrowIfNull(values);
        if (values.Count == 0) return 0;

        var median = Median(values);
        var deviations = new double[values.Count];
        for (var i = 0; i < values.Count; i++) deviations[i] = Math.Abs(values[i] - median);
        return Median(deviations);
    }

    /// <summary>
    /// 頑健 z 値へ変換する。中央値 0・スケール 1 が基準。<see cref="MaximumZ"/> で頭打ちにする。
    /// </summary>
    /// <remarks>
    /// ばらつき（MAD）が 0 の信号——一定値、または大多数が同じ値——では割り算をしない。
    /// その場合は標準偏差で代用し、それも 0 なら全部 0（情報なし）を返す。
    /// </remarks>
    public static double[] Normalize(IReadOnlyList<double> values)
    {
        ArgumentNullException.ThrowIfNull(values);

        var count = values.Count;
        var result = new double[count];
        if (count == 0) return result;

        var median = Median(values);
        var scale = RobustScale.Mad(values) * MadToSigma;
        if (!(scale > MinimumSpread)) scale = StandardDeviation(values, median);
        if (!(scale > MinimumSpread)) return result;   // 全部同じ値。0 で埋める。

        for (var i = 0; i < count; i++)
        {
            var z = (values[i] - median) / scale;
            if (double.IsNaN(z) || double.IsInfinity(z)) z = 0;
            result[i] = Math.Clamp(z, -MaximumZ, MaximumZ);
        }

        return result;
    }

    /// <summary>
    /// 録画内順位を 0〜1 へ写す（同値は平均順位）。セグメントが 1 個なら 0.5。
    /// </summary>
    public static double[] Ranks(IReadOnlyList<double> values)
    {
        ArgumentNullException.ThrowIfNull(values);

        var count = values.Count;
        var result = new double[count];
        if (count == 0) return result;
        if (count == 1) return result;   // 1 個だけなら 0（情報なし）

        var order = new int[count];
        for (var i = 0; i < count; i++) order[i] = i;
        var sorted = values.ToArray();
        Array.Sort(sorted, order);   // 同値は元の添字順（決定的）

        var index = 0;
        while (index < count)
        {
            var groupEnd = index;
            while (groupEnd + 1 < count && sorted[groupEnd + 1] == sorted[index]) groupEnd++;

            var averageRank = (index + groupEnd) / 2.0;
            for (var i = index; i <= groupEnd; i++) result[order[i]] = averageRank / (count - 1);

            index = groupEnd + 1;
        }

        return result;
    }

    private static double StandardDeviation(IReadOnlyList<double> values, double center)
    {
        var sum = 0.0;
        for (var i = 0; i < values.Count; i++)
        {
            var delta = values[i] - center;
            sum += delta * delta;
        }

        return Math.Sqrt(sum / values.Count);
    }
}
