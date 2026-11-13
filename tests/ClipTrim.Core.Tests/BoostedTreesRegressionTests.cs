using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 層 B-2（勾配ブースティング木）の回帰試験。
/// </summary>
/// <remarks>
/// 以前は合成データで再現率 0%（ロジスティック回帰は 91%）だった。原因は 4 つ重なっていた:
/// (1) 早期打ち切りの判定が NaN（inf - inf）で常に偽になり 15 本で止まる、
/// (2) 損失の符号誤り、
/// (3) 2 本目以降の木の子ノード番号に先頭位置を足しておらず全部 1 本目の木を指す、
/// (4) 木の閾値がビン番号のまま保存され、予測時に標準化値と比べていた。
/// さらに (5) 保存した木は葉の子（-1）を不正と見なして読み戻せなかった。
/// </remarks>
public sealed class BoostedTreesRegressionTests
{
    private static (List<SegmentMatrix> Matrices, List<bool[]> Labels, List<double[]> Weights) Dataset(int count)
    {
        var samples = SyntheticRecording.Create(count, seed: 2026, secondsPerRecording: 90.0);
        var matrices = new List<SegmentMatrix>();
        var labels = new List<bool[]>();
        var weights = new List<double[]>();
        foreach (var sample in samples)
        {
            var features = FeatureBuilder.Build(sample.Signals);
            var matrix = SegmentMatrix.Create(features, null);
            var points = sample.Signals.Grid.Points;
            var mask = new bool[matrix.RowCount];
            for (var row = 0; row < mask.Length && row < points.Count; row++)
            {
                mask[row] = sample.Example.KeptRanges.Any(range => points[row] >= range.StartPts && points[row] < range.EndPts);
            }

            matrices.Add(matrix);
            labels.Add(mask);
            weights.Add(Enumerable.Repeat(1.0, mask.Length).ToArray());
        }

        return (matrices, labels, weights);
    }

    [Fact]
    public void 早期打ち切りで15本止まりにならず合成データを分けられる()
    {
        var (matrices, labels, weights) = Dataset(24);

        var trees = BoostedTrees.Train(matrices, labels, weights);

        Assert.NotNull(trees);
        Assert.True(trees!.TreeCount > BoostedTrees.EarlyStoppingRounds, "木の本数: " + trees.TreeCount);

        double positive = 0, negative = 0;
        var positiveCount = 0;
        var negativeCount = 0;
        var hit = 0;
        for (var i = 0; i < matrices.Count; i++)
        {
            var scores = trees.Score(matrices[i]);
            for (var row = 0; row < scores.Length; row++)
            {
                if (labels[i][row])
                {
                    positive += scores[row];
                    positiveCount++;
                    if (scores[row] >= 0.5) hit++;
                }
                else
                {
                    negative += scores[row];
                    negativeCount++;
                }
            }
        }

        var positiveMean = positive / positiveCount;
        var negativeMean = negative / negativeCount;
        Assert.True(positiveMean > negativeMean + 0.3, $"正例 {positiveMean:0.00} / 負例 {negativeMean:0.00}");
        Assert.True((double)hit / positiveCount >= 0.6, "しきい値 0.5 の正例再現率: " + ((double)hit / positiveCount));
    }

    [Fact]
    public void 保存した木を読み戻しても同じ確率を返す()
    {
        var (matrices, labels, weights) = Dataset(22);
        var trees = BoostedTrees.Train(matrices, labels, weights, maximumTrees: 40);
        Assert.NotNull(trees);

        // 葉の子ノードは -1。読み戻しで弾かれてはいけない（以前は常に null）。
        var restored = BoostedTrees.FromParts(
            trees!.FeatureSchemaVersion,
            trees.ColumnCount,
            trees.InitialLogit,
            trees.LearningRate,
            trees.Mean,
            trees.Scale,
            trees.ToNodes(),
            trees.Roots,
            trees.Weights);

        Assert.NotNull(restored);
        var original = trees.Score(matrices[0]);
        var roundTrip = restored!.Score(matrices[0]);
        Assert.Equal(original.Length, roundTrip.Length);
        for (var i = 0; i < original.Length; i++) Assert.Equal(original[i], roundTrip[i], 12);
    }

    [Fact]
    public void 木ごとの根は別々のノードを指す()
    {
        var (matrices, labels, weights) = Dataset(22);
        var trees = BoostedTrees.Train(matrices, labels, weights, maximumTrees: 10);

        Assert.NotNull(trees);
        Assert.True(trees!.TreeCount >= 2);
        // 2 本目以降の根が 1 本目と同じ番号に重なっていない（ノード番号に先頭位置を足している）。
        Assert.Equal(trees.Roots.Count, trees.Roots.Distinct().Count());
    }

    [Fact]
    public void 学習の候補としてもブースティング木が再現率を出す()
    {
        var samples = SyntheticRecording.Create(24, seed: 777, secondsPerRecording: 90.0);
        var result = Trainer.Train(
            Trainer.TrainingInput.From(
                samples.Select(sample => sample.Example).ToList(),
                samples.Select(sample => sample.Signals).ToList()),
            currentModel: null,
            now: new DateTimeOffset(2026, 11, 13, 9, 0, 0, TimeSpan.FromHours(9)),
            new TrainerOptions(MaximumTrees: 60));

        Assert.NotNull(result);
        var boosted = result!.Candidates.Single(candidate => candidate.Kind == TrainedModelKind.BoostedTrees);
        Assert.True(boosted.Metrics.ClipRecall >= 0.7, "層 B-2 の CV クリップ再現率: " + boosted.Metrics.ClipRecall);
    }
}
