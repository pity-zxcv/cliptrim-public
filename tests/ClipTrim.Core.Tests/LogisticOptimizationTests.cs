using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 層 B-1（ロジスティック回帰）の最適化が「学習できる」ことを固定する
/// （docs/auto-cut-learning-plan.md §5.3・§8）。
/// </summary>
/// <remarks>
/// <para>
/// 以前は素の IRLS で、特徴量が強く分離していると 1 ステップで発散し、係数が ±上限へ飛んで
/// <b>「すべて捨てる」に落ちていた</b>。ビルドも他の試験も通るのに、学習だけが
/// 無意味なモデルを返す状態だった（実測: 学習後の出力が kept 0.003 / drop 0.000）。
/// </para>
/// <para>
/// ここでは「特定の再現率」ではなく<b>最適化が分離を捉えているか</b>だけを見る。
/// 再現率の絶対値は特徴量と復号パラメーターに依存し、ここで固定すると脆い試験になるため。
/// </para>
/// </remarks>
public sealed class LogisticOptimizationTests
{
    [Fact]
    public void 学習後に残す側と捨てる側の確率が分かれる()
    {
        var samples = SyntheticRecording.Create(30, seed: 777, secondsPerRecording: 179.0, randomLabels: false);
        var examples = samples.Select(sample => sample.Example).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();
        var features = signals.Select(signal => FeatureBuilder.Build(signal)).ToList();

        var prior = PositionPrior.Train(examples, signals);
        var matrices = new List<SegmentMatrix>(signals.Count);
        var labels = new List<bool[]>(signals.Count);
        var weights = new List<double[]>(signals.Count);

        for (var i = 0; i < signals.Count; i++)
        {
            var grid = features[i].Context.Grid;
            var secondsPerTick = grid.SpanTicks > 0 ? features[i].Context.DurationSeconds / grid.SpanTicks : 0;
            matrices.Add(SegmentMatrix.Create(
                features[i],
                PositionPrior.ToLogOdds(prior.Scores(grid, secondsPerTick, PositionAnchor.FromEnd))));

            var mask = grid.BuildKeepMask(examples[i].KeptRanges.Select(range => (range.StartPts, range.EndPts)));
            labels.Add(mask);

            // 録画 1 本の合計 1・クラス重みで釣り合わせる（Trainer.BuildWeights と同じ考え方）。
            var kept = mask.Count(value => value);
            var dropped = mask.Length - kept;
            var rowWeights = new double[mask.Length];
            for (var s = 0; s < mask.Length; s++)
            {
                rowWeights[s] = (mask[s] ? 1.0 / Math.Max(kept, 1) : 1.0 / Math.Max(dropped, 1)) * 0.5;
            }

            weights.Add(rowWeights);
        }

        var model = LogisticModel.Train(matrices, labels, weights);
        Assert.NotNull(model);

        double keptSum = 0;
        double droppedSum = 0;
        var keptCount = 0;
        var droppedCount = 0;
        for (var i = 0; i < matrices.Count; i++)
        {
            var scores = model!.Score(matrices[i]);
            for (var s = 0; s < scores.Length; s++)
            {
                if (labels[i][s])
                {
                    keptSum += scores[s];
                    keptCount++;
                }
                else
                {
                    droppedSum += scores[s];
                    droppedCount++;
                }
            }
        }

        var keptMean = keptSum / Math.Max(keptCount, 1);
        var droppedMean = droppedSum / Math.Max(droppedCount, 1);

        // 発散していた頃は kept 0.003 / drop 0.000（＝全部捨てる）だった。
        Assert.True(keptMean > droppedMean + 0.2,
            $"残す側の平均確率が捨てる側を上回らない: kept={keptMean:F3} drop={droppedMean:F3}");
        Assert.True(keptMean > 0.3, "残す側の平均確率が低すぎる: " + keptMean.ToString("F3"));
    }

    [Fact]
    public void 陰性対照では分離しない()
    {
        // 正解をランダムに振ったデータ。信号とラベルの対応が無いので分離できない
        // （漏洩・過学習の検出。計画書 §8）。
        var samples = SyntheticRecording.Create(30, seed: 777, secondsPerRecording: 179.0, randomLabels: true);
        var examples = samples.Select(sample => sample.Example).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();
        var features = signals.Select(signal => FeatureBuilder.Build(signal)).ToList();

        var prior = PositionPrior.Train(examples, signals);
        var matrices = new List<SegmentMatrix>(signals.Count);
        var labels = new List<bool[]>(signals.Count);
        var weights = new List<double[]>(signals.Count);

        for (var i = 0; i < signals.Count; i++)
        {
            var grid = features[i].Context.Grid;
            var secondsPerTick = grid.SpanTicks > 0 ? features[i].Context.DurationSeconds / grid.SpanTicks : 0;
            matrices.Add(SegmentMatrix.Create(
                features[i],
                PositionPrior.ToLogOdds(prior.Scores(grid, secondsPerTick, PositionAnchor.FromEnd))));

            var mask = grid.BuildKeepMask(examples[i].KeptRanges.Select(range => (range.StartPts, range.EndPts)));
            labels.Add(mask);
            var rowWeights = new double[mask.Length];
            for (var s = 0; s < mask.Length; s++) rowWeights[s] = 1.0 / mask.Length;
            weights.Add(rowWeights);
        }

        var model = LogisticModel.Train(matrices, labels, weights);
        Assert.NotNull(model);

        double keptSum = 0;
        double droppedSum = 0;
        var keptCount = 0;
        var droppedCount = 0;
        for (var i = 0; i < matrices.Count; i++)
        {
            var scores = model!.Score(matrices[i]);
            for (var s = 0; s < scores.Length; s++)
            {
                if (labels[i][s])
                {
                    keptSum += scores[s];
                    keptCount++;
                }
                else
                {
                    droppedSum += scores[s];
                    droppedCount++;
                }
            }
        }

        var keptMean = keptSum / Math.Max(keptCount, 1);
        var droppedMean = droppedSum / Math.Max(droppedCount, 1);

        // 対応が無いので大きな差は出ない。差が大きいままなら特徴のリークを疑う。
        Assert.True(keptMean - droppedMean < 0.25,
            $"陰性対照で分離してしまった（漏洩の疑い）: kept={keptMean:F3} drop={droppedMean:F3}");
    }
}
