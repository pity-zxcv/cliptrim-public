using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Core.Tests;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 「学習 → モデル保存 → 読み戻し → 提案」の経路が、学習時の評価と同じ答えを返すこと。
/// </summary>
/// <remarks>
/// 層 B-2（ブースティング木）は長く「選ばれない」ままだったので、保存・読み戻しの経路は
/// 一度も実データで通っていなかった（葉の子ノードを不正と見なして読めない等）。
/// ここでは採用されたモデルをディスクへ書いて読み直し、提案サービスと同じ手順で採点する。
/// </remarks>
public sealed class LearningServingPathTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public LearningServingPathTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.ServingPath", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
    }

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(_root)) Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public void 採用したブースティング木を保存して読み戻しても提案できる()
    {
        var samples = SyntheticRecording.Create(24, seed: 777, secondsPerRecording: 90.0);
        var examples = samples.Select(sample => sample.Example).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();

        var result = Trainer.Train(
            Trainer.TrainingInput.From(examples, signals),
            currentModel: null,
            now: new DateTimeOffset(2026, 11, 13, 9, 0, 0, TimeSpan.FromHours(9)),
            new TrainerOptions(MaximumTrees: 60));
        Assert.NotNull(result);
        Assert.Equal(TrainedModelKind.BoostedTrees, result!.Model.Kind);

        var store = new ModelStore(_paths);
        store.Save(result.Model);
        store.AppendGeneration(result.Model.ModelId);
        var loaded = store.TryLoad(result.Model.ModelId);

        Assert.NotNull(loaded);
        Assert.True(loaded!.IsValid());
        Assert.NotNull(loaded.ToScorer());

        // 提案サービスと同じ手順（層 A を学習例から組み立て → 採点 → 復号）で、全録画を提案する。
        var prior = PositionPrior.Train(examples, signals).WithPreferredAnchor(loaded.Anchor);
        var hit = 0;
        var total = 0;
        for (var i = 0; i < samples.Count; i++)
        {
            var features = FeatureBuilder.Build(signals[i]);
            var secondsPerTick = (double)signals[i].Header.VideoTimeBaseNumerator / signals[i].Header.VideoTimeBaseDenominator;

            var served = loaded.Score(features, prior, secondsPerTick);
            var inMemory = result.Model.Score(features, prior, secondsPerTick);
            Assert.Equal(inMemory.Length, served.Length);
            for (var row = 0; row < served.Length; row++) Assert.Equal(inMemory[row], served[row], 9);

            var ranges = RangeDecoder.DecodeRanges(features, served, loaded.Decoder);
            foreach (var kept in examples[i].KeptRanges)
            {
                total++;
                if (ranges.Any(range => LearningRange.IoU(new LearningRange(range.StartPts, range.EndPtsExclusive), kept) >= 0.5)) hit++;
            }
        }

        Assert.True(total > 0);
        Assert.True((double)hit / total >= 0.7, $"提案が正解のクリップに当たった割合: {hit}/{total}");
    }
}
