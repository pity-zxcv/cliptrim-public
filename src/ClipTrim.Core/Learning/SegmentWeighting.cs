namespace ClipTrim.Core.Learning;

/// <summary>セグメントごとの学習重み（docs/auto-cut-learning-plan.md §5.3）。</summary>
public sealed record SegmentWeighting(
    double RecordingWeightTotal,
    double NewnessHalfLifeRecordings,
    double ClassBalanceTarget)
{
    /// <summary>既定: 録画 1 本の合計重み 1・新しさの半減期 30 本・クラス重みで多数派と釣り合わせる。</summary>
    public static SegmentWeighting Default { get; } = new(1.0, 30.0, 0.5);

    /// <summary>
    /// 録画ごとのセグメント重みを作る。
    /// </summary>
    /// <param name="labels">録画ごとのセグメントラベル。</param>
    /// <param name="recordingIndex">新しい順の並び（古い録画を含む）での、その録画の新しい順位（0 が最新）。</param>
    /// <param name="totalRecordings">学習に使う録画の総数。</param>
    /// <remarks>
    /// 重み = (1 / その録画のセグメント数) × 新しさ × クラス重み。
    /// ① 録画 1 本の合計が常に 1 なので、長い録画が短い録画を支配しない。
    /// ② 新しさは半減期 <see cref="NewnessHalfLifeRecordings"/> 本。
    /// ③ クラス重みは「残す／捨てる」が釣り合うように掛ける（残す側が少数派でも学習が潰れない）。
    /// </remarks>
    public double[] Build(IReadOnlyList<bool[]> labels, int recordingIndex, int totalRecordings)
    {
        ArgumentNullException.ThrowIfNull(labels);

        var count = labels[recordingIndex].Length;
        var result = new double[count];
        if (count == 0) return result;

        var positives = 0;
        var negatives = 0;
        foreach (var label in labels[recordingIndex])
        {
            if (label) positives++;
            else negatives++;
        }

        var positiveShare = positives + negatives > 0 ? (double)positives / (positives + negatives) : 0.5;

        // クラス重み: 残す側の合計が target / 捨てる側が 1 - target になるようにする。
        var target = Math.Clamp(ClassBalanceTarget, 0.01, 0.99);
        var positiveClassWeight = positives > 0 ? target / positiveShare : 0;
        var negativeClassWeight = negatives > 0 ? (1 - target) / (1 - positiveShare) : 0;

        var newness = NewnessWeight(recordingIndex, totalRecordings);
        var normalizer = (RecordingWeightTotal / count) * newness;

        for (var i = 0; i < count; i++)
        {
            result[i] = normalizer * (labels[recordingIndex][i] ? positiveClassWeight : negativeClassWeight);
        }

        return result;
    }

    /// <summary>新しさの重み（半減期 <see cref="NewnessHalfLifeRecordings"/> 本）。</summary>
    public double NewnessWeight(int recordingIndex, int totalRecordings)
    {
        if (!(NewnessHalfLifeRecordings > 0) || totalRecordings <= 1) return 1;
        // recordingIndex は「新しい順の順位（0 = 最新）」を受ける。古いほど小さくする。
        var ageInRecordings = Math.Max(recordingIndex, 0);
        return Math.Pow(0.5, ageInRecordings / NewnessHalfLifeRecordings);
    }
}
