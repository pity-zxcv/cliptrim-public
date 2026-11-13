using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;
using ClipTrim.Desktop.Services;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 提案の非同期化・時間切れの伝え方・抽出の共有（docs/auto-cut-learning-plan.md §3・§4.2・§6.5、不変条件 I5・I7）。
/// </summary>
/// <remarks>
/// 以前は <c>SuggestAsync</c> が ffmpeg の音声デコードを同期で待ち（UI スレッドが数秒止まる）、
/// 時間切れも「提案なし」に化け、提案の抽出結果は捨てられて保存後にもう一度デコードされていた。
/// </remarks>
public sealed class LearningAsyncSuggestionTests : IDisposable
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(10);

    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;

    public LearningAsyncSuggestionTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.AsyncSuggestion", Guid.NewGuid().ToString("N"));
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

    /// <summary>学習例 12 本から実際にモデルを作って採用する。</summary>
    private async Task TrainModelAsync()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i));
            _features.Save(sha, Signals(i));
        }

        Assert.True(await new LearningTrainer(_examples, _features, _models).TrainOnceAsync());
        Assert.NotNull(_models.CurrentModelId());
    }

    private static PacketIndex Index(string name = "Replay.mp4", long size = 1000)
    {
        var timeBase = new TimeBase(1, 15360);
        var packets = new PacketEntry[10];
        for (var i = 0; i < packets.Length; i++)
        {
            packets[i] = new PacketEntry(i, i * 64L, i * 64L, 64, i * 1000L, 1000, i == 0 ? PacketFlags.Key : PacketFlags.None);
        }

        var descriptor = new StreamDescriptor(
            0, StreamKind.Video, "hevc", "hev1", timeBase, 640, "sha256:video",
            new VideoStreamInfo(2560, 1440, 2560, 1440, "yuv420p", "Main", 153, "tv", "bt709", "bt709", "bt709", "1:1", "16:9", false, "240/1", 1234),
            null, null, "VideoHandler", true);
        var source = new SourceIdentity(
            Path.Combine(@"D:\obs", name),
            "1A2B3C4D",
            "0123456789ABCDEF",
            size,
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            string.Empty);
        return new PacketIndex(source, new[] { new PacketTrack(descriptor, packets) }, new long[] { 0 }, new TimeBase(1, 384000));
    }

    [Fact]
    public async Task SuggestAsyncは呼び出しスレッドを塞がず未完了のTaskを返す()
    {
        await TrainModelAsync();
        var gate = new TaskCompletionSource<BaseSignals>(TaskCreationOptions.RunContinuationsAsynchronously);
        var callerThread = Environment.CurrentManagedThreadId;
        var extractThread = -1;
        var cache = new LearningSignalCache((_, _) =>
        {
            extractThread = Environment.CurrentManagedThreadId;
            return gate.Task;
        });
        var service = new LearningSuggestionService(_examples, _features, _models, signals: cache);

        // 同期で待つ実装なら gate が開くまで戻らないので、ここで時間切れになる。
        // （Task.Run だと内側の Task まで待ってしまうので、StartNew で外側だけ受ける。）
        var call = Task.Factory.StartNew(() => service.SuggestAsync("x", Index()), CancellationToken.None, TaskCreationOptions.None, TaskScheduler.Default);
        var finished = await Task.WhenAny(call, Task.Delay(Limit));
        Assert.Same(call, finished);

        var pending = await call;
        Assert.False(pending.IsCompleted, "抽出が終わるまで提案は完了しない");

        gate.SetResult(Signals(0));
        await pending.WaitAsync(Limit);
        Assert.NotEqual(callerThread, extractThread);
    }

    [Fact]
    public async Task 時間切れはnullではなくキャンセルとして伝える()
    {
        await TrainModelAsync();
        var gate = new TaskCompletionSource<BaseSignals>(TaskCreationOptions.RunContinuationsAsynchronously);
        var cache = new LearningSignalCache((_, _) => gate.Task);
        var service = new LearningSuggestionService(_examples, _features, _models, signals: cache);
        var index = Index();

        using var cts = new CancellationTokenSource(TimeSpan.FromMilliseconds(100));
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => service.SuggestAsync("x", index, cts.Token));

        // 待つのをやめただけ。抽出は続いていて、終われば次回に使い回される。
        var shared = cache.TryGet(index.Source);
        Assert.NotNull(shared);
        Assert.False(shared!.IsCompleted);
        gate.SetResult(Signals(0));
        await shared.WaitAsync(Limit);
    }

    [Fact]
    public async Task 抽出が失敗しても例外にせずnullを返す()
    {
        await TrainModelAsync();
        var cache = new LearningSignalCache((_, _) => throw new InvalidOperationException("ffmpeg が失敗"));
        var service = new LearningSuggestionService(_examples, _features, _models, signals: cache);

        var result = await service.SuggestAsync("x", Index()).WaitAsync(Limit);

        Assert.Null(result);
        Assert.Contains(service.Log, line => line.Contains("suggestion failed", StringComparison.Ordinal));
    }

    [Fact]
    public async Task ウォームアップの結果は保存時に再利用され抽出は1回だけ()
    {
        var index = Index();
        var calls = 0;
        var cache = new LearningSignalCache((_, _) =>
        {
            Interlocked.Increment(ref calls);
            return Task.FromResult(Signals(0));
        });
        var service = new LearningSuggestionService(_examples, _features, _models, signals: cache);
        var recorder = new LearningRecorder(_paths, null, (_, _) => Task.FromResult<PacketIndex?>(index), cache);
        var sha = HexSha(30);

        // 収集中（モデル無し）でも、開いた直後に抽出だけは始める。保存されない録画のためにディスクへは書かない。
        service.WarmUp(index);
        await cache.TryGet(index.Source)!.WaitAsync(Limit);
        Assert.Equal(0, _features.GetTotalBytes());
        Assert.False(_features.Exists(sha));

        // 保存すると完成済みの結果をそのまま書く（再抽出しない）。
        var source = index.Source with { Sha256 = sha };
        var plan = Plan(source, Clip(144_000, 320_000));
        await recorder.RecordCommitAsync(plan, Run(plan));
        await recorder.EnsureFeaturesPersistedAsync(source);

        Assert.Equal(1, Volatile.Read(ref calls));
        Assert.True(recorder.Features.Exists(sha));
    }

    [Fact]
    public async Task 保存の前に元動画を消されてもウォームアップ済みなら特徴が残る()
    {
        // 収集中は提案を求めないので、以前は保存するまで何も抽出しなかった。
        var index = Index();
        var cache = new LearningSignalCache((_, _) => Task.FromResult(Signals(1)));
        var recorder = new LearningRecorder(_paths, null, indexFactory: null, signalCache: cache);
        new LearningSuggestionService(_examples, _features, _models, signals: cache).WarmUp(index);
        await cache.TryGet(index.Source)!.WaitAsync(Limit);
        var sha = HexSha(31);
        var source = index.Source with { Sha256 = sha };

        // 索引を作れない（元動画が無い）状況でも、メモリにある結果から書ける。
        var plan = Plan(source, Clip(144_000, 320_000));
        await recorder.RecordCommitAsync(plan, Run(plan));
        await recorder.EnsureFeaturesPersistedAsync(source);

        Assert.True(recorder.Features.Exists(sha));
        Assert.True(recorder.IsTrainable(sha));
    }

    [Fact]
    public async Task 抽出キャッシュの件数には上限がある()
    {
        var cache = new LearningSignalCache((_, _) => Task.FromResult(Signals(0)));

        for (var i = 0; i < LearningSignalCache.MaximumEntries + 4; i++)
        {
            await cache.GetOrStart(Index("r" + i + ".mp4")).WaitAsync(Limit);
        }

        Assert.Equal(LearningSignalCache.MaximumEntries, cache.Count);
    }

    [Fact]
    public async Task 失敗した抽出はキャッシュに残らず次の要求でやり直す()
    {
        var calls = 0;
        var cache = new LearningSignalCache((_, _) =>
            Interlocked.Increment(ref calls) == 1
                ? throw new InvalidOperationException("1 回目は失敗")
                : Task.FromResult(Signals(0)));
        var index = Index();

        await Assert.ThrowsAsync<InvalidOperationException>(() => cache.GetOrStart(index));
        // 失敗の除去は継続で行うので、少し待つ。
        var deadline = DateTime.UtcNow + Limit;
        while (cache.Count > 0 && DateTime.UtcNow < deadline) await Task.Delay(10);

        var signals = await cache.GetOrStart(index).WaitAsync(Limit);
        Assert.NotNull(signals);
        Assert.Equal(2, calls);
    }

    private static ExportClip Clip(long start, long end, string name = "clip01.mp4") =>
        new(
            RangeId: Guid.NewGuid(),
            OutputFileName: name,
            DisplayName: null!,
            OrdinalInList: 1,
            VideoInPts: start,
            VideoOutPtsExclusive: end,
            VideoFrameCount: 10,
            Video: new VideoSelection(0, 0, 10, start, end),
            Audio: Array.Empty<AudioTrackSelection>(),
            SampleBytes: 1024,
            EstimatedBytes: 2048);

    private static ExportPlan Plan(SourceIdentity source, params ExportClip[] clips) =>
        new(
            PlanId: "plan-1",
            Source: source,
            IndexVersion: 1,
            EditRevision: 1,
            MovieTimeBase: new TimeBase(1, 15360),
            OutputDirectory: @"D:\obs\Clips",
            Clips: clips,
            CreatedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)));

    private static ExportRunResult Run(ExportPlan plan, bool allSucceeded = true) =>
        new(
            PlanId: plan.PlanId,
            Clips: plan.Clips.Select((clip, index) => new ExportClipResult(
                clip.RangeId,
                Path.Combine(plan.OutputDirectory, clip.OutputFileName),
                allSucceeded,
                2048,
                null,
                allSucceeded ? null : "failed",
                allSucceeded ? null : "保存に失敗")).ToList(),
            Cancelled: false,
            CompletedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 1, TimeSpan.FromHours(9)));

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
