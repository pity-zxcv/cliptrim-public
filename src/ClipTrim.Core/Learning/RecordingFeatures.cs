namespace ClipTrim.Core.Learning;

/// <summary>
/// 1 録画分のセグメントごとの特徴ベクトル（docs/auto-cut-learning-plan.md §5.1）。
/// </summary>
/// <remarks>
/// <para>
/// 行がセグメント、列が特徴量。<see cref="FeatureNames"/> の並びが列の意味を持ち、
/// 学習済みモデルの係数・木の分割と 1:1 で対応する。列を足す・並べ替える・意味を変えるときは
/// <see cref="BaseSignals.FeatureSchemaVersion"/> を上げ、古いモデルを捨てること。
/// </para>
/// <para>
/// 値はすべて有限（NaN・無限大を作らない）。壊れた入力は 0 として扱う。学習と推論で
/// 同じ値になることが決定性の前提なので、録画内正規化も含めてこの型を作る時点で確定させる。
/// </para>
/// <para>
/// 禁止特徴（再生位置・希望位置・セッションの拡大率など、推論時に存在しないもの）は入れない（計画書 §5.1）。
/// 入力は <see cref="BaseSignals"/> と <see cref="SegmentGrid"/> だけで、どちらも索引から作れる。
/// </para>
/// </remarks>
public sealed class RecordingFeatures
{
    private readonly float[][] _rows;

    internal RecordingFeatures(RecordingFeatureContext context, float[][] rows)
    {
        Context = context;
        _rows = rows;
    }

    /// <summary>この特徴量を作った録画の文脈（正規化の材料と窓の値を保持する）。</summary>
    public RecordingFeatureContext Context { get; }

    /// <summary>列の名前（<see cref="FeatureBuilder.FeatureNames"/> と同じ並び）。</summary>
    public static IReadOnlyList<string> Names => FeatureBuilder.FeatureNames;

    /// <summary>セグメント数（= 行数）。</summary>
    public int SegmentCount => _rows.Length;

    /// <summary>1 行の次元。</summary>
    public int FeatureCount => FeatureBuilder.FeatureCount;

    /// <summary>セグメント <paramref name="segment"/> の特徴ベクトル。変更してはいけない。</summary>
    public IReadOnlyList<float> this[int segment] => _rows[segment];

    /// <summary>全行（読み取り専用のビュー）。</summary>
    public IReadOnlyList<IReadOnlyList<float>> Rows => _rows;

    /// <summary>セグメント <paramref name="segment"/> の <paramref name="featureIndex"/> 番目の値。</summary>
    public float Value(int segment, int featureIndex) => _rows[segment][featureIndex];

    /// <summary>
    /// 列を足した複製を返す（層 A の対数オッズの追加に使う）。
    /// 学習器は <see cref="Models.SegmentMatrix"/> を使うので、通常は不要。
    /// </summary>
    public RecordingFeatures WithExtraColumn(IReadOnlyList<double> column)
    {
        ArgumentNullException.ThrowIfNull(column);

        var rowCount = _rows.Length;
        var width = FeatureCount + 1;
        var rows = new float[rowCount][];
        for (var i = 0; i < rowCount; i++)
        {
            var row = new float[width];
            Array.Copy(_rows[i], row, _rows[i].Length);
            row[^1] = i < column.Count ? (float)column[i] : 0;
            rows[i] = row;
        }

        return new RecordingFeatures(Context, rows);
    }

    /// <summary>列名から列番号を引く。無ければ -1。</summary>
    public static int IndexOf(string name)
    {
        var names = FeatureBuilder.FeatureNames;
        for (var i = 0; i < names.Count; i++)
        {
            if (string.Equals(names[i], name, StringComparison.Ordinal)) return i;
        }

        return -1;
    }
}
