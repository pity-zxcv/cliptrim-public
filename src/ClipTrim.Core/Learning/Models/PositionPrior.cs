namespace ClipTrim.Core.Learning.Models;

/// <summary>層 A（位置の癖）の基準にする端。</summary>
public enum PositionAnchor
{
    /// <summary>録画の末尾から測る（リプレイバッファーの典型。既定）。</summary>
    FromEnd = 0,

    /// <summary>録画の先頭から測る。</summary>
    FromStart = 1,
}

/// <summary>
/// 層 A: 「いつも同じ位置を残す」癖だけを使う予測器（docs/auto-cut-learning-plan.md §5.2）。
/// </summary>
/// <remarks>
/// <para>
/// 3〜5 本の時点で信頼できるのは位置の癖だけ（計画書 §1）。そのため層 A は特徴量も信号も使わず、
/// 「録画の端から何秒のところを残したか」だけを見る。過去の全セグメントについて
/// 「端からの秒が同じ帯（2 秒刻み）に入ったセグメントのうち、残された割合」を事前確率にする。
/// </para>
/// <para>
/// 帯は 2 秒刻みで、加法平滑化（<see cref="Smoothing"/>）を入れる。平滑化が無いと
/// 見たことの無い帯の確率が 0 になり、1 セグメントも残せなくなる。
/// </para>
/// <para>
/// 末尾基準と先頭基準の両方を作り、検証成績の良い方を <see cref="PreferredAnchor"/> に持つ。
/// 学習例が <see cref="MinimumExamples"/> 本未満なら <see cref="IsInsufficient"/> を立て、
/// 呼び出し側は層 A を使わない判断をする。
/// </para>
/// <para>
/// <see cref="Reasons"/> は人に説明できる文（「いつもの位置: 終わりの 35 秒前 〜 5 秒前」）を返す。
/// 提案の根拠表示と学習パネルでそのまま使う。
/// </para>
/// </remarks>
public sealed class PositionPrior
{
    /// <summary>層 A を使うのに必要な学習例の下限。</summary>
    public const int MinimumExamples = 3;

    /// <summary>帯の幅（秒）。</summary>
    public const double BandSeconds = 2.0;

    /// <summary>平滑化の強さ（その帯の全セグメント数に加える仮想カウント）。</summary>
    public const double Smoothing = 8.0;

    /// <summary>確率の下限・上限（0 と 1 に張り付かせない）。</summary>
    public const double MinimumProbability = 0.01;

    private readonly double[] _fromEndKeep;
    private readonly double[] _fromEndTotal;
    private readonly double[] _fromStartKeep;
    private readonly double[] _fromStartTotal;
    private readonly IReadOnlyList<double> _startOffsetFromEnd;
    private readonly IReadOnlyList<double> _endOffsetFromEnd;
    private readonly IReadOnlyList<double> _startOffsetFromStart;
    private readonly IReadOnlyList<double> _endOffsetFromStart;

    private PositionPrior(
        int exampleCount,
        PositionAnchor preferredAnchor,
        ClipShapeStatistics shape,
        double[] fromEndKeep,
        double[] fromEndTotal,
        double[] fromStartKeep,
        double[] fromStartTotal,
        IReadOnlyList<double> startOffsetFromEnd,
        IReadOnlyList<double> endOffsetFromEnd,
        IReadOnlyList<double> startOffsetFromStart,
        IReadOnlyList<double> endOffsetFromStart)
    {
        ExampleCount = exampleCount;
        PreferredAnchor = preferredAnchor;
        Shape = shape;
        _fromEndKeep = fromEndKeep;
        _fromEndTotal = fromEndTotal;
        _fromStartKeep = fromStartKeep;
        _fromStartTotal = fromStartTotal;
        _startOffsetFromEnd = startOffsetFromEnd;
        _endOffsetFromEnd = endOffsetFromEnd;
        _startOffsetFromStart = startOffsetFromStart;
        _endOffsetFromStart = endOffsetFromStart;
    }

    /// <summary>層 A を作った学習例の数。</summary>
    public int ExampleCount { get; }

    /// <summary>既定で使う基準（検証で選ぶまでは末尾基準）。</summary>
    public PositionAnchor PreferredAnchor { get; }

    /// <summary>過去クリップの形の統計（復号の後処理に使う）。</summary>
    public ClipShapeStatistics Shape { get; }

    /// <summary>学習不足か（<see cref="MinimumExamples"/> 未満）。</summary>
    public bool IsInsufficient => ExampleCount < MinimumExamples;

    /// <summary>何も学んでいない状態（学習例 0 本）。</summary>
    public static PositionPrior Empty { get; } = new(
        0,
        PositionAnchor.FromEnd,
        ClipShapeStatistics.Empty,
        Array.Empty<double>(),
        Array.Empty<double>(),
        Array.Empty<double>(),
        Array.Empty<double>(),
        Array.Empty<double>(),
        Array.Empty<double>(),
        Array.Empty<double>(),
        Array.Empty<double>());

    /// <summary>学習例から層 A を作る。録画ごとの秒換算は <see cref="BaseSignals.Header"/> の time_base を使う。</summary>
    /// <param name="examples">学習例（<see cref="LearningExample.IsTrainable"/> が真のものだけ使う）。</param>
    /// <param name="signals"><paramref name="examples"/> と同じ並びの基礎信号。</param>
    public static PositionPrior Train(IReadOnlyList<LearningExample> examples, IReadOnlyList<BaseSignals> signals)
    {
        ArgumentNullException.ThrowIfNull(examples);
        ArgumentNullException.ThrowIfNull(signals);

        var length = Math.Min(examples.Count, signals.Count);
        var fromEndKeep = new int[0];
        var fromEndTotal = new int[0];
        var fromStartKeep = new int[0];
        var fromStartTotal = new int[0];
        var startOffsetFromEnd = new List<double>();
        var endOffsetFromEnd = new List<double>();
        var startOffsetFromStart = new List<double>();
        var endOffsetFromStart = new List<double>();
        var clipLengths = new List<double>();
        var clipCounts = new List<int>();
        var used = 0;

        for (var index = 0; index < length; index++)
        {
            var example = examples[index];
            var signals1 = signals[index];
            var grid = signals1.Grid;
            if (grid.IsEmpty) continue;

            var secondsPerTick = SecondsPerTick(signals1.Header);
            var gridStart = grid.StartPts(0);
            var durationSeconds = (grid.EndPtsExclusive(grid.Count - 1) - gridStart) * secondsPerTick;
            if (!(durationSeconds > 0)) continue;

            var bandCount = BandCount(durationSeconds);
            EnsureSize(ref fromEndKeep, bandCount);
            EnsureSize(ref fromEndTotal, bandCount);
            EnsureSize(ref fromStartKeep, bandCount);
            EnsureSize(ref fromStartTotal, bandCount);

            var keepMask = grid.BuildKeepMask(example.KeptRanges.Select(range => (range.StartPts, range.EndPts)));

            // 分母: 全セグメントの「端からの秒」を帯に数える。
            for (var segment = 0; segment < grid.Count; segment++)
            {
                var startSeconds = (grid.StartPts(segment) - gridStart) * secondsPerTick;
                fromEndTotal[BandOf(durationSeconds - startSeconds)]++;
                fromStartTotal[BandOf(startSeconds)]++;
            }

            // 分子: 残されたセグメントだけを数える。
            for (var segment = 0; segment < grid.Count; segment++)
            {
                if (!keepMask[segment]) continue;
                var startSeconds = (grid.StartPts(segment) - gridStart) * secondsPerTick;
                fromEndKeep[BandOf(durationSeconds - startSeconds)]++;
                fromStartKeep[BandOf(startSeconds)]++;
            }

            if (!example.IsTrainable) continue;

            // 理由文用: クリップの端の分布。
            used++;
            foreach (var range in example.KeptRanges)
            {
                var start = (range.StartPts - gridStart) * secondsPerTick;
                var end = (range.EndPts - gridStart) * secondsPerTick;
                startOffsetFromEnd.Add(Math.Max(durationSeconds - start, 0));
                endOffsetFromEnd.Add(Math.Max(durationSeconds - end, 0));
                startOffsetFromStart.Add(Math.Max(start, 0));
                endOffsetFromStart.Add(Math.Max(end, 0));
                clipLengths.Add(range.LengthTicks * secondsPerTick);
            }

            clipCounts.Add(example.KeptRanges.Count);
        }

        return new PositionPrior(
            used,
            PositionAnchor.FromEnd,
            new ClipShapeStatistics(clipLengths, clipCounts),
            ToDouble(fromEndKeep),
            ToDouble(fromEndTotal),
            ToDouble(fromStartKeep),
            ToDouble(fromStartTotal),
            startOffsetFromEnd,
            endOffsetFromEnd,
            startOffsetFromStart,
            endOffsetFromStart);
    }

    /// <summary>検証で選んだ基準を差し替えた複製を返す。</summary>
    public PositionPrior WithPreferredAnchor(PositionAnchor anchor) => new(
        ExampleCount,
        anchor,
        Shape,
        _fromEndKeep,
        _fromEndTotal,
        _fromStartKeep,
        _fromStartTotal,
        _startOffsetFromEnd,
        _endOffsetFromEnd,
        _startOffsetFromStart,
        _endOffsetFromStart);

    /// <summary>この録画のセグメントごとの事前確率（0〜1）。</summary>
    /// <param name="grid">対象の録画のセグメント列。</param>
    /// <param name="secondsPerTick">映像 time_base の 1 tick の秒（<c>TimeBase.ToSeconds(1)</c>）。</param>
    /// <param name="anchor">測る端。null なら <see cref="PreferredAnchor"/>。</param>
    public double[] Scores(SegmentGrid grid, double secondsPerTick, PositionAnchor? anchor = null)
    {
        ArgumentNullException.ThrowIfNull(grid);

        var scores = new double[grid.Count];
        for (var segment = 0; segment < grid.Count; segment++)
        {
            scores[segment] = Probability(grid, segment, secondsPerTick, anchor);
        }

        return scores;
    }

    /// <summary>セグメント 1 個の事前確率。</summary>
    public double Probability(SegmentGrid grid, int segment, double secondsPerTick, PositionAnchor? anchor = null)
    {
        ArgumentNullException.ThrowIfNull(grid);

        var use = anchor ?? PreferredAnchor;
        if (grid.IsEmpty) return 0.5;

        var gridStart = grid.StartPts(0);
        var durationSeconds = (grid.EndPtsExclusive(grid.Count - 1) - gridStart) * secondsPerTick;
        if (!(durationSeconds > 0)) return 0.5;

        var startSeconds = (grid.StartPts(segment) - gridStart) * secondsPerTick;
        var fromEndSeconds = Math.Max(durationSeconds - startSeconds, 0);

        var (keep, total) = use == PositionAnchor.FromEnd
            ? (_fromEndKeep, _fromEndTotal)
            : (_fromStartKeep, _fromStartTotal);
        if (keep.Length == 0) return 0.5;

        var band = Math.Clamp(BandOf(use == PositionAnchor.FromEnd ? fromEndSeconds : startSeconds), 0, keep.Length - 1);
        var probability = (keep[band] + Smoothing * PriorMean(keep, total)) / (total[band] + Smoothing);
        return Math.Clamp(probability, MinimumProbability, 1 - MinimumProbability);
    }

    /// <summary>
    /// セグメントごとの事前確率を、層 B の入力用の対数オッズへ変換する（<see cref="Models.SegmentMatrix"/> の契約）。
    /// </summary>
    /// <remarks>
    /// 確率のまま渡すと 0〜1 に張り付いてしまい、層 B の係数が層 A を上書きできない。
    /// 学習（<c>Trainer</c>）と推論（<see cref="TrainedModel.Score"/>）で必ず同じ変換を通すこと。
    /// </remarks>
    public static double[] ToLogOdds(double[] probabilities)
    {
        ArgumentNullException.ThrowIfNull(probabilities);

        var result = new double[probabilities.Length];
        for (var i = 0; i < probabilities.Length; i++)
        {
            var probability = Math.Clamp(probabilities[i], 1e-6, 1 - 1e-6);
            result[i] = Math.Log(probability / (1 - probability));
        }

        return result;
    }

    /// <summary>層 B-1 の入力に使う対数オッズ。</summary>
    public double LogOdds(SegmentGrid grid, int segment, double secondsPerTick, PositionAnchor? anchor = null)
    {
        var probability = Probability(grid, segment, secondsPerTick, anchor);
        return Math.Log(probability / (1 - probability));
    }

    /// <summary>人に見せる理由文（計画書 §5.2 の「いつもの位置」）。</summary>
    /// <param name="anchor">説明に使う端。null なら <see cref="PreferredAnchor"/>。</param>
    public IReadOnlyList<string> Reasons(PositionAnchor? anchor = null)
    {
        var reasons = new List<string>(3);
        var use = anchor ?? PreferredAnchor;

        if (IsInsufficient)
        {
            reasons.Add($"学習中: 位置の癖を使うにはあと {MinimumExamples - ExampleCount} 本");
            return reasons;
        }

        var startOffsets = use == PositionAnchor.FromEnd ? _startOffsetFromEnd : _startOffsetFromStart;
        var endOffsets = use == PositionAnchor.FromEnd ? _endOffsetFromEnd : _endOffsetFromStart;
        if (TypicalRange(startOffsets) is { } start && TypicalRange(endOffsets) is { } end)
        {
            var where = use == PositionAnchor.FromEnd ? "終わりの" : "先頭の";
            reasons.Add($"いつもの位置: {where} {FormatSeconds(start.From)}〜{FormatSeconds(start.To)} 秒 から {FormatSeconds(end.From)}〜{FormatSeconds(end.To)} 秒 まで");
        }

        if (!Shape.IsEmpty)
        {
            var count = Shape.MaximumClipCount > 0
                ? Shape.MaximumClipCount.ToString("0", System.Globalization.CultureInfo.InvariantCulture)
                : "?";
            reasons.Add($"習慣: 1 録画あたり最大 {count} 本 / クリップ長の中央値 {FormatSeconds(Shape.MedianClipLengthSeconds)} 秒");
        }

        return reasons;
    }

    /// <summary>先頭基準と末尾基準のどちらが良いか（検証の再現率で選ぶ）。</summary>
    public static PositionAnchor BetterAnchor(double fromEndRecall, double fromStartRecall) =>
        fromStartRecall > fromEndRecall ? PositionAnchor.FromStart : PositionAnchor.FromEnd;

    // ---- 内部 ----

    /// <summary>録画の time_base から 1 tick の秒を出す。</summary>
    private static double SecondsPerTick(BaseSignalHeader header)
    {
        var numerator = header.VideoTimeBaseNumerator > 0 ? header.VideoTimeBaseNumerator : 1;
        var denominator = header.VideoTimeBaseDenominator > 0 ? header.VideoTimeBaseDenominator : 1;
        return (double)numerator / denominator;
    }

    private static int BandCount(double durationSeconds) =>
        Math.Max(1, (int)Math.Ceiling(durationSeconds / BandSeconds) + 1);

    private static int BandOf(double seconds) => (int)Math.Floor(Math.Max(seconds, 0) / BandSeconds);

    private static void EnsureSize(ref int[] values, int size)
    {
        if (values.Length >= size) return;
        var grown = new int[size];
        Array.Copy(values, grown, values.Length);
        values = grown;
    }

    private static double[] ToDouble(int[] values)
    {
        var result = new double[values.Length];
        for (var i = 0; i < values.Length; i++) result[i] = values[i];
        return result;
    }

    /// <summary>平滑化の中心にする全体平均（観測が無ければ 0.5）。</summary>
    private static double PriorMean(double[] keep, double[] total)
    {
        var keepSum = keep.Sum();
        var totalSum = total.Sum();
        return totalSum > 0 ? Math.Clamp(keepSum / totalSum, MinimumProbability, 1 - MinimumProbability) : 0.5;
    }

    /// <summary>2 秒刻みのヒストグラムで、最も多い帯を中心に広がりを持たせた範囲。</summary>
    private static (double From, double To)? TypicalRange(IReadOnlyList<double> offsets)
    {
        if (offsets.Count == 0) return null;

        var bins = new int[Math.Max(BandCount(offsets.Max()), 1)];
        foreach (var offset in offsets) bins[Math.Clamp(BandOf(offset), 0, bins.Length - 1)]++;

        var best = 0;
        for (var i = 1; i < bins.Length; i++)
        {
            if (bins[i] > bins[best]) best = i;
        }

        if (bins[best] == 0) return null;

        // 最頻の帯の 30% 以上の帯を連続して含める（単峰でなくても説明できる幅にする）。
        var threshold = Math.Max(bins[best] * 0.3, 1);
        var from = best;
        var to = best;
        while (from > 0 && bins[from - 1] >= threshold) from--;
        while (to + 1 < bins.Length && bins[to + 1] >= threshold) to++;

        return (from * BandSeconds, (to + 1) * BandSeconds);
    }

    private static string FormatSeconds(double seconds) =>
        seconds.ToString("0.#", System.Globalization.CultureInfo.InvariantCulture);
}
