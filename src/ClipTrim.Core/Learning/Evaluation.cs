namespace ClipTrim.Core.Learning;

/// <summary>評価の指標（docs/auto-cut-learning-plan.md §5.6）。すべて録画単位で計算する。</summary>
/// <param name="ClipRecall">クリップ再現率。正解クリップのうち IoU ≥ 0.5 の提案があった割合。<b>最重要</b>。</param>
/// <param name="ClipPrecision">クリップ適合率。提案のうち IoU ≥ 0.5 の正解があった割合。</param>
/// <param name="SecondCoverage">秒の被覆率。正解の秒数のうち提案に含まれた割合。</param>
/// <param name="BoundaryErrorMedianSegments">対応したクリップの開始・終了のずれ（セグメント数）の中央値（全録画で併合）。</param>
/// <param name="UnchangedRate">無修正率。提案がそのまま最終結果になった録画の割合。</param>
/// <param name="RecordingCount">評価に使った録画の数。</param>
/// <param name="TruePositive">IoU ≥ 0.5 で対応した正解クリップの数。</param>
/// <param name="FalseNegative">対応する提案が無かった正解クリップの数。</param>
/// <param name="FalsePositive">対応する正解が無かった提案の数。</param>
/// <param name="F2">クリップ単位の F2（再現率重視。β=2）。</param>
public sealed record EvaluationMetrics(
    double ClipRecall,
    double ClipPrecision,
    double SecondCoverage,
    double BoundaryErrorMedianSegments,
    double UnchangedRate,
    int RecordingCount,
    int TruePositive,
    int FalseNegative,
    int FalsePositive,
    double F2)
{
    /// <summary>提案も正解も無いときの値。</summary>
    public static EvaluationMetrics Empty { get; } = new(0, 0, 0, 0, 0, 0, 0, 0, 0, 0);

    /// <summary>正解クリップの数。</summary>
    public int ActualCount => TruePositive + FalseNegative;

    /// <summary>提案の数。</summary>
    public int PredictedCount => TruePositive + FalsePositive;

    /// <summary>クリップ単位の F（β=2）。再現率を 4 倍重く見る。</summary>
    public static double F2Score(double precision, double recall)
    {
        if (precision <= 0 || recall <= 0) return 0;
        const double betaSquared = 4.0;   // β = 2
        return (1 + betaSquared) * precision * recall / (betaSquared * precision + recall);
    }

    /// <summary>対応付けたときの境界のずれ（セグメント数）。端点が安全境界の上に無ければ <see cref="int.MaxValue"/>。</summary>
    public static int BoundaryError(SegmentGrid grid, LearningRange actual, DecodedRange predicted)
    {
        ArgumentNullException.ThrowIfNull(grid);

        var actualStart = grid.PointIndex(actual.StartPts);
        var actualEnd = grid.PointIndex(actual.EndPts);
        var predictedStart = grid.PointIndex(predicted.StartPts);
        var predictedEnd = grid.PointIndex(predicted.EndPtsExclusive);
        if (actualStart < 0 || actualEnd < 0 || predictedStart < 0 || predictedEnd < 0) return int.MaxValue;

        return Math.Max(Math.Abs(actualStart - predictedStart), Math.Abs(actualEnd - predictedEnd));
    }

    /// <summary>1 録画分の評価から指標を作る（<see cref="EvaluationAccumulator"/> の薄い包み）。</summary>
    public static EvaluationMetrics FromRecording(
        SegmentGrid grid,
        IReadOnlyList<LearningRange> actual,
        IReadOnlyList<DecodedRange> predicted)
    {
        var accumulator = new EvaluationAccumulator();
        accumulator.Add(grid, actual, predicted);
        return accumulator.ToMetrics();
    }
}

/// <summary>1 録画の予測と正解の対応付け結果。</summary>
/// <param name="Actual">正解の範囲。</param>
/// <param name="Predicted">予測した範囲。</param>
/// <param name="Matched">IoU ≥ 0.5 で対応した組。</param>
/// <param name="Missed">対応する予測が無かった正解。</param>
/// <param name="Extra">対応する正解が無かった予測。</param>
public sealed record RecordingComparison(
    IReadOnlyList<LearningRange> Actual,
    IReadOnlyList<DecodedRange> Predicted,
    IReadOnlyList<(LearningRange Actual, DecodedRange Predicted)> Matched,
    IReadOnlyList<LearningRange> Missed,
    IReadOnlyList<DecodedRange> Extra);

/// <summary>
/// 複数録画の指標を正しく併合する集計器（docs/auto-cut-learning-plan.md §5.6）。
/// </summary>
/// <remarks>
/// 中央値は足し算できないので、録画ごとの指標を平均せず<b>境界誤差を全部溜めてから中央値を出す</b>。
/// 秒の被覆率も録画ごとの割合の平均ではなく、秒数の合計どうしで割る。
/// これを間違えると、短い録画と長い録画が同じ重みになり、自動化レベルの判定がぶれる。
/// </remarks>
public sealed class EvaluationAccumulator
{
    private readonly List<double> _boundaryErrors = new();
    private int _truePositive;
    private int _falseNegative;
    private int _falsePositive;
    private int _recordings;
    private int _unchangedRecordings;
    private long _actualTicks;
    private long _coveredTicks;

    /// <summary>評価した録画の数。</summary>
    public int RecordingCount => _recordings;

    /// <summary>1 録画分を足す。</summary>
    public void Add(SegmentGrid grid, IReadOnlyList<LearningRange> actual, IReadOnlyList<DecodedRange> predicted)
    {
        ArgumentNullException.ThrowIfNull(grid);
        ArgumentNullException.ThrowIfNull(actual);
        ArgumentNullException.ThrowIfNull(predicted);

        var comparison = Evaluation.Compare(grid, actual, predicted);
        _truePositive += comparison.Matched.Count;
        _falseNegative += comparison.Missed.Count;
        _falsePositive += comparison.Extra.Count;
        _recordings++;

        _actualTicks += Evaluation.UnionTicks(actual.Select(range => (range.StartPts, range.EndPts)));
        _coveredTicks += Evaluation.CoveredTicks(actual, predicted);

        foreach (var (actualRange, predictedRange) in comparison.Matched)
        {
            var error = EvaluationMetrics.BoundaryError(grid, actualRange, predictedRange);
            if (error != int.MaxValue) _boundaryErrors.Add(error);
        }

        if (Evaluation.UnchangedRate(actual, predicted) > 0) _unchangedRecordings++;
    }

    /// <summary>1 録画分を足す（結果は捨てる）。</summary>
    public void Add(SegmentGrid grid, IReadOnlyList<LearningRange> actual, IReadOnlyList<DecodedRange> predicted, out RecordingComparison comparison)
    {
        ArgumentNullException.ThrowIfNull(grid);

        comparison = Evaluation.Compare(grid, actual, predicted);
        _truePositive += comparison.Matched.Count;
        _falseNegative += comparison.Missed.Count;
        _falsePositive += comparison.Extra.Count;
        _recordings++;
        _actualTicks += Evaluation.UnionTicks(actual.Select(range => (range.StartPts, range.EndPts)));
        _coveredTicks += Evaluation.CoveredTicks(actual, predicted);
        foreach (var (actualRange, predictedRange) in comparison.Matched)
        {
            var error = EvaluationMetrics.BoundaryError(grid, actualRange, predictedRange);
            if (error != int.MaxValue) _boundaryErrors.Add(error);
        }

        if (Evaluation.UnchangedRate(actual, predicted) > 0) _unchangedRecordings++;
    }

    /// <summary>集計した指標を返す。</summary>
    public EvaluationMetrics ToMetrics()
    {
        var clipCount = _truePositive + _falseNegative;
        var proposalCount = _truePositive + _falsePositive;
        var recall = clipCount > 0 ? (double)_truePositive / clipCount : 0;
        var precision = proposalCount > 0 ? (double)_truePositive / proposalCount : 0;
        var coverage = _actualTicks > 0 ? (double)_coveredTicks / _actualTicks : 0;

        var boundaryMedian = _boundaryErrors.Count > 0
            ? Models.ClipShapeStatistics.Quantile(_boundaryErrors, 0.5)
            : 0;

        return new EvaluationMetrics(
            recall,
            precision,
            coverage,
            boundaryMedian,
            _recordings > 0 ? (double)_unchangedRecordings / _recordings : 0,
            _recordings,
            _truePositive,
            _falseNegative,
            _falsePositive,
            EvaluationMetrics.F2Score(precision, recall));
    }
}

/// <summary>
/// 録画単位の交差検証と指標（docs/auto-cut-learning-plan.md §5.6）。
/// </summary>
/// <remarks>
/// <para>
/// <b>分割は必ず録画単位</b>（leave-one-recording-out。同一 SHA の重複は同じ側）。
/// セグメント単位で混ぜると、同じ録画の似た区間が学習側と評価側に分かれて成績が実力より高く出る。
/// </para>
/// <para>
/// 比較対象として「層 A のみ」「前回と同じ末尾オフセットを複写」の 2 つの素朴な基準を必ず同時に計算する。
/// 層 B がこれを上回らない限り層 B を使わない（計画書 §5.6）。
/// </para>
/// </remarks>
public static class Evaluation
{
    /// <summary>対応付けのしきい値（計画書 §5.6）。</summary>
    public const double MatchIoU = 0.5;

    /// <summary>予測と正解を IoU で対応付ける（1 対 1・IoU の大きい順に確定）。</summary>
    public static RecordingComparison Compare(
        SegmentGrid grid,
        IReadOnlyList<LearningRange> actual,
        IReadOnlyList<DecodedRange> predicted)
    {
        ArgumentNullException.ThrowIfNull(grid);
        ArgumentNullException.ThrowIfNull(actual);
        ArgumentNullException.ThrowIfNull(predicted);

        var pairs = new List<(int ActualIndex, int PredictedIndex, double IoU)>();
        for (var a = 0; a < actual.Count; a++)
        {
            for (var p = 0; p < predicted.Count; p++)
            {
                var iou = LearningRange.IoU(
                    actual[a],
                    new LearningRange(predicted[p].StartPts, predicted[p].EndPtsExclusive));
                if (iou >= MatchIoU) pairs.Add((a, p, iou));
            }
        }

        // IoU の大きい順。同点は添字順（決定的）。
        pairs.Sort((left, right) =>
        {
            var byIoU = right.IoU.CompareTo(left.IoU);
            if (byIoU != 0) return byIoU;
            var byActual = left.ActualIndex.CompareTo(right.ActualIndex);
            return byActual != 0 ? byActual : left.PredictedIndex.CompareTo(right.PredictedIndex);
        });

        var usedActual = new bool[actual.Count];
        var usedPredicted = new bool[predicted.Count];
        var matched = new List<(LearningRange, DecodedRange)>();
        foreach (var (actualIndex, predictedIndex, _) in pairs)
        {
            if (usedActual[actualIndex] || usedPredicted[predictedIndex]) continue;
            usedActual[actualIndex] = true;
            usedPredicted[predictedIndex] = true;
            matched.Add((actual[actualIndex], predicted[predictedIndex]));
        }

        var missed = new List<LearningRange>();
        for (var i = 0; i < actual.Count; i++)
        {
            if (!usedActual[i]) missed.Add(actual[i]);
        }

        var extra = new List<DecodedRange>();
        for (var i = 0; i < predicted.Count; i++)
        {
            if (!usedPredicted[i]) extra.Add(predicted[i]);
        }

        return new RecordingComparison(actual, predicted, matched, missed, extra);
    }

    /// <summary>1 録画分の指標。</summary>
    public static EvaluationMetrics Evaluate(SegmentGrid grid, IReadOnlyList<LearningRange> actual, IReadOnlyList<DecodedRange> predicted) =>
        EvaluationMetrics.FromRecording(grid, actual, predicted);

    /// <summary>
    /// 素朴な基準「前回と同じ末尾オフセットを複写」の範囲。
    /// 直前の録画のクリップを、末尾からのオフセットと長さを保ったまま対象の録画へ写す。
    /// </summary>
    /// <param name="source">写す元の録画（直前に保存した録画）。</param>
    /// <param name="target">写す先の録画。</param>
    public static IReadOnlyList<DecodedRange> CopyEndOffsets(PreparedRecording source, PreparedRecording target)
    {
        ArgumentNullException.ThrowIfNull(source);
        ArgumentNullException.ThrowIfNull(target);

        var result = new List<DecodedRange>();
        var sourceGrid = source.Signals.Grid;
        var targetGrid = target.Signals.Grid;
        if (sourceGrid.Count == 0 || targetGrid.Count == 0) return result;

        var sourceSeconds = SecondsPerTick(source.Signals);
        var targetSeconds = SecondsPerTick(target.Signals);
        if (!(sourceSeconds > 0) || !(targetSeconds > 0)) return result;

        var sourceEnd = sourceGrid.EndPtsExclusive(sourceGrid.Count - 1);
        var targetEnd = targetGrid.EndPtsExclusive(targetGrid.Count - 1);

        foreach (var range in source.Example.KeptRanges)
        {
            var startOffsetFromEnd = (sourceEnd - range.EndPts) * sourceSeconds;
            var endOffsetFromEnd = (sourceEnd - range.StartPts) * sourceSeconds;

            var startSeconds = (targetEnd * targetSeconds) - startOffsetFromEnd;
            var endSeconds = (targetEnd * targetSeconds) - endOffsetFromEnd;

            var startPts = targetGrid.StartPts(Math.Clamp(targetGrid.IndexContaining((long)(startSeconds / targetSeconds)), 0, targetGrid.Count - 1));
            var endSegment = Math.Clamp(targetGrid.IndexContaining((long)(endSeconds / targetSeconds)), 0, targetGrid.Count - 1);
            var endPts = targetGrid.EndPtsExclusive(endSegment);
            if (endPts <= startPts) continue;

            result.Add(new DecodedRange(startPts, endPts, 0.5));
        }

        return result;
    }

    /// <summary>区間の和集合の長さ（tick）。</summary>
    public static long UnionTicks(IEnumerable<(long Start, long End)> ranges)
    {
        ArgumentNullException.ThrowIfNull(ranges);

        var sorted = ranges.Where(range => range.End > range.Start).OrderBy(range => range.Start).ToList();
        var total = 0L;
        var index = 0;
        while (index < sorted.Count)
        {
            var start = sorted[index].Start;
            var end = sorted[index].End;
            index++;
            while (index < sorted.Count && sorted[index].Start <= end)
            {
                end = Math.Max(end, sorted[index].End);
                index++;
            }

            total += end - start;
        }

        return total;
    }

    /// <summary>正解の秒数のうち予測に含まれた長さ（tick）。</summary>
    public static long CoveredTicks(IReadOnlyList<LearningRange> actual, IReadOnlyList<DecodedRange> predicted)
    {
        ArgumentNullException.ThrowIfNull(actual);
        ArgumentNullException.ThrowIfNull(predicted);

        var union = new List<(long Start, long End)>(predicted.Count);
        foreach (var range in predicted) union.Add((range.StartPts, range.EndPtsExclusive));
        var merged = UnionRanges(union);

        var covered = 0L;
        foreach (var range in actual)
        {
            var from = range.StartPts;
            var to = range.EndPts;
            foreach (var (start, end) in merged)
            {
                if (end <= from) continue;
                if (start >= to) break;
                covered += Math.Min(to, end) - Math.Max(from, start);
            }
        }

        return covered;
    }

    /// <summary>無修正率: 提案がそのまま正解と一致した録画か（1 か 0）。</summary>
    public static double UnchangedRate(IReadOnlyList<LearningRange> actual, IReadOnlyList<DecodedRange> predicted)
    {
        ArgumentNullException.ThrowIfNull(actual);
        ArgumentNullException.ThrowIfNull(predicted);

        if (actual.Count != predicted.Count) return 0;
        for (var i = 0; i < actual.Count; i++)
        {
            var iou = LearningRange.IoU(actual[i], new LearningRange(predicted[i].StartPts, predicted[i].EndPtsExclusive));
            if (iou < 0.98) return 0;
        }

        return actual.Count > 0 ? 1 : 0;
    }

    /// <summary>録画単位の fold を作る。同一 SHA-256 の重複は必ず同じ fold に入れる。</summary>
    public static IReadOnlyList<IReadOnlyList<int>> LeaveOneRecordingOut(IReadOnlyList<LearningExample> examples)
    {
        ArgumentNullException.ThrowIfNull(examples);

        // 同じ録画（同一 SHA）は同じ側に置く。重複した録画が学習側と評価側に分かれると漏洩になる。
        var groups = new Dictionary<string, List<int>>(StringComparer.Ordinal);
        var order = new List<string>(examples.Count);
        for (var i = 0; i < examples.Count; i++)
        {
            var key = examples[i].SourceSha256 ?? string.Empty;
            if (!groups.TryGetValue(key, out var indices))
            {
                indices = new List<int>();
                groups[key] = indices;
                order.Add(key);
            }

            indices.Add(i);
        }

        var folds = new List<IReadOnlyList<int>>(order.Count);
        foreach (var key in order) folds.Add(groups[key]);
        return folds;
    }

    private static List<(long Start, long End)> UnionRanges(List<(long Start, long End)> ranges)
    {
        var sorted = ranges.Where(range => range.End > range.Start).OrderBy(range => range.Start).ToList();
        var merged = new List<(long Start, long End)>(sorted.Count);
        foreach (var range in sorted)
        {
            if (merged.Count > 0 && range.Start <= merged[^1].End)
            {
                merged[^1] = (merged[^1].Start, Math.Max(merged[^1].End, range.End));
                continue;
            }

            merged.Add(range);
        }

        return merged;
    }

    private static double SecondsPerTick(BaseSignals signals)
    {
        var numerator = signals.Header.VideoTimeBaseNumerator > 0 ? signals.Header.VideoTimeBaseNumerator : 1;
        var denominator = signals.Header.VideoTimeBaseDenominator > 0 ? signals.Header.VideoTimeBaseDenominator : 1;
        return (double)numerator / denominator;
    }
}
