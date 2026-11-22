namespace ClipTrim.Core.Learning;

using ClipTrim.Core.Learning.Models;

/// <summary>復号のパラメーター（docs/auto-cut-learning-plan.md §5.4）。交差検証の格子探索で選び、モデルと一緒に保存する。</summary>
/// <param name="OnPenalty">捨てる→残す の切り替え罰則 λ_on。</param>
/// <param name="OffPenalty">残す→捨てる の切り替え罰則 λ_off。</param>
/// <param name="KeepWeight">「残すべきものを捨てる」側のコストに掛ける係数 w_keep。2.0 で取り過ぎに倒す。</param>
/// <param name="KeepThreshold">残す確率のしきい値（これ未満は残さない）。</param>
/// <param name="MinimumLengthSeconds">最短長（秒）。過去クリップ長の 5 パーセンタイル。</param>
/// <param name="MaximumClipCount">本数の上限。0 なら無制限。</param>
/// <param name="MergeGapSeconds">この長さ以下の隙間は結合する（秒）。</param>
public sealed record DecoderParameters(
    double OnPenalty,
    double OffPenalty,
    double KeepWeight,
    double KeepThreshold,
    double MinimumLengthSeconds,
    int MaximumClipCount,
    double MergeGapSeconds)
{
    /// <summary>既定値（計画書 §5.4 の提案値）。</summary>
    public static DecoderParameters Default { get; } = new(
        OnPenalty: 2.0,
        OffPenalty: 1.0,
        KeepWeight: 2.0,
        KeepThreshold: 0.5,
        MinimumLengthSeconds: 0.0,
        MaximumClipCount: 0,
        MergeGapSeconds: 0.0);

    /// <summary>格子探索の候補（既定）。本番の既定値はここから選ぶ。</summary>
    public static IReadOnlyList<DecoderParameters> Grid(double minimumLengthSeconds, int maximumClipCount, double mergeGapSeconds)
    {
        var grid = new List<DecoderParameters>();
        foreach (var onPenalty in new[] { 0.5, 1.0, 2.0, 3.0 })
        {
            foreach (var offPenalty in new[] { 0.5, 1.0, 2.0 })
            {
                foreach (var keepWeight in new[] { 1.0, 2.0, 3.0 })
                {
                    foreach (var threshold in new[] { 0.35, 0.5, 0.6 })
                    {
                        grid.Add(new DecoderParameters(
                            onPenalty,
                            offPenalty,
                            keepWeight,
                            threshold,
                            minimumLengthSeconds,
                            maximumClipCount,
                            mergeGapSeconds));
                    }
                }
            }
        }

        return grid;
    }
}

/// <summary>復号した 1 つの範囲（必ず安全境界の上）。</summary>
/// <param name="StartPts">開始 PTS。</param>
/// <param name="EndPtsExclusive">終了 PTS（排他）。</param>
/// <param name="Confidence">信頼度（範囲内の平均確率 × 両端の確率の落差）。</param>
public sealed record DecodedRange(long StartPts, long EndPtsExclusive, double Confidence);

/// <summary>
/// セグメント確率の列から保存範囲を決める（docs/auto-cut-learning-plan.md §5.4）。
/// </summary>
/// <remarks>
/// <para>
/// 1. 2 状態（捨てる／残す）の Viterbi。コスト = −log 尤度 ＋ 切り替え罰則 λ_on / λ_off。
///    「残すべきものを捨てる」側のコストに w_keep を掛け、<b>取りこぼしより取り過ぎに倒す</b>。
/// 2. 後処理: 最短長未満を捨て、小さい隙間を結合し、本数を上限まで絞る。
/// 3. 出力は必ず安全境界の上（<see cref="SegmentGrid"/> の点だけを返す）。
/// </para>
/// <para>
/// 出力は <see cref="Planning.CutPlanner"/> の吸着規則と同じ端点になる。復号はセグメントの
/// 境界番号で範囲を作り、それを <see cref="SegmentGrid"/> の PTS へ写すだけなので、
/// 「画面に出した範囲＝保存される範囲」が崩れない。
/// </para>
/// </remarks>
public static class RangeDecoder
{
    /// <summary>Viterbi で扱う状態。</summary>
    private static readonly bool[] States = { false, true };   // false = 捨てる, true = 残す

    private const double Epsilon = 1e-12;

    /// <summary>確率の列を Viterbi で 2 値へ復号し、セグメントごとの「残す」マスクを返す。</summary>
    public static bool[] Decode(RecordingFeatures features, IReadOnlyList<double> probabilities, DecoderParameters parameters)
    {
        ArgumentNullException.ThrowIfNull(features);
        ArgumentNullException.ThrowIfNull(probabilities);
        ArgumentNullException.ThrowIfNull(parameters);

        var grid = features.Context.Grid;
        var count = Math.Min(grid.Count, probabilities.Count);
        var mask = new bool[grid.Count];
        if (count == 0) return mask;

        // Viterbi: 状態 0 = 捨てる, 1 = 残す。
        var cost = new double[2];
        var next = new double[2];
        var back = new sbyte[count, 2];

        cost[0] = 0;
        cost[1] = parameters.OnPenalty;

        for (var segment = 0; segment < count; segment++)
        {
            var p = Math.Clamp(probabilities[segment], Epsilon, 1 - Epsilon);
            // w_keep は「捨てる」側のコストに掛ける（計画書 §5.4「取りこぼしより取り過ぎに倒す」）。
            // 「残す」側に掛けると確率の低い区間を余計に捨てる＝意図と逆方向になる。
            var emissionDiscard = -Math.Log(1 - p) * parameters.KeepWeight;
            var emissionKeep = -Math.Log(p);

            for (var state = 0; state < 2; state++)
            {
                var emission = state == 1 ? emissionKeep : emissionDiscard;

                // 前の状態からの遷移（捨てる→残す: λ_on、残す→捨てる: λ_off）。
                var fromDiscard = cost[0] + TransitionCost(0, state, parameters);
                var fromKeep = cost[1] + TransitionCost(1, state, parameters);
                if (fromKeep < fromDiscard)
                {
                    next[state] = fromKeep + emission;
                    back[segment, state] = 1;
                }
                else
                {
                    next[state] = fromDiscard + emission;
                    back[segment, state] = 0;
                }
            }

            (cost[0], cost[1]) = (next[0], next[1]);
        }

        // 最良の終状態から戻る。
        var best = cost[1] < cost[0] ? 1 : 0;
        var decoded = new bool[count];
        for (var segment = count - 1; segment >= 0; segment--)
        {
            decoded[segment] = best == 1;
            best = back[segment, best];
        }

        // しきい値未満は残さない（Viterbi の結果でも、確率が低いところは切る）。
        for (var segment = 0; segment < count; segment++)
        {
            if (probabilities[segment] < parameters.KeepThreshold) decoded[segment] = false;
        }

        for (var segment = 0; segment < count; segment++) mask[segment] = decoded[segment];
        return mask;
    }

    /// <summary>復号して後処理まで済ませた範囲を返す（必ず安全境界の上）。</summary>
    public static IReadOnlyList<DecodedRange> DecodeRanges(
        RecordingFeatures features,
        IReadOnlyList<double> probabilities,
        DecoderParameters parameters)
    {
        ArgumentNullException.ThrowIfNull(features);
        ArgumentNullException.ThrowIfNull(parameters);

        var grid = features.Context.Grid;
        var mask = Decode(features, probabilities, parameters);
        var runs = PostProcess(grid, mask, probabilities, parameters, SecondsPerTick(features));

        var result = new List<DecodedRange>(runs.Count);
        foreach (var (startSegment, endSegment) in runs)
        {
            result.Add(new DecodedRange(
                grid.StartPts(startSegment),
                grid.EndPtsExclusive(endSegment),
                Confidence(probabilities, startSegment, endSegment)));
        }

        return result;
    }

    /// <summary>後処理: 最短長・隙間の結合・本数上限。戻り値は [開始セグメント, 終了セグメント]（両端含む）。</summary>
    public static IReadOnlyList<(int StartSegment, int EndSegment)> PostProcess(
        SegmentGrid grid,
        bool[] mask,
        IReadOnlyList<double> probabilities,
        DecoderParameters parameters,
        double? secondsPerTick = null)
    {
        ArgumentNullException.ThrowIfNull(grid);
        ArgumentNullException.ThrowIfNull(mask);
        ArgumentNullException.ThrowIfNull(probabilities);
        ArgumentNullException.ThrowIfNull(parameters);

        var tickToSeconds = secondsPerTick ?? DefaultSecondsPerTick(grid);

        var runs = new List<(int Start, int End)>();
        var index = 0;
        while (index < mask.Length)
        {
            if (!mask[index])
            {
                index++;
                continue;
            }

            var start = index;
            while (index < mask.Length && mask[index]) index++;
            runs.Add((start, index - 1));
        }

        if (runs.Count == 0) return runs;

        // 1. 最短長未満を捨てる（セグメント数へ換算。1 セグメントは必ず残す）。
        if (parameters.MinimumLengthSeconds > 0)
        {
            var minimumSegments = MinimumSegments(grid, parameters.MinimumLengthSeconds, tickToSeconds);
            if (minimumSegments > 1)
            {
                runs = runs.Where(run => (run.End - run.Start + 1) >= minimumSegments).ToList();
            }
        }

        // 2. 小さい隙間を結合する。
        if (parameters.MergeGapSeconds > 0 && runs.Count > 1)
        {
            var secondsPerSegment = SecondsPerSegment(grid, tickToSeconds);
            var merged = new List<(int Start, int End)> { runs[0] };
            for (var run = 1; run < runs.Count; run++)
            {
                var gapSegments = runs[run].Start - merged[^1].End - 1;
                var gapSeconds = gapSegments * secondsPerSegment;
                if (gapSeconds <= parameters.MergeGapSeconds)
                {
                    merged[^1] = (merged[^1].Start, runs[run].End);
                    continue;
                }

                merged.Add(runs[run]);
            }

            runs = merged;
        }

        // 3. 本数の上限（信頼度の高い順に残す。同点は開始が早い方＝決定的）。
        if (parameters.MaximumClipCount > 0 && runs.Count > parameters.MaximumClipCount)
        {
            runs = runs
                .Select(run => (run, score: Confidence(probabilities, run.Start, run.End)))
                .OrderByDescending(item => item.score)
                .ThenBy(item => item.run.Start)
                .Take(parameters.MaximumClipCount)
                .Select(item => item.run)
                .OrderBy(run => run.Start)
                .ToList();
        }

        return runs;
    }

    /// <summary>範囲の信頼度 = 範囲内の平均確率 × 両端の確率の落差。</summary>
    public static double Confidence(IReadOnlyList<double> probabilities, int startSegment, int endSegment)
    {
        ArgumentNullException.ThrowIfNull(probabilities);
        if (startSegment < 0 || endSegment < startSegment) return 0;

        var last = Math.Min(endSegment, probabilities.Count - 1);
        if (last < startSegment) return 0;

        var sum = 0.0;
        for (var i = startSegment; i <= last; i++) sum += probabilities[i];
        var mean = sum / (last - startSegment + 1);

        // 両端の落差: 開始の手前と、範囲内の平均との差（境界がはっきりしているほど高い）。
        var before = startSegment > 0 ? probabilities[startSegment - 1] : 0;
        var drop = Math.Max(mean - before, 0);

        return Math.Clamp(mean * (0.5 + drop), 0, 1);
    }

    /// <summary>最短長（秒）をセグメント数へ換算する（1 以上）。</summary>
    public static int MinimumSegments(SegmentGrid grid, double minimumLengthSeconds, double? secondsPerTick = null)
    {
        ArgumentNullException.ThrowIfNull(grid);
        if (grid.Count == 0 || !(minimumLengthSeconds > 0)) return 1;

        var tickToSeconds = secondsPerTick ?? DefaultSecondsPerTick(grid);
        var secondsPerSegment = SecondsPerSegment(grid, tickToSeconds);
        if (!(secondsPerSegment > 0)) return 1;
        return Math.Max(1, (int)Math.Ceiling(minimumLengthSeconds / secondsPerSegment));
    }

    /// <summary>セグメント長の中央値（<b>秒</b>）。</summary>
    /// <remarks>
    /// 以前は tick の中央値をそのまま返していたため、隙間の秒数
    /// （<c>gapSegments * SecondsPerSegment</c>）が tick のまま扱われ、<see cref="DecoderParameters.MergeGapSeconds"/>
    /// が少しでも正の値ならすべての隙間が「しきい値より長い」と判定されて結合されていた。
    /// </remarks>
    private static double SecondsPerSegment(SegmentGrid grid, double secondsPerTick)
    {
        if (grid.Count == 0 || !(secondsPerTick > 0)) return 0;

        var totalTicks = grid.SpanTicks;
        if (totalTicks <= 0) return 0;

        var lengths = new double[grid.Count];
        for (var i = 0; i < grid.Count; i++) lengths[i] = grid.LengthTicks(i);

        // 中央値を tick→秒 の比で換算する。
        return RobustScale.Median(lengths) * secondsPerTick;
    }

    /// <summary>秒/tick が分からないときの既定（1 tick = 1 秒として扱う → 長さは tick のまま）。</summary>
    private static double DefaultSecondsPerTick(SegmentGrid grid)
    {
        var span = grid.SpanTicks;
        return span > 0 ? 1.0 / span : 0;
    }

    /// <summary>特徴量から秒/tick を求める（録画全体の tick と秒から）。</summary>
    private static double SecondsPerTick(RecordingFeatures features)
    {
        var grid = features.Context.Grid;
        if (grid.Count == 0) return 0;
        var span = grid.SpanTicks;
        return span > 0 ? features.Context.DurationSeconds / span : 0;
    }

    private static double TransitionCost(int from, int to, DecoderParameters parameters)
    {
        if (from == to) return 0;
        return to == 1 ? parameters.OnPenalty : parameters.OffPenalty;
    }
}
