namespace ClipTrim.Core.Learning.Models;

/// <summary>
/// 層 B-1: L2 正則化つきロジスティック回帰（docs/auto-cut-learning-plan.md §5.3）。
/// </summary>
/// <remarks>
/// <para>
/// 学習は Newton 法（IRLS）＋ 対角ヘッセ近似。特徴量の列は学習時に標準化する。
/// 反復回数を固定し、乱数を使わないので<b>同じ入力なら同じ係数</b>になる（決定性。計画書 §5.5）。
/// </para>
/// <para>
/// 入力は 5.1 の特徴量に層 A の対数オッズを足した <see cref="SegmentMatrix"/>。
/// サンプル数に対して次元が高いので正則化は必須。切片だけは正則化しない。
/// </para>
/// <para>
/// 学習例 8 本以上で学習する（<see cref="MinimumExamples"/>）。それ未満では <see cref="Train"/> が null を返し、
/// 呼び出し側は層 A だけを使う。
/// </para>
/// </remarks>
public sealed class LogisticModel : ISegmentScorer
{
    /// <summary>学習に必要な学習例（録画）の下限。</summary>
    public const int MinimumExamples = 8;

    /// <summary>L2 正則化の強さ（既定）。</summary>
    public const double DefaultL2 = 1.0;

    /// <summary>Newton 反復の回数（固定。収束待ちをしないので決定的）。</summary>
    public const int MaximumIterations = 40;

    /// <summary>行探索で幅を半分にする回数（1 → 2⁻¹⁰ まで）。</summary>
    public const int MaximumLineSearchSteps = 10;

    /// <summary>係数の絶対値の上限（壊れた入力で発散させない）。</summary>
    private const double MaximumWeight = 50.0;

    /// <summary>標準化のスケールがこれ未満なら 1 とみなす（定数列で 0 除算しない）。</summary>
    private const double MinimumScale = 1e-9;

    private readonly double[] _weights;

    /// <summary>学習済みの係数から作る（<see cref="Train"/> と保存形式の読み込みで使う）。</summary>
    /// <param name="featureSchemaVersion">特徴量の版。</param>
    /// <param name="columnCount">列数（特徴量 ＋ 層 A の対数オッズ）。</param>
    /// <param name="mean">標準化の平均。</param>
    /// <param name="scale">標準化のスケール。</param>
    /// <param name="weights">係数（末尾が切片）。</param>
    /// <param name="l2">L2 の強さ。</param>
    public LogisticModel(
        int featureSchemaVersion,
        int columnCount,
        IReadOnlyList<double> mean,
        IReadOnlyList<double> scale,
        IReadOnlyList<double> weights,
        double l2)
    {
        ArgumentNullException.ThrowIfNull(mean);
        ArgumentNullException.ThrowIfNull(scale);
        ArgumentNullException.ThrowIfNull(weights);

        FeatureSchemaVersion = featureSchemaVersion;
        ColumnCount = columnCount;
        Mean = mean.ToArray();
        Scale = scale.ToArray();
        _weights = weights.ToArray();
        L2 = l2;
    }

    /// <inheritdoc />
    public int FeatureSchemaVersion { get; }

    /// <inheritdoc />
    public int ColumnCount { get; }

    /// <inheritdoc />
    public string Name => "ロジスティック回帰";

    /// <summary>L2 正則化の強さ。</summary>
    public double L2 { get; }

    /// <summary>標準化の平均（学習時のもの）。</summary>
    public IReadOnlyList<double> Mean { get; }

    /// <summary>標準化のスケール（学習時のもの）。</summary>
    public IReadOnlyList<double> Scale { get; }

    /// <summary>係数（末尾が切片）。</summary>
    public IReadOnlyList<double> Weights => _weights;

    /// <inheritdoc />
    public double[] Score(SegmentMatrix matrix)
    {
        ArgumentNullException.ThrowIfNull(matrix);

        var scores = new double[matrix.RowCount];
        for (var row = 0; row < scores.Length; row++) scores[row] = Probability(matrix[row]);
        return scores;
    }

    /// <summary>1 行分の確率。</summary>
    public double Probability(IReadOnlyList<double> row)
    {
        ArgumentNullException.ThrowIfNull(row);

        var logit = _weights[^1];
        var dimension = Math.Min(ColumnCount, Math.Min(row.Count, _weights.Length - 1));
        for (var i = 0; i < dimension; i++)
        {
            logit += _weights[i] * ((row[i] - Mean[i]) / Scale[i]);
        }

        return Sigmoid(logit);
    }

    /// <summary>
    /// 学習する。学習例が <see cref="MinimumExamples"/> 本未満、または片方のクラスしか無ければ null。
    /// </summary>
    /// <param name="matrices">録画ごとの入力。</param>
    /// <param name="labels">録画ごとのセグメントラベル（true = 残す）。</param>
    /// <param name="weights">セグメントごとの重み（録画 1 本の合計 1・クラス重み込み）。</param>
    /// <param name="l2">L2 の強さ。</param>
    public static LogisticModel? Train(
        IReadOnlyList<SegmentMatrix> matrices,
        IReadOnlyList<bool[]> labels,
        IReadOnlyList<double[]> weights,
        double l2 = DefaultL2) =>
        Train(matrices, labels, weights, l2, MinimumExamples);

    /// <summary>
    /// 下限を変えて学習する。録画単位の交差検証では全体が <see cref="MinimumExamples"/> 本あっても
    /// 各折は 1 本少ないため、折の学習だけは下限を緩めて全折を評価できるようにする
    /// （<see cref="Trainer"/> の LOO-CV からだけ呼ぶ。公開の <see cref="Train"/> は
    /// <see cref="MinimumExamples"/> 固定のまま）。
    /// </summary>
    internal static LogisticModel? Train(
        IReadOnlyList<SegmentMatrix> matrices,
        IReadOnlyList<bool[]> labels,
        IReadOnlyList<double[]> weights,
        double l2,
        int minimumExamples)
    {
        ArgumentNullException.ThrowIfNull(matrices);
        ArgumentNullException.ThrowIfNull(labels);
        ArgumentNullException.ThrowIfNull(weights);

        if (matrices.Count < minimumExamples) return null;
        if (matrices.Count != labels.Count || matrices.Count != weights.Count) return null;

        var dimension = FeatureBuilder.FeatureCount + 1;
        var design = new List<double[]>(2048);
        var targets = new List<double>(2048);
        var rowWeights = new List<double>(2048);

        var positives = 0.0;
        var negatives = 0.0;
        var total = 0.0;

        for (var recording = 0; recording < matrices.Count; recording++)
        {
            var matrix = matrices[recording];
            var recordingLabels = labels[recording];
            var recordingWeights = weights[recording];
            var count = Math.Min(matrix.RowCount, Math.Min(recordingLabels.Length, recordingWeights.Length));

            for (var row = 0; row < count; row++)
            {
                var weight = recordingWeights[row];
                if (!(weight > 0)) continue;

                var values = new double[dimension];
                var source = matrix[row];
                var copy = Math.Min(dimension, source.Count);
                for (var i = 0; i < copy; i++) values[i] = source[i];

                var target = recordingLabels[row] ? 1.0 : 0.0;
                design.Add(values);
                targets.Add(target);
                rowWeights.Add(weight);
                if (target > 0.5) positives += weight;
                else negatives += weight;
                total += weight;
            }
        }

        if (design.Count == 0 || total <= 0) return null;
        if (!(positives > 0) || !(negatives > 0)) return null;

        // ---- 標準化（重み付き）----
        var mean = new double[dimension];
        var scale = new double[dimension];
        var weightSum = 0.0;
        for (var row = 0; row < design.Count; row++)
        {
            var weight = rowWeights[row];
            weightSum += weight;
            for (var i = 0; i < dimension; i++) mean[i] += design[row][i] * weight;
        }

        for (var i = 0; i < dimension; i++) mean[i] /= weightSum;

        var variance = new double[dimension];
        for (var row = 0; row < design.Count; row++)
        {
            var weight = rowWeights[row];
            for (var i = 0; i < dimension; i++)
            {
                var delta = design[row][i] - mean[i];
                variance[i] += weight * delta * delta;
            }
        }

        for (var i = 0; i < dimension; i++)
        {
            var sigma = Math.Sqrt(variance[i] / weightSum);
            scale[i] = sigma > MinimumScale ? sigma : 1.0;
        }

        // 標準化した値へ置き換える（IRLS で繰り返し使う）。
        for (var row = 0; row < design.Count; row++)
        {
            var values = design[row];
            for (var i = 0; i < dimension; i++) values[i] = (values[i] - mean[i]) / scale[i];
        }

        // ---- 減衰つき Newton（対角ヘッセ近似＋行探索）----
        //
        // 素の IRLS は、特徴量が強く分離していると 1 ステップで発散し、係数が ±上限へ飛んで
        // 「すべて捨てる」に落ちる（実測: 学習後の出力が kept 0.003 / drop 0.000）。
        // そこで Newton 方向を対角ヘッセで近似し、L2 罰則つき対数尤度が「必ず増える」幅だけ進む。
        // 乱数を使わず、同じ入力なら同じ係数になる（決定性。計画書 §5.5）。
        var parameters = new double[dimension + 1];
        var baseRate = Math.Clamp(positives / total, 0.01, 0.99);
        parameters[^1] = Math.Log(baseRate / (1 - baseRate));

        var hessian = new double[dimension + 1];
        var gradient = new double[dimension + 1];
        var direction = new double[dimension + 1];
        var trial = new double[dimension + 1];

        for (var iteration = 0; iteration < MaximumIterations; iteration++)
        {
            Array.Clear(hessian);
            Array.Clear(gradient);

            for (var row = 0; row < design.Count; row++)
            {
                var weight = rowWeights[row];
                if (!(weight > 0)) continue;

                var values = design[row];
                var logit = parameters[^1];
                for (var i = 0; i < dimension; i++) logit += parameters[i] * values[i];

                var probability = Sigmoid(logit);
                var residual = targets[row] - probability;
                var curvature = weight * probability * (1 - probability);

                for (var i = 0; i < dimension; i++)
                {
                    gradient[i] += weight * residual * values[i];
                    hessian[i] += curvature * values[i] * values[i];
                }

                gradient[^1] += weight * residual;
                hessian[^1] += curvature;
            }

            // L2（切片は正則化しない）。罰則つき対数尤度の勾配。
            for (var i = 0; i < dimension; i++) gradient[i] -= l2 * parameters[i];

            // Newton 方向（対角近似）: (X'WX + λ)⁻¹ ∇。
            for (var i = 0; i <= dimension; i++)
            {
                var denominator = hessian[i] + (i < dimension ? l2 : 0);
                direction[i] = denominator > 1e-12 ? gradient[i] / denominator : 0;
            }

            // 行探索: 罰則つき対数尤度が増えるまで幅を半分にする。
            // direction は書き換えず、試行点は trial に作る。
            var current = PenalizedLogLikelihood(design, targets, rowWeights, parameters, l2, dimension);
            var step = 1.0;
            var improved = false;
            for (var attempt = 0; attempt < MaximumLineSearchSteps; attempt++)
            {
                for (var i = 0; i <= dimension; i++)
                {
                    var value = parameters[i] + (step * direction[i]);
                    trial[i] = double.IsNaN(value) || double.IsInfinity(value) ? parameters[i] : value;
                }

                var next = PenalizedLogLikelihood(design, targets, rowWeights, trial, l2, dimension);
                if (next > current + 1e-12)
                {
                    Array.Copy(trial, parameters, parameters.Length);
                    improved = true;
                    break;
                }

                step *= 0.5;
            }

            // これ以上良くならないなら打ち切る（決定的）。
            if (!improved) break;
        }

        for (var i = 0; i < parameters.Length; i++)
        {
            if (double.IsNaN(parameters[i]) || double.IsInfinity(parameters[i])) parameters[i] = 0;
            parameters[i] = Math.Clamp(parameters[i], -MaximumWeight, MaximumWeight);
        }

        return new LogisticModel(FeatureBuilder.FeatureSetVersion, dimension, mean, scale, parameters, l2);
    }

    /// <summary>
    /// L2 罰則つきの対数尤度。行探索の受理判定にだけ使う（勾配は別途計算する）。
    /// </summary>
    private static double PenalizedLogLikelihood(
        List<double[]> design,
        List<double> targets,
        List<double> rowWeights,
        double[] parameters,
        double l2,
        int dimension)
    {
        var intercept = parameters[^1];
        var result = 0.0;
        for (var row = 0; row < design.Count; row++)
        {
            var weight = rowWeights[row];
            if (!(weight > 0)) continue;

            var values = design[row];
            var logit = intercept;
            for (var i = 0; i < dimension; i++) logit += parameters[i] * values[i];

            // log σ(z) = −log(1 + e^{−z}) を安定に計算する。
            var logLikelihood = -Log1PlusExp(-logit);
            result += weight * (targets[row] * logit - logLikelihood);
        }

        for (var i = 0; i < dimension; i++) result -= 0.5 * l2 * parameters[i] * parameters[i];
        return result;
    }

    /// <summary>`log(1 + e^x)` をオーバーフローさせずに計算する。</summary>
    private static double Log1PlusExp(double x)
    {
        if (x > 30) return x + Math.Exp(-x);
        if (x < -30) return Math.Exp(x);
        return Math.Log(1 + Math.Exp(x));
    }

    /// <summary>層 A の対数オッズを除いた「特徴量だけ」の係数（理由の説明に使う）。</summary>
    public double[] FeatureWeights()
    {
        var result = new double[Math.Max(_weights.Length - 2, 0)];
        for (var i = 0; i < result.Length; i++) result[i] = _weights[i];
        return result;
    }

    /// <summary>ロジスティック関数（数値的に安全な枝分かれ）。</summary>
    internal static double Sigmoid(double value)
    {
        if (value >= 0)
        {
            var e = Math.Exp(-Math.Min(value, 700));
            return 1 / (1 + e);
        }

        var negative = Math.Exp(Math.Max(value, -700));
        return negative / (1 + negative);
    }
}
