using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 学習の境界条件・採否・完全決定性の回帰試験（docs/auto-cut-learning-plan.md §5.5）。
/// </summary>
/// <remarks>
/// 録画単位の交差検証は各折が全体より 1 本少ない。下限ちょうどの本数でも全折が評価されること、
/// スキーマ版アップグレードで過去の学習例・現行モデルが正しく扱われること、
/// 並列化しても直列時と同じ結果になることを固定する。
/// </remarks>
public sealed class TrainerHardeningTests
{
    private static readonly DateTimeOffset Now = new(2026, 11, 13, 9, 0, 0, TimeSpan.FromHours(9));

    private static Trainer.TrainingInput Input(int count, int seed = 4242)
    {
        var samples = SyntheticRecording.Create(count, seed: seed, secondsPerRecording: 20.0);
        return Trainer.TrainingInput.From(
            samples.Select(sample => sample.Example).ToList(),
            samples.Select(sample => sample.Signals).ToList());
    }

    [Fact]
    public void ちょうど8本でも層B1の交差検証が全8録画で評価される()
    {
        var input = Input(LogisticModel.MinimumExamples);
        var result = Trainer.Train(
            input,
            currentModel: null,
            now: Now,
            new TrainerOptions(MaximumTrees: 30, EnableBoostedTrees: false));

        Assert.NotNull(result);
        // 以前は全体 8 本で学習できるのに各折が 7 本で Train が null を返し、
        // 録画数 0 の空評価が候補に載っていた。
        var logistic = Assert.Single(result!.Candidates, candidate => candidate.Kind == TrainedModelKind.Logistic);
        Assert.Equal(LogisticModel.MinimumExamples, logistic.Metrics.RecordingCount);
    }

    [Fact]
    public void ちょうど20本でも層B2の交差検証が全20録画で評価される()
    {
        var input = Input(BoostedTrees.MinimumExamples);
        var result = Trainer.Train(
            input,
            currentModel: null,
            now: Now,
            new TrainerOptions(MaximumTrees: 10));

        Assert.NotNull(result);
        var trees = Assert.Single(result!.Candidates, candidate => candidate.Kind == TrainedModelKind.BoostedTrees);
        Assert.Equal(BoostedTrees.MinimumExamples, trees.Metrics.RecordingCount);
    }

    [Fact]
    public void 旧スキーマ版の学習例も基礎信号から現行特徴で学習できる()
    {
        var samples = SyntheticRecording.Create(LogisticModel.MinimumExamples, seed: 5150, secondsPerRecording: 20.0);
        // 特徴量 v1 の時代に記録された学習例。基礎信号は加工前に近い形で保存してあるので、
        // FeatureBuilder が現在の v2 の特徴量を作り直せる。
        var examples = samples.Select(sample => sample.Example with { FeatureSchemaVersion = 1 }).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();
        var input = Trainer.TrainingInput.From(examples, signals);

        Assert.Equal(examples.Count, Trainer.Prepare(input).Count);

        var result = Trainer.Train(
            input,
            currentModel: null,
            now: Now,
            new TrainerOptions(MaximumTrees: 30, EnableBoostedTrees: false));

        Assert.NotNull(result);
        Assert.Equal(FeatureBuilder.FeatureSetVersion, result!.Model.FeatureSchemaVersion);
        Assert.True(result.Model.IsValid());
    }

    [Theory]
    [InlineData(0)]
    [InlineData(-1)]
    public void 不正なスキーマ版の学習例は学習から除外する(int version)
    {
        var samples = SyntheticRecording.Create(4, seed: 6161, secondsPerRecording: 20.0);
        var examples = samples.Select((sample, index) =>
            index == 0 ? sample.Example with { FeatureSchemaVersion = version } : sample.Example).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();

        var prepared = Trainer.Prepare(Trainer.TrainingInput.From(examples, signals));

        Assert.Equal(examples.Count - 1, prepared.Count);
        Assert.DoesNotContain(prepared, item => item.Example.FeatureSchemaVersion == version);
    }

    [Fact]
    public void 未来のスキーマ版の学習例は学習から除外する()
    {
        var future = FeatureBuilder.FeatureSetVersion + 1;
        var samples = SyntheticRecording.Create(4, seed: 6162, secondsPerRecording: 20.0);
        var examples = samples.Select((sample, index) =>
            index == 0 ? sample.Example with { FeatureSchemaVersion = future } : sample.Example).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();

        var prepared = Trainer.Prepare(Trainer.TrainingInput.From(examples, signals));

        Assert.Equal(examples.Count - 1, prepared.Count);
        Assert.DoesNotContain(prepared, item => item.Example.FeatureSchemaVersion == future);
    }

    [Fact]
    public void 旧スキーマの現行モデルは比較対象にせず新モデルを採用する()
    {
        var input = Input(LogisticModel.MinimumExamples, seed: 7777);
        var options = new TrainerOptions(MaximumTrees: 30, EnableBoostedTrees: false);

        var first = Trainer.Train(input, currentModel: null, now: Now, options);
        Assert.NotNull(first);

        // 旧スキーマのモデルは推論に使えない（IsValid が false）。再現率 0.99 の強い現行が
        // いても比較対象にしないので、新しい有効モデルは必ず採用される。
        var oldChampion = first!.Model with
        {
            FeatureSchemaVersion = FeatureBuilder.FeatureSetVersion - 1,
            Metrics = first.Model.Metrics with { ClipRecall = 0.99 },
        };
        Assert.False(oldChampion.IsValid());

        var result = Trainer.Train(input, oldChampion, Now, options);

        Assert.NotNull(result);
        Assert.True(result!.Accepted);
    }

    [Fact]
    public void 無効な現行モデルも比較対象にせず新モデルを採用する()
    {
        var input = Input(LogisticModel.MinimumExamples, seed: 8888);
        var options = new TrainerOptions(MaximumTrees: 30, EnableBoostedTrees: false);

        var first = Trainer.Train(input, currentModel: null, now: Now, options);
        Assert.NotNull(first);

        // 壊れたモデル（列数の齟齬で IsValid が false）も比較対象にしない。
        var brokenChampion = first!.Model with
        {
            ColumnCount = first.Model.ColumnCount + 1,
            Metrics = first.Model.Metrics with { ClipRecall = 0.99 },
        };
        Assert.False(brokenChampion.IsValid());

        var result = Trainer.Train(input, brokenChampion, Now, options);

        Assert.NotNull(result);
        Assert.True(result!.Accepted);
    }

    [Fact]
    public void 並列の交差検証は何度走らせても完全に同じ結果になる()
    {
        // 20 本（並列の閾値を超え、層 B-2 も候補に入る）。
        // 各回で係数・指標・復号パラメーター・候補の成績が一致すること。
        var input = Input(BoostedTrees.MinimumExamples, seed: 31337);
        var options = new TrainerOptions(MaximumTrees: 10);

        var first = Trainer.Train(input, currentModel: null, now: Now, options);
        Assert.NotNull(first);

        for (var run = 0; run < 2; run++)
        {
            var again = Trainer.Train(input, currentModel: null, now: Now, options);
            Assert.NotNull(again);

            Assert.Equal(first!.Model.ModelId, again!.Model.ModelId);
            Assert.Equal(first.Model.Kind, again.Model.Kind);
            Assert.Equal(first.Model.Anchor, again.Model.Anchor);
            Assert.Equal(first.Model.Metrics, again.Model.Metrics);
            Assert.Equal(first.Model.BaselineMetrics, again.Model.BaselineMetrics);
            Assert.Equal(first.Model.Decoder, again.Model.Decoder);
            Assert.Equal(first.Model.Mean, again.Model.Mean);
            Assert.Equal(first.Model.Scale, again.Model.Scale);
            Assert.Equal(first.Model.Weights, again.Model.Weights);
            Assert.Equal(first.Model.InitialLogit, again.Model.InitialLogit);
            Assert.Equal(first.Model.LearningRate, again.Model.LearningRate);
            Assert.Equal(first.Model.Nodes, again.Model.Nodes);
            Assert.Equal(first.Model.TreeRoots, again.Model.TreeRoots);
            Assert.Equal(first.Model.TreeWeights, again.Model.TreeWeights);
            Assert.Equal(first.Accepted, again.Accepted);

            Assert.Equal(first.Candidates.Count, again.Candidates.Count);
            for (var i = 0; i < first.Candidates.Count; i++)
            {
                Assert.Equal(first.Candidates[i].Kind, again.Candidates[i].Kind);
                Assert.Equal(first.Candidates[i].Metrics, again.Candidates[i].Metrics);
                Assert.Equal(first.Candidates[i].Decoder, again.Candidates[i].Decoder);
                Assert.Equal(first.Candidates[i].Selected, again.Candidates[i].Selected);
            }
        }
    }
}
