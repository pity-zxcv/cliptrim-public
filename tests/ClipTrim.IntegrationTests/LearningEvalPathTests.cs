using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// CLI の <c>learn eval</c> が使う「保存済みの学習データを読んで学習する」経路を固定する
/// （docs/auto-cut-learning-plan.md §8 の CLI 行）。
/// </summary>
/// <remarks>
/// <para>
/// 学習例と特徴は<b>別々のファイル</b>に保存される（learning/examples と learning/features）。
/// 評価のときは SHA-256 で突き合わせ直すので、片方だけ欠けた記録が混ざると
/// 「学習例は 12 本あるのに学習は 3 本で回る」ような取り違えが起きる。
/// ここでは<b>実際にディスクへ書いて読み直す</b>ことで、その突き合わせを固定する。
/// </para>
/// <para>
/// 学習の質そのもの（再現率 ≥ 0.9）は
/// <c>tests/ClipTrim.Core.Tests/DecoderMinimumLengthTests.cs</c> が合成データで固定している。
/// こちらは「保存 → 読み直し → 学習」の配管が壊れていないことだけを見る。
/// </para>
/// </remarks>
public sealed class LearningEvalPathTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;

    public LearningEvalPathTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.LearningEval", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
        _examples = new LearningExampleStore(_paths);
        _features = new FeatureStore(_paths);
    }

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(_root)) Directory.Delete(_root, recursive: true);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
        }
    }

    [Fact]
    public void 保存した学習例と特徴を突き合わせて学習できる()
    {
        const int count = 12;
        for (var index = 0; index < count; index++)
        {
            var (example, signals) = Recording(index);
            _examples.Save(example);
            _features.Save(example.SourceSha256, signals);
        }

        // CLI の learn eval と同じ手順で読み直す。
        var all = _examples.LoadAll();
        var trainable = all.Where(example => example.IsTrainable).ToList();
        var paired = new List<LearningExample>();
        var signalsList = new List<BaseSignals>();
        var missing = 0;
        foreach (var example in trainable)
        {
            var stored = _features.TryLoad(example.SourceSha256);
            if (stored is null)
            {
                missing++;
                continue;
            }

            paired.Add(example);
            signalsList.Add(stored);
        }

        Assert.Equal(count, all.Count);
        Assert.Equal(count, trainable.Count);
        Assert.Equal(0, missing);
        Assert.Equal(count, paired.Count);

        // 特徴を読み直してもセグメント数が変わらない（保存形式の往復）。
        Assert.Equal(signalsList[0].Grid.Count, Recording(0).Signals.Grid.Count);
        Assert.Equal(signalsList[0].Header.VideoTimeBaseDenominator, Recording(0).Signals.Header.VideoTimeBaseDenominator);

        var result = Trainer.Train(Trainer.TrainingInput.From(paired, signalsList));
        Assert.NotNull(result);

        // 指標が出ていること（0 のままだと比較表が意味を持たない）。
        var metrics = result!.Model.Metrics;
        Assert.Equal(count, metrics.RecordingCount);
        Assert.InRange(metrics.ClipRecall, 0.0, 1.0);
        Assert.InRange(metrics.ClipPrecision, 0.0, 1.0);

        // 候補の比較表（層 A / 層 B-1）が出ていること。
        Assert.NotEmpty(result.Candidates);
        Assert.Contains(result.Candidates, candidate => candidate.Selected);
        Assert.All(result.Candidates, candidate => Assert.Equal(count, candidate.Metrics.RecordingCount));
        Assert.Equal(1, result.Candidates.Count(candidate => candidate.Selected));
    }

    [Fact]
    public void 特徴が欠けた学習例は評価から外れる()
    {
        const int count = 10;
        for (var index = 0; index < count; index++)
        {
            var (example, signals) = Recording(index);
            _examples.Save(example);
            // 1 本だけ特徴を書かない（M1 の記録が途中で落ちた状態）。
            if (index != 3) _features.Save(example.SourceSha256, signals);
        }

        var paired = 0;
        var missing = 0;
        foreach (var example in _examples.LoadAll())
        {
            if (!example.IsTrainable) continue;
            if (_features.TryLoad(example.SourceSha256) is null) missing++;
            else paired++;
        }

        Assert.Equal(count - 1, paired);
        Assert.Equal(1, missing);
    }

    [Fact]
    public void 学習から除外した録画は評価に使わない()
    {
        const int count = 10;
        for (var index = 0; index < count; index++)
        {
            var (example, signals) = Recording(index);
            _examples.Save(example);
            _features.Save(example.SourceSha256, signals);
        }

        var excluded = _examples.LoadAll()[0].SourceSha256;
        _examples.Update(excluded, current => current is null
            ? null
            : current with { ExcludedFromTraining = true, UpdatedAt = DateTimeOffset.UtcNow });

        var trainable = _examples.LoadAll().Where(example => example.IsTrainable).ToList();
        Assert.Equal(count - 1, trainable.Count);
        Assert.DoesNotContain(trainable, example => example.SourceSha256 == excluded);
    }

    [Fact]
    public void 学習例が足りないときの必要本数は層Bの下限()
    {
        // CLI は Trainer.MinimumRecordingsForTraining 本に満たないと「あと N 本」を出して終わる。
        Assert.Equal(LogisticModel.MinimumExamples, Trainer.MinimumRecordingsForTraining);
        Assert.True(Trainer.MinimumRecordingsForTraining > PositionPrior.MinimumExamples);
    }

    /// <summary>試験用の 1 本。前半 3 セグメントを「残す」にする。</summary>
    private static (LearningExample Example, BaseSignals Signals) Recording(int index)
    {
        const int count = 6;
        const int audioFrames = 8;
        var grid = new SegmentGrid(
            new[] { 16_000L, 32_000L, 48_000L, 64_000L, 80_000L },
            videoStartPts: 0,
            videoEndPts: 96_000L);

        var totalBytes = new long[count];
        var keyFrameBytes = new long[count];
        var maxFrameBytes = new int[count];
        var frameCount = new int[count];
        for (var segment = 0; segment < count; segment++)
        {
            var boost = segment < 3 ? 2.0 : 1.0;
            totalBytes[segment] = (long)(9_000 * boost);
            keyFrameBytes[segment] = (long)(100 * boost);
            maxFrameBytes[segment] = (int)(200 * boost);
            frameCount[segment] = 10;
        }

        var packetBytes = new long[count];
        var frameStartPts = new long[audioFrames];
        var rmsDb = new float[audioFrames];
        var peak = new float[audioFrames];
        var zeroCrossing = new float[audioFrames];
        var bandEnergy = new float[audioFrames * BaseSignalAudio.BandCount];
        var spectralFlux = new float[audioFrames];
        for (var segment = 0; segment < count; segment++) packetBytes[segment] = 4_000L;

        for (var frame = 0; frame < audioFrames; frame++)
        {
            frameStartPts[frame] = frame * 768L;
            var boost = frame < 5 ? 1.0 : 0.25;
            rmsDb[frame] = (float)(-40.0 + (10.0 * boost));
            peak[frame] = (float)(0.2 + (0.6 * boost));
            zeroCrossing[frame] = (float)(0.05 * boost);
            for (var band = 0; band < BaseSignalAudio.BandCount; band++)
            {
                bandEnergy[(frame * BaseSignalAudio.BandCount) + band] = (float)(-60.0 + (20.0 * boost) + band);
            }

            spectralFlux[frame] = frame == 0 ? 0f : (float)Math.Abs(rmsDb[frame] - rmsDb[frame - 1]) / 20f;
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
        var capturedAt = new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9));
        var header = new BaseSignalHeader(
            1,
            15_360,
            96_000L,
            "Replay 2026-11-07 15-13-" + index.ToString("00", System.Globalization.CultureInfo.InvariantCulture) + ".mp4",
            @"D:\obs",
            2560,
            1440,
            240,
            1,
            capturedAt);

        var signals = new BaseSignals(grid, header, video, new[] { audio });
        var sha = string.Concat(Enumerable.Repeat(
            index.ToString("x2", System.Globalization.CultureInfo.InvariantCulture), 32));
        var example = new LearningExample(
            sha,
            header.FileName,
            header.Directory,
            @"D:\obs|Replay *",
            BaseSignals.FeatureSchemaVersion,
            new[] { new LearningRange(0L, 48_000L) },
            Array.Empty<LearningCommit>(),
            ExcludedFromTraining: false,
            capturedAt,
            capturedAt);

        return (example, signals);
    }
}
