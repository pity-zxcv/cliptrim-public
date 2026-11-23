using System.Collections.Concurrent;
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
/// 終了時ライフサイクルの堅牢化（実行中の再学習予約・安全なキャンセル/Dispose、
/// 信号キャッシュの LRU と Dispose 競合）。
/// </summary>
/// <remarks>
/// <para>
/// 保存ごとの再学習は <see cref="LearningTrainer"/> の直列 1 本で走るが、以前は実行中に届いた
/// 要求を捨てていたため、連続保存の 2 本目以降が学習に反映されず取りこぼされていた。
/// ここでは「実行中の要求は最新データでの再学習を 1 回だけ予約する」契約と、
/// Dispose が実行中タスクと競合して <see cref="ObjectDisposedException"/> を起こさないことを固定する。
/// </para>
/// </remarks>
public sealed class DesktopLifecycleHardeningTests : IDisposable
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(20);

    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;

    public DesktopLifecycleHardeningTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.Lifecycle", Guid.NewGuid().ToString("N"));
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
    public async Task 実行中の学習要求は最新データで再学習される()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i));
            _features.Save(sha, Signals(i));
        }

        // 学習の途中（直列化の内側）をログで止める。
        var entered = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var release = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var logLines = new ConcurrentQueue<string>();
        var calls = 0;
        var trainer = new LearningTrainer(_examples, _features, _models)
        {
            Log = message =>
            {
                logLines.Enqueue(message);
                if (Interlocked.Increment(ref calls) == 1)
                {
                    entered.TrySetResult(true);
                    release.Task.GetAwaiter().GetResult();
                }
            },
        };

        var first = Task.Run(() => trainer.TrainOnceAsync());
        await entered.Task.WaitAsync(Limit);
        Assert.True(trainer.IsRunning);

        // 実行中に 2 本目の保存が終わる（新しい学習例と特徴が届く）。
        var added = HexSha(12);
        _examples.Save(Example(added, 12));
        _features.Save(added, Signals(12));

        // 実行中の要求は false を返すが、再学習の予約は残る。
        var second = await trainer.TrainOnceAsync();
        Assert.False(second);

        release.SetResult(true);
        Assert.True(await first.WaitAsync(Limit));

        var log = logLines.ToArray();
        Assert.Contains(log, line => line.Contains("やり直します", StringComparison.Ordinal));
        // 学習は 2 回走った（最初の 1 回 + 最新データでのやり直し 1 回）。
        Assert.Equal(2, log.Count(line => line.Contains("recall=", StringComparison.Ordinal)));
    }

    [Fact]
    public async Task データが変わっていなければ再学習の予約は省略される()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i));
            _features.Save(sha, Signals(i));
        }

        var entered = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var release = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var logLines = new ConcurrentQueue<string>();
        var calls = 0;
        var trainer = new LearningTrainer(_examples, _features, _models)
        {
            Log = message =>
            {
                logLines.Enqueue(message);
                if (Interlocked.Increment(ref calls) == 1)
                {
                    entered.TrySetResult(true);
                    release.Task.GetAwaiter().GetResult();
                }
            },
        };

        var first = Task.Run(() => trainer.TrainOnceAsync());
        await entered.Task.WaitAsync(Limit);

        // 実行中に要求だけ来る（データは変わっていない）。
        Assert.False(await trainer.TrainOnceAsync());
        Assert.False(await trainer.TrainOnceAsync());

        release.SetResult(true);
        Assert.True(await first.WaitAsync(Limit));

        var log = logLines.ToArray();
        // 変わらない入力で何度も学習しない（多重に走らない契約はそのまま）。
        Assert.Single(log, line => line.Contains("recall=", StringComparison.Ordinal));
        Assert.Contains(log, line => line.Contains("再学習を省略", StringComparison.Ordinal));
        Assert.Single(_models.Generations());
    }

    [Fact]
    public async Task Disposeは実行中の学習をキャンセルして待ってから終わる()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i));
            _features.Save(sha, Signals(i));
        }

        var entered = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var release = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var calls = 0;
        var trainer = new LearningTrainer(_examples, _features, _models)
        {
            Log = _ =>
            {
                if (Interlocked.Increment(ref calls) == 1)
                {
                    entered.TrySetResult(true);
                    release.Task.GetAwaiter().GetResult();
                }
            },
        };

        var first = Task.Run(() => trainer.TrainOnceAsync());
        await entered.Task.WaitAsync(Limit);

        var dispose = Task.Run(() => trainer.Dispose());
        // 実行中の学習が終わるまで Dispose は戻らない（ShutdownTimeout の範囲内で待つ）。
        await Task.Delay(200);
        Assert.False(dispose.IsCompleted);

        release.SetResult(true);
        await Task.WhenAll(first, dispose).WaitAsync(Limit);

        // 破棄後は何もしない（例外も出ない）。
        Assert.False(await trainer.TrainOnceAsync());
    }

    [Fact]
    public async Task 残ったままの学習があってもDisposeは解放競合で落ちない()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i));
            _features.Save(sha, Signals(i));
        }

        var entered = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var release = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var calls = 0;
        var trainer = new LearningTrainer(_examples, _features, _models)
        {
            // 終わらない学習を短い上限で諦める経路を試す。
            ShutdownTimeout = TimeSpan.FromMilliseconds(300),
            Log = _ =>
            {
                if (Interlocked.Increment(ref calls) == 1)
                {
                    entered.TrySetResult(true);
                    release.Task.GetAwaiter().GetResult();
                }
            },
        };

        var first = Task.Run(() => trainer.TrainOnceAsync());
        await entered.Task.WaitAsync(Limit);

        // 学習が残ったままタイムアウトで戻る。セマフォは破棄しない（実行中の finally が使う）。
        trainer.Dispose();

        release.SetResult(true);
        // 実行中側の finally の Release が ObjectDisposedException を出さずに走り切る。
        var ran = await first.WaitAsync(Limit);
        Assert.False(ran, "キャンセルは伝わるので採用には進まない");
    }

    [Fact]
    public async Task 直前に使った録画は古いものに先回りして追い出されない()
    {
        using var cache = new LearningSignalCache((_, _) => Task.FromResult(Signals(0)));
        var a = Index("a.mp4");
        var b = Index("b.mp4");
        var c = Index("c.mp4");
        var d = Index("d.mp4");

        await cache.GetOrStart(a).WaitAsync(Limit);
        await cache.GetOrStart(b).WaitAsync(Limit);
        await cache.GetOrStart(c).WaitAsync(Limit);

        // a を直近使用にする（FIFO なら a が一番古いまま）。
        Assert.NotNull(cache.TryGet(a.Source));

        await cache.GetOrStart(d).WaitAsync(Limit);

        Assert.NotNull(cache.TryGet(a.Source));
        Assert.Null(cache.TryGet(b.Source));
        Assert.NotNull(cache.TryGet(c.Source));
        Assert.NotNull(cache.TryGet(d.Source));
        Assert.Equal(LearningSignalCache.MaximumEntries, cache.Count);
    }

    [Fact]
    public async Task キャッシュのDisposeは実行中タスクと競合しない()
    {
        var started = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var gate = new TaskCompletionSource<BaseSignals>(TaskCreationOptions.RunContinuationsAsynchronously);
        var cache = new LearningSignalCache((_, _) =>
        {
            started.TrySetResult(true);
            return gate.Task;
        });

        var index = Index();
        var pending = cache.GetOrStart(index);
        await started.Task.WaitAsync(Limit);

        cache.Dispose();
        Assert.Equal(0, cache.Count);
        Assert.Null(cache.TryGet(index.Source));

        // 破棄後の新しい要求はキャンセルとして伝わる（落ちない）。
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => cache.GetOrStart(Index("late.mp4")));

        // 走っていた抽出はセマフォの破棄に潰されず、最後まで結果を返す。
        gate.SetResult(Signals(0));
        var signals = await pending.WaitAsync(Limit);
        Assert.NotNull(signals);
        cache.Dispose();
    }

    // ---- 補助 ----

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

    /// <summary>試験用の 64 桁 hex SHA（index を 2 桁で 32 回並べる）。</summary>
    private static string HexSha(int index) =>
        string.Concat(Enumerable.Repeat(index.ToString("x2", CultureInfo.InvariantCulture), 32));

    private static LearningExample Example(string sha, int seed)
    {
        var kept = new[] { new LearningRange(200_000, 400_000 + (seed * 10_000)) };
        var recordedAt = new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9));
        return new LearningExample(
            sha,
            "Replay 2026-11-07 15-13-25.mp4",
            @"D:\obs",
            @"D:\obs|Replay *-*-* *-*-*",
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
        var totalBytes = new long[count];
        var keyFrameBytes = new long[count];
        var maxFrameBytes = new int[count];
        var frameCount = new int[count];
        for (var i = 0; i < count; i++)
        {
            var boost = i < 3 ? 2.0 : 1.0;
            totalBytes[i] = (long)(9_000 * boost * loud);
            keyFrameBytes[i] = (long)(100 * boost);
            maxFrameBytes[i] = (int)(200 * boost);
            frameCount[i] = 10;
        }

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
            @"D:\obs",
            2560,
            1440,
            240,
            1,
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)));

        return new BaseSignals(grid, header, video, new[] { audio });
    }
}
