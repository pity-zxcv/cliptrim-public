using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Desktop.Services;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 学習の 1 周（保存 → 記録 → 再学習 → モデル採用 → 提案）を通しで確認する
/// （docs/auto-cut-learning-plan.md §3・§5.4・§5.5）。
/// </summary>
/// <remarks>
/// これまで「記録」「モデル保存」「提案」が別々に実装され、
/// 実アプリでは 1 本も繋がっていなかった（モデルが読めず提案が常に無効、
/// ConfigureLearning の呼び出し元が無い、など）。この試験はその接続を固定する。
/// </remarks>
public sealed class LearningLoopTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;

    public LearningLoopTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.LearningLoop", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
        _examples = new LearningExampleStore(_paths);
        _features = new FeatureStore(_paths);
        _models = new ModelStore(_paths);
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
    public async Task 学習例をためて再学習するとモデルが採用され提案に使える()
    {
        // 1) 学習例と基礎信号を 12 本ためる（層 B-1 の下限 8 本を上回る）。
        var examples = new List<LearningExample>();
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            var example = Example(sha, i);
            _examples.Save(example);
            _features.Save(sha, Signals(i));
            examples.Add(example);
        }

        Assert.Equal(12, _examples.LoadAll().Count(example => example.IsTrainable));

        // 2) 再学習する。
        var trainer = new LearningTrainer(_examples, _features, _models);
        var ran = await trainer.TrainOnceAsync();

        Assert.True(ran, "学習が走る");
        var modelId = _models.CurrentModelId();
        Assert.NotNull(modelId);
        Assert.Single(_models.Generations());

        // 3) 採用したモデルは読み戻せる（これが以前は常に失敗していた）。
        var model = _models.TryLoad(modelId!);
        Assert.NotNull(model);
        Assert.True(model!.IsValid());
        Assert.Equal(modelId, model.ModelId);

        // 4) 提案サービスがモデルを拾える。
        var suggestions = new LearningSuggestionService(_examples, _features, _models);
        var status = suggestions.Current;
        Assert.Equal(modelId, status.ModelId);
        Assert.Equal(AutomationLevel.Collecting, status.Level);
        Assert.Contains("12", status.Summary);
    }

    [Fact]
    public async Task 学習例が足りなければモデルは作らない()
    {
        var sha = HexSha(15);
        _examples.Save(Example(sha, 0));
        _features.Save(sha, Signals(0));

        var trainer = new LearningTrainer(_examples, _features, _models);
        await trainer.TrainOnceAsync();

        Assert.Null(_models.CurrentModelId());
    }

    [Fact]
    public async Task 特徴が無い録画は学習から外れる()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i));
            // 特徴は保存しない（元動画が消えて作り直せない状態）。
        }

        var trainer = new LearningTrainer(_examples, _features, _models);
        await trainer.TrainOnceAsync();

        Assert.Null(_models.CurrentModelId());
    }

    [Fact]
    public async Task 巻き戻すと前のモデルに戻る()
    {
        var trainer = new LearningTrainer(_examples, _features, _models);
        var suggestions = new LearningSuggestionService(_examples, _features, _models);

        // モデル本体も保存する（鎖の ID だけあっても読み出せないと Current は null になる）。
        _models.Save(Model("model-1"));
        _models.AppendGeneration("model-1");
        _models.Save(Model("model-2"));
        _models.AppendGeneration("model-2");
        suggestions.InvalidateModel();

        Assert.Equal("model-2", suggestions.Current.ModelId);

        await suggestions.RollbackModelAsync();

        Assert.Equal("model-1", suggestions.Current.ModelId);
    }

    [Fact]
    public async Task 全消去で学習データもモデルも消える()
    {
        var sha = HexSha(26);
        _examples.Save(Example(sha, 0));
        _features.Save(sha, Signals(0));
        _models.Save(Model("model-1"));
        _models.AppendGeneration("model-1");

        var suggestions = new LearningSuggestionService(_examples, _features, _models);
        await suggestions.ForgetAllAsync();

        Assert.Empty(_examples.LoadAll());
        Assert.Empty(_models.Generations());
        Assert.Equal(AutomationLevel.Collecting, suggestions.Current.Level);
    }

    private static TrainedModel Model(string id) => new()
    {
        ModelId = id,
        CreatedAt = new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)),
        Kind = TrainedModelKind.PositionPrior,
        FeatureSchemaVersion = BaseSignals.FeatureSchemaVersion,
        ColumnCount = FeatureBuilder.FeatureCount + 1,
        Anchor = PositionAnchor.FromEnd,
        ExampleCount = 12,
        SourceSha256 = Array.Empty<string>(),
        Mean = Enumerable.Repeat(0.0, FeatureBuilder.FeatureCount).ToList(),
        Scale = Enumerable.Repeat(1.0, FeatureBuilder.FeatureCount).ToList(),
        Weights = Array.Empty<double>(),
        Decoder = DecoderParameters.Default,
        Metrics = EvaluationMetrics.Empty,
        BaselineMetrics = EvaluationMetrics.Empty,
    };

    /// <summary>試験用の 64 桁 hex SHA（0..25 を 2 桁で 32 回並べる）。</summary>
    private static string HexSha(int index) =>
        string.Concat(Enumerable.Repeat(index.ToString("x2", CultureInfo.InvariantCulture), 32));

    private static LearningExample Example(string sha, int seed)
    {
        var kept = new[] { new LearningRange(200_000, 400_000 + (seed * 10_000)) };
        var recordedAt = new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9));
        return new LearningExample(
            sha,
            "Replay 2026-11-07 15-13-25.mp4",
            @"D:\\obs",
            @"D:\\obs|Replay *-*-* *-*-*",
            BaseSignals.FeatureSchemaVersion,
            kept,
            Array.Empty<LearningCommit>(),
            ExcludedFromTraining: false,
            recordedAt,
            recordedAt.AddMinutes(seed));
    }

    private static BaseSignals Signals(int seed)
    {
        const int count = 6;
        const int audioFrames = 12;
        var grid = new SegmentGrid(
            new long[] { 16_000L, 32_000L, 48_000L, 64_000L, 80_000L },
            videoStartPts: 0,
            videoEndPts: 96_000L);

        var loud = seed % 2 == 0 ? 1.0 : 0.3;

        // 映像: セグメントごとのパケット統計。
        var totalBytes = new long[count];
        var keyFrameBytes = new long[count];
        var maxFrameBytes = new int[count];
        var frameCount = new int[count];
        for (var i = 0; i < count; i++)
        {
            // 前半 3 セグメントを「盛り上がり」にする（ラベルと対応させる）。
            var boost = i < 3 ? 2.0 : 1.0;
            totalBytes[i] = (long)(9_000 * boost * loud);
            keyFrameBytes[i] = (long)(100 * boost);
            maxFrameBytes[i] = (int)(200 * boost);
            frameCount[i] = 10;
        }

        // 音声: 50ms フレームの特徴。
        var packetBytes = new long[count];
        var frameStartPts = new long[audioFrames];
        var rmsDb = new float[audioFrames];
        var peak = new float[audioFrames];
        var zeroCrossing = new float[audioFrames];
        var bandEnergy = new float[audioFrames * BaseSignalAudio.BandCount];
        var spectralFlux = new float[audioFrames];
        for (var i = 0; i < count; i++) packetBytes[i] = (long)(4_000 * loud);

        for (var f = 0; f < audioFrames; f++)
        {
            frameStartPts[f] = f * 768L;
            var boost = f < 7 ? 1.0 : 0.25;
            rmsDb[f] = (float)(-40.0 + (10.0 * boost));
            peak[f] = (float)(0.2 + (0.6 * boost));
            zeroCrossing[f] = (float)(0.05 * boost);
            for (var band = 0; band < BaseSignalAudio.BandCount; band++)
            {
                bandEnergy[(f * BaseSignalAudio.BandCount) + band] = (float)(-60.0 + (20.0 * boost) + band);
            }

            spectralFlux[f] = f == 0 ? 0f : (float)Math.Abs(rmsDb[f] - rmsDb[f - 1]) / 20f;
        }

        var audio = new BaseSignalAudio(
            count,
            packetBytes,
            frameStartPts,
            768L,
            rmsDb,
            peak,
            zeroCrossing,
            bandEnergy,
            spectralFlux);

        var video = new BaseSignalVideo(count, totalBytes, keyFrameBytes, maxFrameBytes, frameCount);
        var header = new BaseSignalHeader(
            1,
            15_360,
            96_000L,
            "Replay 2026-11-07 15-13-25.mp4",
            @"D:\\obs",
            2560,
            1440,
            240,
            1,
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)));

        return new BaseSignals(grid, header, video, new[] { audio });
    }
}
