using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text.Json;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Playback;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

/// <summary>
/// mpv の JSON IPC を実素材で往復させる試験。CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。
/// HWND を渡さず --vo=null --ao=null で起動するため、再生ウィンドウ無しで検証できる。
/// </summary>
[Collection(MediaIntegrationCollection.Name)]
public sealed class MpvPlaybackControllerTests
{
    private static readonly TimeSpan SeekTolerance = TimeSpan.FromMilliseconds(60);

    private readonly ITestOutputHelper _output;

    public MpvPlaybackControllerTests(ITestOutputHelper output) => _output = output;

    [Fact]
    public async Task Mpv_ヘッドレスで起動しloadfileとseekと位置が往復する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var videoTimeBase = new TimeBase(1, 15360);
        var options = MpvLaunchOptions.Headless();
        await using var controller = new MpvPlaybackController(options, videoTimeBase);
        var positions = new ConcurrentQueue<PlaybackPosition>();
        var states = new ConcurrentQueue<PlaybackState>();
        controller.PositionChanged += (_, position) => positions.Enqueue(position);
        controller.StateChanged += (_, state) => states.Enqueue(state);

        var started = Stopwatch.StartNew();
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 0, paused: true);
        started.Stop();

        _output.WriteLine($"load_ms={started.ElapsedMilliseconds} pid={controller.ProcessId} pipe={controller.PipePath}");
        _output.WriteLine($"state={controller.State}");

        Assert.Equal(PlaybackState.Paused, controller.State);
        Assert.NotNull(controller.ProcessId);
        Assert.Contains(PlaybackState.Loading, states);

        var width = await controller.GetVideoWidthAsync();
        var height = await controller.GetVideoHeightAsync();
        var diagnostics = await controller.GetDiagnosticsAsync();
        _output.WriteLine($"width={width} height={height}");
        _output.WriteLine($"hwdec={diagnostics.HwdecCurrent} gpuContext={diagnostics.GpuContext} vo={diagnostics.VideoOutput} version={diagnostics.MpvVersion}");

        Assert.Equal(2560, width);
        Assert.Equal(1440, height);
        Assert.False(string.IsNullOrWhiteSpace(diagnostics.MpvVersion));
        Assert.Contains("0.42", diagnostics.MpvVersion);
        // HWND 無しのため --hwdec=no。D3D11VA の確認は Desktop ホスト側で行う。
        Assert.False(diagnostics.UsesHardwareDecode);

        // 安全境界 144000 tick = 9.375 秒へ正確に移動できる。
        await controller.SeekAsync(144000);
        var afterSeek = await controller.GetTimePositionSecondsAsync();
        _output.WriteLine($"afterSeek={afterSeek}");
        Assert.NotNull(afterSeek);
        Assert.Equal(9.375, afterSeek!.Value, 2);

        var seekPosition = WaitForPosition(positions, 144000);
        Assert.NotNull(seekPosition);
        Assert.Equal(144000, seekPosition!.VideoPts);
        Assert.Equal(9.375, seekPosition.MediaSeconds, 2);
        Assert.Equal(videoTimeBase, seekPosition.VideoTimeBase);

        // コマ送りで隣のフレーム（144064 tick）へ進み、戻せる。
        await controller.StepFramesAsync(1);
        var afterStep = await controller.GetTimePositionSecondsAsync();
        _output.WriteLine($"afterStep={afterStep}");
        Assert.NotNull(afterStep);
        Assert.Equal(9.379166, afterStep!.Value, 4);

        await controller.StepFramesAsync(-1);
        var afterBack = await controller.GetTimePositionSecondsAsync();
        _output.WriteLine($"afterBackStep={afterBack}");
        Assert.NotNull(afterBack);
        Assert.Equal(9.375, afterBack!.Value, 4);

        // 位置は索引の PTS として返る（144000 tick ちょうど）。
        var stepPosition = positions.ToArray().LastOrDefault(p => Math.Abs(p.MediaSeconds - 9.379166) < 0.0005);
        if (stepPosition is not null) Assert.Equal(144064, stepPosition.VideoPts);

        Assert.True(await controller.IsResponsiveAsync(TimeSpan.FromSeconds(2)));
    }

    [Fact]
    public async Task Mpv_速度とループと一時停止を切り替えられる()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);

        await controller.SetSpeedAsync(2.0);
        var doubled = await controller.GetSpeedAsync();
        Assert.NotNull(doubled);
        Assert.Equal(2.0, doubled!.Value, 3);

        await controller.SetSpeedAsync(0.25);
        var quarter = await controller.GetSpeedAsync();
        Assert.NotNull(quarter);
        Assert.Equal(0.25, quarter!.Value, 3);

        await controller.SetLoopAsync(true, 144000, 320000);
        var loop = await controller.GetLoopPointsAsync();
        _output.WriteLine($"loopA={loop.Start} loopB={loop.End}");
        Assert.Equal(9.375, loop.Start!.Value, 2);
        Assert.Equal(320000.0 / 15360.0, loop.End!.Value, 2);

        await controller.SetLoopAsync(false, 0, 0);
        var cleared = await controller.GetLoopPointsAsync();
        Assert.Null(cleared.Start);
        Assert.Null(cleared.End);

        await controller.PlayAsync();
        Assert.Equal(PlaybackState.Playing, controller.State);
        Assert.True(await controller.GetPausedAsync() == false);

        await controller.TogglePauseAsync();
        Assert.Equal(PlaybackState.Paused, controller.State);
        Assert.True(await controller.GetPausedAsync() == true);
    }

    [Fact]
    public async Task Mpv_音声トラックをffprobeのストリーム番号で切り替えられる()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 0, paused: true);

        var trackList = await controller.GetTrackListAsync();
        Assert.NotNull(trackList);
        using var trackListDocument = JsonDocument.Parse(trackList!);
        Assert.Equal(JsonValueKind.Array, trackListDocument.RootElement.ValueKind);
        foreach (var track in trackListDocument.RootElement.EnumerateArray())
        {
            _output.WriteLine("track: " + track.GetRawText());
        }

        // 本素材の音声は ffprobe のストリーム 1。mpv の track id とは別物なので qt の対応付けを確認する。
        await controller.SetAudioTrackAsync(1);
        var aid = await controller.GetAidAsync();
        _output.WriteLine($"aid after set stream 1 = {aid}");
        Assert.NotNull(aid);
        Assert.NotEqual("no", aid);

        // mpv の aid は「指定値」ではなく「確定したトラック」を返すため、auto 指定でも id が返る。
        // ここでは auto が no（音声なし）にならないことだけを確認する。
        await controller.SetAudioTrackAsync(null);
        var auto = await controller.GetAidAsync();
        _output.WriteLine($"aid after auto = {auto}");
        Assert.NotNull(auto);
        Assert.NotEqual("no", auto);

        // 存在しない音声ストリームを指定したら no にする。
        await controller.SetAudioTrackAsync(99);
        Assert.Equal("no", await controller.GetAidAsync());
    }

    [Fact]
    public async Task Mpv_異常終了からRestartで復旧できる()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        var failures = new ConcurrentQueue<PlaybackState>();
        controller.StateChanged += (_, state) => failures.Enqueue(state);

        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);
        var firstPid = controller.ProcessId;

        var restartStopwatch = Stopwatch.StartNew();
        await controller.RestartAsync();
        restartStopwatch.Stop();
        var secondPid = controller.ProcessId;
        _output.WriteLine($"restart_ms={restartStopwatch.ElapsedMilliseconds} firstPid={firstPid} secondPid={secondPid}");

        Assert.NotNull(secondPid);
        Assert.NotEqual(firstPid, secondPid);
        Assert.Equal(PlaybackState.Paused, controller.State);

        var resumed = await controller.GetTimePositionSecondsAsync();
        _output.WriteLine($"resumed={resumed}");
        Assert.NotNull(resumed);
        Assert.Equal(9.375, resumed!.Value, 2);
    }

    [Fact]
    public async Task Mpv_CPUデコードへ切り替えて再起動し位置へ戻る()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);
        var firstPid = controller.ProcessId;
        Assert.True(controller.UsesHardwareDecode);
        Assert.Equal("d3d11va", controller.LaunchOptions.HwdecMode);

        var stopwatch = Stopwatch.StartNew();
        var switched = await controller.RestartWithoutHardwareDecodeAsync();
        stopwatch.Stop();
        var secondPid = controller.ProcessId;
        _output.WriteLine($"switched={switched} restart_ms={stopwatch.ElapsedMilliseconds} firstPid={firstPid} secondPid={secondPid} hwdec={controller.LaunchOptions.HwdecMode}");

        Assert.True(switched);
        Assert.NotNull(secondPid);
        Assert.NotEqual(firstPid, secondPid);
        Assert.False(controller.UsesHardwareDecode);
        Assert.Equal("no", controller.LaunchOptions.HwdecMode);
        Assert.Equal(PlaybackState.Paused, controller.State);

        var resumed = await controller.GetTimePositionSecondsAsync();
        _output.WriteLine($"resumed={resumed}");
        Assert.NotNull(resumed);
        Assert.Equal(9.375, resumed!.Value, 2);

        // 既に CPU 設定なので切り替えるものが無く false。
        Assert.False(await controller.RestartWithoutHardwareDecodeAsync());
    }

    [Fact]
    public async Task Mpv_Disposeでmpvのプロセスを残さない()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 0, paused: true);
        var processId = controller.ProcessId;
        Assert.NotNull(processId);

        await controller.DisposeAsync();

        // 終了後は孤児プロセスが残らない。
        var exited = false;
        for (var i = 0; i < 40; i++)
        {
            if (!IsProcessAlive(processId!.Value))
            {
                exited = true;
                break;
            }

            await Task.Delay(100);
        }

        _output.WriteLine($"pid={processId} exited={exited}");
        Assert.True(exited, $"mpv のプロセス {processId} が残っています。");
        Assert.Equal(PlaybackState.Disposed, controller.State);
    }

    [Fact]
    public async Task Mpv_存在しないファイルは失敗として通知する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        var states = new ConcurrentQueue<PlaybackState>();
        controller.StateChanged += (_, state) => states.Enqueue(state);

        await Assert.ThrowsAsync<MediaInputException>(() =>
            controller.LoadAsync(Path.Combine(Path.GetTempPath(), "cliptrim-no-such-" + Guid.NewGuid().ToString("N") + ".mp4"), 0, paused: true));
        Assert.Equal(PlaybackState.Idle, controller.State);
    }

[Fact]
    public async Task Mpv_IPCが切れたら次のコマンドで自動再接続する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);

        var firstPid = controller.ProcessId;
        Assert.NotNull(firstPid);
        var before = await controller.GetTimePositionSecondsAsync();
        Assert.NotNull(before);
        _output.WriteLine($"before pid={firstPid} timePos={before:0.######} state={controller.State}");

        // mpv を強制終了して IPC を壊す（クライアントは Dispose しない = 異常終了の再現）。
        using (var process = Process.GetProcessById(firstPid!.Value))
        {
            process.Kill();
            process.WaitForExit(5000);
        }

        // 読み取りループが終わって接続が使用不可になるのを待つ。
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(5);
        while (DateTime.UtcNow < deadline && await controller.IsResponsiveAsync(TimeSpan.FromMilliseconds(100)))
        {
            await Task.Delay(20);
        }

        // 次のコマンドで自動再接続し、元のコマンドを再試行して成功するはず。
        var stopwatch = Stopwatch.StartNew();
        var after = await controller.GetTimePositionSecondsAsync().WaitAsync(TimeSpan.FromSeconds(20));
        stopwatch.Stop();
        var secondPid = controller.ProcessId;

        _output.WriteLine($"after pid={secondPid} timePos={after:0.######} state={controller.State} autoReconnects={controller.AutoReconnectCount} elapsed_ms={stopwatch.ElapsedMilliseconds}");

        Assert.NotNull(secondPid);
        Assert.NotEqual(firstPid, secondPid);
        Assert.Equal(1, controller.AutoReconnectCount);
        // mpv のプロセスが終わっているので、軽量復旧ではなく重量復旧（プロセス作り直し）になる。
        Assert.Equal(PlaybackRecoveryKind.ProcessRestart, controller.LastRecoveryKind);
        Assert.NotNull(after);
        Assert.Equal(before!.Value, after!.Value, 2);
        Assert.NotEqual(PlaybackState.Failed, controller.State);

        // 再接続後も通常の操作が続けられる。
        await controller.SetSpeedAsync(2.0);
        var speed = await controller.GetSpeedAsync();
        Assert.Equal(2.0, speed!.Value, 3);
    }

    [Fact]
    public async Task Mpv_get_propertyの往復100回を実測する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 0, paused: true);

        const int iterations = 100;
        var samples = new List<double>(iterations);
        var failures = 0;
        for (var i = 0; i < iterations; i++)
        {
            var stopwatch = Stopwatch.StartNew();
            var value = await controller.GetTimePositionSecondsAsync();
            stopwatch.Stop();
            if (value is null) failures++;
            samples.Add(stopwatch.Elapsed.TotalMilliseconds);
        }

        samples.Sort();
        static double Percentile(IReadOnlyList<double> sorted, double fraction)
        {
            var index = (int)Math.Ceiling(fraction * sorted.Count) - 1;
            return sorted[Math.Clamp(index, 0, sorted.Count - 1)];
        }

        var p50 = Percentile(samples, 0.50);
        var p95 = Percentile(samples, 0.95);
        var max = samples[^1];
        var mean = samples.Average();
        _output.WriteLine($"roundTrips={iterations} failures={failures} p50_ms={p50:0.000} p95_ms={p95:0.000} max_ms={max:0.000} mean_ms={mean:0.000}");

        Assert.Equal(0, failures);
        Assert.Equal(0, controller.AutoReconnectCount);

        // 期限（既定 2 秒）の追加コストが通常経路に乗っていないことの目安。
        Assert.True(p50 < 20.0, $"往復の中央値が {p50:0.0} ms です。IPC に余計な待ちが入っています。");
        Assert.True(p95 < 100.0, $"往復の p95 が {p95:0.0} ms です。");
    }

[Fact]
    public async Task Mpv_短時間に再び切断されたら自動再接続を控えて失敗を通知する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);

        // 1 回目: mpv を落として次のコマンドで自動再接続させる。
        KillProcess(controller.ProcessId);
        await WaitUntilBrokenAsync(controller);
        var recovered = await controller.GetTimePositionSecondsAsync().WaitAsync(TimeSpan.FromSeconds(20));
        Assert.NotNull(recovered);
        Assert.Equal(1, controller.AutoReconnectCount);
        var pidAfterFirst = controller.ProcessId;
        _output.WriteLine($"first_recovery pid={pidAfterFirst} autoReconnects={controller.AutoReconnectCount}");

        // 2 回目: クールダウン（10 秒）内にまた落とす。作り直しを繰り返さず失敗を通知する。
        // 失敗してよい要求（プロパティ取得）は null を返すため、例外を確認するには
        // 失敗してはいけない操作（速度変更）で呼ぶ。
        KillProcess(controller.ProcessId);
        await WaitUntilBrokenAsync(controller);
        var stopwatch = Stopwatch.StartNew();
        var exception = await Record.ExceptionAsync(() =>
            controller.SetSpeedAsync(1.5).WaitAsync(TimeSpan.FromSeconds(20)));
        stopwatch.Stop();

        _output.WriteLine($"second_elapsed_ms={stopwatch.ElapsedMilliseconds} state={controller.State} autoReconnects={controller.AutoReconnectCount}");
        _output.WriteLine("failure=" + controller.LastFailureMessage);

        Assert.IsType<MediaToolException>(exception);
        Assert.Equal(1, controller.AutoReconnectCount);
        Assert.Equal(PlaybackState.Failed, controller.State);
        Assert.Contains("繰り返し切断", controller.LastFailureMessage!);
        Assert.True(stopwatch.Elapsed < TimeSpan.FromSeconds(5), $"失敗の通知まで {stopwatch.ElapsedMilliseconds} ms かかっています。");

        // 利用者が明示的に再起動すれば復旧できる。
        await controller.RestartAsync();
        Assert.NotEqual(PlaybackState.Failed, controller.State);
        var position = await controller.GetTimePositionSecondsAsync();
        Assert.NotNull(position);
    }

[Fact]
    public async Task Mpv_接続だけ壊れたときはクライアント再接続だけで復帰する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        await using var controller = new MpvPlaybackController(MpvLaunchOptions.Headless(), new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);

        var processId = controller.ProcessId;
        Assert.NotNull(processId);
        var before = await controller.GetTimePositionSecondsAsync();
        Assert.NotNull(before);

        // mpv はそのままに、IPC 接続だけを使用不可にする。
        Assert.True(controller.SimulateConnectionBroken("試験: 接続だけ壊す"));

        var stopwatch = Stopwatch.StartNew();
        var after = await controller.GetTimePositionSecondsAsync().WaitAsync(TimeSpan.FromSeconds(20));
        stopwatch.Stop();

        _output.WriteLine($"recovery_ms={stopwatch.Elapsed.TotalMilliseconds:0.0} kind={controller.LastRecoveryKind} pid_before={processId} pid_after={controller.ProcessId} before={before:0.######} after={after:0.######}");

        // 軽量復旧（クライアントだけ作り直し）で復帰し、プロセスは変わらない。
        Assert.Equal(PlaybackRecoveryKind.ClientReconnect, controller.LastRecoveryKind);
        Assert.Equal(processId, controller.ProcessId);
        Assert.NotNull(after);

        // シークし直していないので再生位置は保たれる。
        Assert.Equal(before!.Value, after!.Value, 3);
        Assert.NotEqual(PlaybackState.Failed, controller.State);
        Assert.True(
            stopwatch.Elapsed < TimeSpan.FromMilliseconds(100),
            $"クライアント再接続に {stopwatch.Elapsed.TotalMilliseconds:0.0} ms かかりました（目標 30 ms 未満）。");

        // 復帰後も通常の操作が続けられる。
        await controller.SetSpeedAsync(2.0);
        var speed = await controller.GetSpeedAsync();
        Assert.Equal(2.0, speed!.Value, 3);
    }

    [Fact]
    public async Task Mpv_プロセスを一時停止すると書き込み段階で期限切れになり復旧できる()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var options = MpvLaunchOptions.Headless() with { RequestTimeout = TimeSpan.FromMilliseconds(600) };
        await using var controller = new MpvPlaybackController(options, new TimeBase(1, 15360));
        await controller.LoadAsync(MediaTestEnvironment.SamplePath, 144000, paused: true);

        var processId = controller.ProcessId;
        Assert.NotNull(processId);
        var before = await controller.GetTimePositionSecondsAsync();
        Assert.NotNull(before);

        // 復旧に隠されずに段階を観測したいので、いったん自動復旧を止める。
        controller.AutoRecoveryEnabled = false;

        if (!NativeProcessControl.TrySuspend(processId!.Value, out var suspendError))
        {
            _output.WriteLine("SKIP: mpv を一時停止できませんでした: " + suspendError);
            controller.AutoRecoveryEnabled = true;
            return;
        }

        try
        {
            // 全スレッド停止中の mpv はパイプを読まない。1 MiB の要求は書き込みで詰まる。
            var largeArgument = new string('x', 1024 * 1024);
            var writeStopwatch = Stopwatch.StartNew();
            var exception = await Record.ExceptionAsync(() =>
                controller.RawCommandAsync(new object?[] { "set", "cliptrim-large", largeArgument }).WaitAsync(TimeSpan.FromSeconds(30)));
            writeStopwatch.Stop();

            var timeout = Assert.IsType<MediaToolException>(exception);
            _output.WriteLine($"write_timeout_ms={writeStopwatch.ElapsedMilliseconds} message={timeout.Message[..Math.Min(160, timeout.Message.Length)]}");
            Assert.Contains(IpcRequestStage.Write, timeout.Message);
            Assert.True(writeStopwatch.Elapsed < TimeSpan.FromSeconds(5), $"書き込みの期限切れに {writeStopwatch.ElapsedMilliseconds} ms かかりました。");

            // 接続は使用不可になっているので、次のコマンドは書き込みを試みずに即座に失敗する。
            var immediateStopwatch = Stopwatch.StartNew();
            var second = await Record.ExceptionAsync(() =>
                controller.RawCommandAsync(new object?[] { "get_property", "time-pos" }).WaitAsync(TimeSpan.FromSeconds(10)));
            immediateStopwatch.Stop();
            var unusable = Assert.IsType<MediaToolException>(second);
            _output.WriteLine($"immediate_ms={immediateStopwatch.ElapsedMilliseconds} message={unusable.Message}");
            Assert.Contains("使用できません", unusable.Message);
            Assert.True(immediateStopwatch.Elapsed < TimeSpan.FromMilliseconds(500), "使用不可の判定後も書き込みを試みています。");
        }
        finally
        {
            Assert.True(NativeProcessControl.TryResume(processId.Value, out var resumeError), resumeError);
        }

        // 復旧できること。mpv は生きているので軽量復旧で戻り、再生位置も保たれる。
        controller.AutoRecoveryEnabled = true;
        var recoveryStopwatch = Stopwatch.StartNew();
        var after = await controller.GetTimePositionSecondsAsync().WaitAsync(TimeSpan.FromSeconds(20));
        recoveryStopwatch.Stop();

        _output.WriteLine($"recovery_ms={recoveryStopwatch.ElapsedMilliseconds} kind={controller.LastRecoveryKind} pid_before={processId} pid_after={controller.ProcessId} before={before:0.######} after={after:0.######}");

        Assert.NotNull(after);
        Assert.Equal(1, controller.AutoReconnectCount);
        Assert.Equal(before!.Value, after!.Value, 2);
        Assert.NotEqual(PlaybackState.Failed, controller.State);
    }

    /// <summary>mpv のプロセスを強制終了する。コントローラーは Dispose しない（異常終了の再現）。</summary>
    private static void KillProcess(int? processId)
    {
        Assert.NotNull(processId);
        using var process = Process.GetProcessById(processId!.Value);
        process.Kill();
        process.WaitForExit(5000);
    }

    /// <summary>読み取りループが終わって接続が使用不可になるまで待つ。</summary>
    private static async Task WaitUntilBrokenAsync(MpvPlaybackController controller)
    {
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(5);
        while (DateTime.UtcNow < deadline && await controller.IsResponsiveAsync(TimeSpan.FromMilliseconds(100)))
        {
            await Task.Delay(20);
        }
    }

    private static PlaybackPosition? WaitForPosition(ConcurrentQueue<PlaybackPosition> positions, long expectedPts)
    {
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(3);
        while (DateTime.UtcNow < deadline)
        {
            foreach (var position in positions.ToArray())
            {
                if (position.VideoPts == expectedPts) return position;
            }

            Thread.Sleep(20);
        }

        return null;
    }

    private static bool IsProcessAlive(int processId)
    {
        try
        {
            using var process = Process.GetProcessById(processId);
            return !process.HasExited;
        }
        catch (ArgumentException)
        {
            return false;
        }
    }
}