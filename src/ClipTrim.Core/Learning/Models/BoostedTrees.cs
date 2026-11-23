namespace ClipTrim.Core.Learning.Models;

/// <summary>
/// 層 B-2: 小さな勾配ブースティング木（docs/auto-cut-learning-plan.md §5.3）。
/// </summary>
/// <remarks>
/// <para>
/// 深さ 3・最大 200 本・学習率 0.05・ヒストグラム分割・早期打ち切り。乱数は使わず、
/// 分割候補の走査順と同値の扱いを固定しているので<b>同じ入力なら同じ木</b>になる（計画書 §5.5）。
/// </para>
/// <para>
/// 二乗誤差の残差に対して回帰木を当てる（ロジスティック損失の勾配 = 予測確率 − ラベル）。
/// 予測は「初期値 ＋ 学習率 × 各木の出力」をロジスティック関数へ通したもの。
/// </para>
/// <para>
/// 学習例 20 本以上で学習し、交差検証の成績がロジスティック回帰を上回るときだけ採用する（計画書 §5.3）。
/// その判断は <see cref="Trainer"/> が行い、この型は学習と予測だけを担う。
/// </para>
/// </remarks>
public sealed class BoostedTrees : ISegmentScorer
{
    /// <summary>学習に必要な学習例（録画）の下限。</summary>
    public const int MinimumExamples = 20;

    /// <summary>木の最大本数。</summary>
    public const int MaximumTrees = 200;

    /// <summary>学習率。</summary>
    public const double DefaultLearningRate = 0.05;

    /// <summary>木の深さ。</summary>
    public const int MaximumDepth = 3;

    /// <summary>葉の最小サンプル重み（これ未満は分割しない）。</summary>
    public const double MinimumLeafWeight = 1.0;

    /// <summary>分割で改善が見られない状態がこの本数続いたら打ち切る。</summary>
    public const int EarlyStoppingRounds = 15;

    /// <summary>これ未満の相対改善は「改善なし」とみなす（ノイズで木を増やさない）。</summary>
    public const double MinimumRelativeImprovement = 1e-4;

    /// <summary>ヒストグラムのビン数。</summary>
    public const int Bins = 32;

    private readonly double[] _baseline = Array.Empty<double>();
    private readonly double[] _treeWeights = Array.Empty<double>();
    private readonly int[] _treeFeature = Array.Empty<int>();
    private readonly double[] _treeThreshold = Array.Empty<double>();
    private readonly int[] _leftChild = Array.Empty<int>();
    private readonly int[] _rightChild = Array.Empty<int>();
    private readonly double[] _leafValue = Array.Empty<double>();
    private readonly int[] _rootPerTree = Array.Empty<int>();

    private BoostedTrees(
        int featureSchemaVersion,
        int columnCount,
        double initialLogit,
        double learningRate,
        IReadOnlyList<double> mean,
        IReadOnlyList<double> scale,
        double[] baseline,
        double[] treeWeights,
        int[] treeFeature,
        double[] treeThreshold,
        int[] leftChild,
        int[] rightChild,
        double[] leafValue,
        int[] rootPerTree)
    {
        FeatureSchemaVersion = featureSchemaVersion;
        ColumnCount = columnCount;
        InitialLogit = initialLogit;
        LearningRate = learningRate;
        Mean = mean.ToArray();
        Scale = scale.ToArray();
        _baseline = baseline;
        _treeWeights = treeWeights;
        _treeFeature = treeFeature;
        _treeThreshold = treeThreshold;
        _leftChild = leftChild;
        _rightChild = rightChild;
        _leafValue = leafValue;
        _rootPerTree = rootPerTree;
    }

    /// <inheritdoc />
    public int FeatureSchemaVersion { get; }

    /// <inheritdoc />
    public int ColumnCount { get; }

    /// <inheritdoc />
    public string Name => "勾配ブースティング木";

    /// <summary>初期値（ロジット）。</summary>
    public double InitialLogit { get; }

    /// <summary>学習率。</summary>
    public double LearningRate { get; }

    /// <summary>標準化の平均。</summary>
    public IReadOnlyList<double> Mean { get; }

    /// <summary>標準化のスケール。</summary>
    public IReadOnlyList<double> Scale { get; }

    /// <summary>木の本数。</summary>
    public int TreeCount => _rootPerTree.Length;

    /// <summary>標準化した値での木の構造（保存形式）。</summary>
    public IReadOnlyList<int> Roots => _rootPerTree;

    public IReadOnlyList<int> Feature => _treeFeature;

    public IReadOnlyList<double> Threshold => _treeThreshold;

    public IReadOnlyList<int> LeftChild => _leftChild;

    public IReadOnlyList<int> RightChild => _rightChild;

    public IReadOnlyList<double> LeafValues => _leafValue;

    public IReadOnlyList<double> Weights => _treeWeights;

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

        var logit = InitialLogit;
        var dimension = Math.Min(ColumnCount, row.Count);
        for (var tree = 0; tree < _rootPerTree.Length; tree++)
        {
            var node = _rootPerTree[tree];
            while (_treeFeature[node] >= 0)
            {
                var feature = _treeFeature[node];
                if (feature >= dimension)
                {
                    node = _rightChild[node];
                    continue;
                }

                var value = (row[feature] - Mean[feature]) / Scale[feature];
                node = value <= _treeThreshold[node] ? _leftChild[node] : _rightChild[node];
            }

            logit += _treeWeights[tree] * _leafValue[node];
        }

        return LogisticModel.Sigmoid(logit);
    }

    /// <summary>保存された値から復元する（<see cref="TrainedModel"/> の読み込みに使う）。</summary>
    /// <param name="featureSchemaVersion">特徴量の版。</param>
    /// <param name="columnCount">列数。</param>
    /// <param name="initialLogit">初期値（ロジット）。</param>
    /// <param name="learningRate">学習率。</param>
    /// <param name="mean">標準化の平均。</param>
    /// <param name="scale">標準化のスケール。</param>
    /// <param name="nodes">平坦に並べたノード。</param>
    /// <param name="roots">木ごとの根。</param>
    /// <param name="treeWeights">木ごとの重み。</param>
    public static BoostedTrees? FromParts(
        int featureSchemaVersion,
        int columnCount,
        double initialLogit,
        double learningRate,
        IReadOnlyList<double> mean,
        IReadOnlyList<double> scale,
        IReadOnlyList<TreeSplit> nodes,
        IReadOnlyList<int> roots,
        IReadOnlyList<double> treeWeights)
    {
        ArgumentNullException.ThrowIfNull(mean);
        ArgumentNullException.ThrowIfNull(scale);
        ArgumentNullException.ThrowIfNull(nodes);
        ArgumentNullException.ThrowIfNull(roots);
        ArgumentNullException.ThrowIfNull(treeWeights);

        if (roots.Count == 0 || roots.Count != treeWeights.Count || nodes.Count == 0) return null;
        if (roots.Any(root => root < 0 || root >= nodes.Count)) return null;
        if (mean.Count < columnCount || scale.Count < columnCount) return null;

        var feature = new int[nodes.Count];
        var threshold = new double[nodes.Count];
        var left = new int[nodes.Count];
        var right = new int[nodes.Count];
        var value = new double[nodes.Count];
        for (var i = 0; i < nodes.Count; i++)
        {
            var node = nodes[i];
            // 葉（Feature < 0）の子は -1 なので検査しない。以前は葉も弾いていて、
            // 保存したブースティング木を読み戻すと常に null（＝読めない）になっていた。
            if (node.Feature >= 0
                && (node.Left < 0 || node.Left >= nodes.Count || node.Right < 0 || node.Right >= nodes.Count))
            {
                return null;
            }
            feature[i] = node.Feature;
            threshold[i] = node.Threshold;
            left[i] = node.Left;
            right[i] = node.Right;
            value[i] = node.Value;
        }

        return new BoostedTrees(
            featureSchemaVersion,
            columnCount,
            initialLogit,
            learningRate,
            mean,
            scale,
            Array.Empty<double>(),
            treeWeights.ToArray(),
            feature,
            threshold,
            left,
            right,
            value,
            roots.ToArray());
    }

    /// <summary>保存用にノードを平坦な配列で返す。</summary>
    public IReadOnlyList<TreeSplit> ToNodes()
    {
        var nodes = new TreeSplit[_treeFeature.Length];
        for (var i = 0; i < nodes.Length; i++)
        {
            nodes[i] = new TreeSplit(_treeFeature[i], _treeThreshold[i], _leftChild[i], _rightChild[i], _leafValue[i]);
        }

        return nodes;
    }

    /// <summary>学習する。条件を満たさない（例が少ない・片方のクラスだけ）なら null。</summary>
    public static BoostedTrees? Train(
        IReadOnlyList<SegmentMatrix> matrices,
        IReadOnlyList<bool[]> labels,
        IReadOnlyList<double[]> weights,
        double learningRate = DefaultLearningRate,
        int maximumTrees = MaximumTrees,
        int maximumDepth = MaximumDepth) =>
        Train(matrices, labels, weights, learningRate, maximumTrees, maximumDepth, MinimumExamples);

    /// <summary>
    /// 下限を変えて学習する。録画単位の交差検証では全体が <see cref="MinimumExamples"/> 本あっても
    /// 各折は 1 本少ないため、折の学習だけは下限を緩めて全折を評価できるようにする
    /// （<see cref="Trainer"/> の LOO-CV からだけ呼ぶ。公開の <see cref="Train"/> は
    /// <see cref="MinimumExamples"/> 固定のまま）。
    /// </summary>
    internal static BoostedTrees? Train(
        IReadOnlyList<SegmentMatrix> matrices,
        IReadOnlyList<bool[]> labels,
        IReadOnlyList<double[]> weights,
        double learningRate,
        int maximumTrees,
        int maximumDepth,
        int minimumExamples)
    {
        ArgumentNullException.ThrowIfNull(matrices);
        ArgumentNullException.ThrowIfNull(labels);
        ArgumentNullException.ThrowIfNull(weights);

        if (matrices.Count < minimumExamples) return null;
        if (matrices.Count != labels.Count || matrices.Count != weights.Count) return null;

        var dimension = FeatureBuilder.FeatureCount + 1;
        var values = new List<double[]>(2048);
        var targets = new List<double>(2048);
        var rowWeights = new List<double>(2048);
        var positives = 0.0;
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

                var vector = new double[dimension];
                var source = matrix[row];
                var copy = Math.Min(dimension, source.Count);
                for (var i = 0; i < copy; i++) vector[i] = source[i];

                var target = recordingLabels[row] ? 1.0 : 0.0;
                values.Add(vector);
                targets.Add(target);
                rowWeights.Add(weight);
                positives += target * weight;
                total += weight;
            }
        }

        if (values.Count == 0 || total <= 0) return null;
        if (!(positives > 0) || !(total - positives > 0)) return null;

        // ---- 標準化 ----
        var mean = new double[dimension];
        var scale = new double[dimension];
        for (var row = 0; row < values.Count; row++)
        {
            var weight = rowWeights[row];
            for (var i = 0; i < dimension; i++) mean[i] += values[row][i] * weight;
        }

        for (var i = 0; i < dimension; i++) mean[i] /= total;

        var variance = new double[dimension];
        for (var row = 0; row < values.Count; row++)
        {
            var weight = rowWeights[row];
            for (var i = 0; i < dimension; i++)
            {
                var delta = values[row][i] - mean[i];
                variance[i] += weight * delta * delta;
            }
        }

        for (var i = 0; i < dimension; i++)
        {
            var sigma = Math.Sqrt(variance[i] / total);
            scale[i] = sigma > 1e-9 ? sigma : 1.0;
        }

        var design = new double[values.Count][];
        for (var row = 0; row < values.Count; row++)
        {
            var vector = new double[dimension];
            for (var i = 0; i < dimension; i++) vector[i] = (values[row][i] - mean[i]) / scale[i];
            design[row] = vector;
        }

        // ---- ヒストグラム用のビンを 1 回だけ作る（木ごとに最小・最大を走査しない）----
        var featureMin = new double[dimension];
        var featureWidth = new double[dimension];
        var bins = new int[design.Length * dimension];
        for (var feature = 0; feature < dimension; feature++)
        {
            var minimum = double.PositiveInfinity;
            var maximum = double.NegativeInfinity;
            for (var row = 0; row < design.Length; row++)
            {
                var value = design[row][feature];
                if (value < minimum) minimum = value;
                if (value > maximum) maximum = value;
            }

            if (!(maximum - minimum > 1e-12))
            {
                featureMin[feature] = 0;
                featureWidth[feature] = 0;
                continue;
            }

            var width = (maximum - minimum) / Bins;
            featureMin[feature] = minimum;
            featureWidth[feature] = width;
            for (var row = 0; row < design.Length; row++)
            {
                bins[(row * dimension) + feature] = Math.Clamp((int)((design[row][feature] - minimum) / width), 0, Bins - 1);
            }
        }

        // ---- ブースティング ----
        var baseRate = Math.Clamp(positives / total, 0.01, 0.99);
        var initialLogit = Math.Log(baseRate / (1 - baseRate));
        var predictions = new double[design.Length];
        Array.Fill(predictions, initialLogit);

        var treeWeights = new List<double>(maximumTrees);
        var treeFeature = new List<int>();
        var treeThreshold = new List<double>();
        var leftChild = new List<int>();
        var rightChild = new List<int>();
        var leafValue = new List<double>();
        var roots = new List<int>(maximumTrees);
        var bestLoss = double.PositiveInfinity;
        var sinceImprovement = 0;

        for (var iteration = 0; iteration < maximumTrees; iteration++)
        {
            // 残差（ロジスティック損失の負の勾配）。
            var residuals = new double[design.Length];
            for (var row = 0; row < design.Length; row++)
            {
                residuals[row] = targets[row] - LogisticModel.Sigmoid(predictions[row]);
            }

            var tree = new TreeBuilder(bins, residuals, rowWeights.ToArray(), dimension, Bins, MinimumLeafWeight, featureMin, featureWidth);
            var root = tree.Build(maximumDepth);
            if (root < 0) break;

            // 木ごとのノード番号は 0 始まりなので、全体の配列へ足すときに先頭位置（offset）を加える。
            // 加えないと、2 本目以降の木も 1 本目のノードを指してしまう。
            var offset = treeFeature.Count;
            roots.Add(offset + root);
            for (var node = 0; node < tree.Feature.Count; node++)
            {
                treeFeature.Add(tree.Feature[node]);
                // 学習中の木はビン番号で分割している。保存・予測は「標準化した値」で比べるので、
                // ビン番号をそのビンの上端（の直前）の値へ換算して持つ。換算しないと、予測時に
                // ビン番号（0〜31）と標準化値（おおむね -3〜3）を比べてしまい、木が別物になる。
                treeThreshold.Add(tree.Feature[node] >= 0
                    ? StandardizedThreshold(tree.Feature[node], (int)tree.Threshold[node], featureMin, featureWidth)
                    : 0);
                leftChild.Add(tree.Left[node] >= 0 ? offset + tree.Left[node] : -1);
                rightChild.Add(tree.Right[node] >= 0 ? offset + tree.Right[node] : -1);
                leafValue.Add(tree.Value[node]);
            }

            treeWeights.Add(learningRate);

            // 予測を更新して損失を見る。
            var loss = 0.0;
            for (var row = 0; row < design.Length; row++)
            {
                var delta = tree.Evaluate(design[row], root) * learningRate;
                predictions[row] += delta;
                var probability = LogisticModel.Sigmoid(predictions[row]);
                loss += rowWeights[row] * LogLoss(targets[row], probability);
            }

            // 最初の 1 本は必ず「改善」とする（bestLoss が無限大のとき inf - inf = NaN になり、
            // 比較が常に偽になって 15 本で打ち切られていた）。
            var improved = double.IsPositiveInfinity(bestLoss)
                || loss < bestLoss - (bestLoss * MinimumRelativeImprovement);
            if (improved)
            {
                bestLoss = loss;
                sinceImprovement = 0;
            }
            else if (++sinceImprovement >= EarlyStoppingRounds)
            {
                break;
            }
        }

        if (roots.Count == 0) return null;

        return new BoostedTrees(
            FeatureBuilder.FeatureSetVersion,
            dimension,
            initialLogit,
            learningRate,
            mean,
            scale,
            Array.Empty<double>(),
            treeWeights.ToArray(),
            treeFeature.ToArray(),
            treeThreshold.ToArray(),
            leftChild.ToArray(),
            rightChild.ToArray(),
            leafValue.ToArray(),
            roots.ToArray());
    }

    private static double LogLoss(double target, double probability)
    {
        var p = Math.Clamp(probability, 1e-12, 1 - 1e-12);
        return -((target * Math.Log(p)) + ((1 - target) * Math.Log(1 - p)));
    }

    /// <summary>
    /// ビン番号の分割（ビン <paramref name="bin"/> 以下は左）を、標準化した値の閾値（以下は左）へ換算する。
    /// ビンの上端ちょうどの値は次のビンに入るので、上端の 1 つ手前の値を使う。
    /// </summary>
    private static double StandardizedThreshold(int feature, int bin, double[] featureMin, double[] featureWidth) =>
        Math.BitDecrement(featureMin[feature] + ((bin + 1) * featureWidth[feature]));

    /// <summary>1 本の木を組み立てる。ノードは配列で持ち、葉は feature = -1 で表す。</summary>
    private sealed class TreeBuilder
    {
        private readonly int[] _bins;
        private readonly double[] _targets;
        private readonly double[] _weights;
        private readonly int _dimension;
        private readonly int _binCount;
        private readonly double _minimumLeafWeight;
        private readonly double[] _featureMin;
        private readonly double[] _featureWidth;

        public TreeBuilder(
            int[] bins,
            double[] targets,
            double[] weights,
            int dimension,
            int binCount,
            double minimumLeafWeight,
            double[] featureMin,
            double[] featureWidth)
        {
            _bins = bins;
            _targets = targets;
            _weights = weights;
            _dimension = dimension;
            _binCount = binCount;
            _minimumLeafWeight = minimumLeafWeight;
            _featureMin = featureMin;
            _featureWidth = featureWidth;
        }

        public List<int> Feature { get; } = new();

        public List<double> Threshold { get; } = new();

        public List<int> Left { get; } = new();

        public List<int> Right { get; } = new();

        public List<double> Value { get; } = new();

        public int Build(int maximumDepth)
        {
            var indices = new int[_targets.Length];
            for (var i = 0; i < indices.Length; i++) indices[i] = i;
            return BuildNode(indices, 0, maximumDepth);
        }

        /// <summary>ノードの出力（葉の値＝残差の重み付き平均）。</summary>
        public double Evaluate(IReadOnlyList<double> row, int node)
        {
            while (Feature[node] >= 0)
            {
                var feature = Feature[node];
                var value = row[feature];
                var bin = _featureWidth[feature] > 0
                    ? Math.Clamp((int)((value - _featureMin[feature]) / _featureWidth[feature]), 0, _binCount - 1)
                    : 0;
                node = bin <= Threshold[node] ? Left[node] : Right[node];
            }

            return Value[node];
        }

        private int BuildNode(int[] indices, int depth, int maximumDepth)
        {
            var sum = 0.0;
            var weight = 0.0;
            foreach (var index in indices)
            {
                sum += _weights[index] * _targets[index];
                weight += _weights[index];
            }

            var leaf = NewNode(-1, 0, -1, -1, weight > 0 ? sum / weight : 0);

            if (depth >= maximumDepth || indices.Length < 2 || weight < 2 * _minimumLeafWeight) return leaf;

            var (bestFeature, bestBin, gain) = FindSplit(indices, sum, weight);
            if (bestFeature < 0 || !(gain > 0)) return leaf;

            // 分割（同じ走査順で決まる。決定的）。
            var left = new List<int>(indices.Length);
            var right = new List<int>(indices.Length);
            foreach (var index in indices)
            {
                var bin = _bins[(index * _dimension) + bestFeature];
                if (bin <= bestBin) left.Add(index);
                else right.Add(index);
            }

            if (left.Count == 0 || right.Count == 0) return leaf;

            var leftNode = BuildNode(left.ToArray(), depth + 1, maximumDepth);
            var rightNode = BuildNode(right.ToArray(), depth + 1, maximumDepth);
            return NewNode(bestFeature, bestBin, leftNode, rightNode, weight > 0 ? sum / weight : 0);
        }

        /// <summary>ヒストグラム分割。二乗誤差の減少量が最大の分割を選ぶ（同点は列番号の小さい方）。</summary>
        private (int Feature, int Bin, double Gain) FindSplit(int[] indices, double totalSum, double totalWeight)
        {
            if (totalWeight <= 0) return (-1, 0, 0);

            var bestFeature = -1;
            var bestBin = 0;
            var bestGain = 0.0;
            var parentMean = totalSum / totalWeight;
            var parentGain = totalWeight * parentMean * parentMean;

            var binSums = new double[_binCount];
            var binWeights = new double[_binCount];

            for (var feature = 0; feature < _dimension; feature++)
            {
                if (!(_featureWidth[feature] > 0)) continue;

                Array.Clear(binSums);
                Array.Clear(binWeights);
                foreach (var index in indices)
                {
                    var bin = _bins[(index * _dimension) + feature];
                    binSums[bin] += _weights[index] * _targets[index];
                    binWeights[bin] += _weights[index];
                }

                var leftSum = 0.0;
                var leftWeight = 0.0;
                for (var bin = 0; bin < _binCount - 1; bin++)
                {
                    leftSum += binSums[bin];
                    leftWeight += binWeights[bin];
                    var rightWeight = totalWeight - leftWeight;
                    if (leftWeight < _minimumLeafWeight || rightWeight < _minimumLeafWeight) continue;

                    var leftMean = leftSum / leftWeight;
                    var rightMean = (totalSum - leftSum) / rightWeight;
                    var gain = ((leftWeight * leftMean * leftMean) + (rightWeight * rightMean * rightMean)) - parentGain;

                    if (gain > bestGain + 1e-12)
                    {
                        bestGain = gain;
                        bestFeature = feature;
                        bestBin = bin;
                    }
                }
            }

            return bestFeature < 0 || bestGain <= 0 ? (-1, 0, 0) : (bestFeature, bestBin, bestGain);
        }

        private int NewNode(int feature, int bin, int left, int right, double value)
        {
            Feature.Add(feature);
            Threshold.Add(bin);
            Left.Add(left);
            Right.Add(right);
            Value.Add(value);
            return Feature.Count - 1;
        }
    }
}
