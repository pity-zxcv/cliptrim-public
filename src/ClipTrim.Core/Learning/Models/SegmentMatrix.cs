namespace ClipTrim.Core.Learning.Models;

/// <summary>
/// 学習・推論に渡す密な入力。セグメント 1 行 × (特徴量 ＋ 層 A の対数オッズ 1 列)。
/// </summary>
/// <remarks>
/// <para>
/// 層 A の対数オッズは録画ごとの <see cref="PositionPrior"/> から作るので、
/// <see cref="RecordingFeatures"/> には含めない。両方を 1 つの行列にまとめてから学習器へ渡す。
/// 列の末尾が必ず層 A の対数オッズで、その手前までが 5.1 の特徴量。
/// </para>
/// <para>
/// 学習器はこの型だけを見る。特徴量の列の意味を変えたら <see cref="FeatureSchemaVersion"/> が変わり、
/// 古いモデルは使われない。
/// </para>
/// </remarks>
public sealed class SegmentMatrix
{
    private readonly double[][] _rows;

    private SegmentMatrix(RecordingFeatures features, double[] priorLogOdds, double[][] rows)
    {
        Features = features;
        PriorLogOdds = priorLogOdds;
        _rows = rows;
    }

    /// <summary>元の特徴量。</summary>
    public RecordingFeatures Features { get; }

    /// <summary>層 A の対数オッズ（<see cref="RowCount"/> と同じ長さ）。</summary>
    public IReadOnlyList<double> PriorLogOdds { get; }

    /// <summary>行数（セグメント数）。</summary>
    public int RowCount => _rows.Length;

    /// <summary>列数（特徴量 ＋ 1）。</summary>
    public int ColumnCount => FeatureBuilder.FeatureCount + 1;

    /// <summary>この行列の特徴量定義の版。</summary>
    public int FeatureSchemaVersion => FeatureBuilder.FeatureSetVersion;

    /// <summary><paramref name="row"/> 行目の値（変更してはいけない）。</summary>
    public IReadOnlyList<double> this[int row] => _rows[row];

    /// <summary>
    /// 特徴量と層 A の対数オッズから行列を作る。<paramref name="priorLogOdds"/> が短ければ 0 で埋める。
    /// </summary>
    public static SegmentMatrix Create(RecordingFeatures features, IReadOnlyList<double>? priorLogOdds)
    {
        ArgumentNullException.ThrowIfNull(features);

        var rowCount = features.SegmentCount;
        var columnCount = FeatureBuilder.FeatureCount + 1;
        var rows = new double[rowCount][];
        var prior = new double[rowCount];

        for (var row = 0; row < rowCount; row++)
        {
            var values = new double[columnCount];
            var source = features[row];
            for (var column = 0; column < source.Count; column++) values[column] = source[column];

            var logOdds = priorLogOdds is not null && row < priorLogOdds.Count ? priorLogOdds[row] : 0;
            if (double.IsNaN(logOdds) || double.IsInfinity(logOdds)) logOdds = 0;

            prior[row] = logOdds;
            values[^1] = logOdds;
            rows[row] = values;
        }

        return new SegmentMatrix(features, prior, rows);
    }
}
