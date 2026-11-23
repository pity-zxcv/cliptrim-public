using System.Diagnostics;
using System.IO.Pipes;
using ClipTrim.Media.Playback;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

/// <summary>
/// <see cref="MpvIpcClient"/> の要求期限の試験。
/// <para>
/// 実 mpv を起動せず、名前付きパイプの偽サーバーで「応答しない」「書き込みが詰まる」状態を作る。
/// 期限は 400 ms に短縮して、1 件あたり数秒以内に終わるようにしている。
/// 各試験には 10 秒の見張りを付けて、実装がハングしたら失敗として戻るようにする。
/// </para>
/// </summary>
public sealed class MpvIpcClientTimeoutTests
{
    private static readonly TimeSpan RequestTimeout = TimeSpan.FromMilliseconds(400);

    private static readonly TimeSpan StartupTimeout = TimeSpan.FromSeconds(5);

    private static readonly TimeSpan Watchdog = TimeSpan.FromSeconds(10);

    /// <summary>
    /// 期限に加えて許す余裕。プロセス起動・GC・並列実行時のスレッド待ちの揺れを吸収する。
    /// 期限挙動そのものは段階名と例外種別で検証するため、ここは「ハングしていない」ことの
    /// 上限として Watchdog より十分小さい値にする。
    /// </summary>
    private static readonly TimeSpan Slack = TimeSpan.FromSeconds(4);

    private readonly ITestOutputHelper _output;

    public MpvIpcClientTimeoutTests(ITestOutputHelper output) => _output = output;

    [Fact]
    public async Task エコーサーバーに対して正常に応答を受け取れる()
    {
        await using var server = FakeMpvPipeServer.CreateEcho();
        await using var client = await ConnectAsync(server);

        var stopwatch = Stopwatch.StartNew();
        var data = await client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, CancellationToken.None).WaitAsync(Watchdog);
        stopwatch.Stop();

        _output.WriteLine($"elapsed_ms={stopwatch.ElapsedMilliseconds} data={data}");
        Assert.Equal("\"ok\"", data);
        Assert.True(stopwatch.Elapsed < RequestTimeout + Slack, $"{stopwatch.Elapsed.TotalMilliseconds:0} ms かかりました。");
    }

    [Fact]
    public async Task 応答しないサーバーでは期限切れで戻る()
    {
        await using var server = FakeMpvPipeServer.CreateSilent();
        await using var client = await ConnectAsync(server);

        var stopwatch = Stopwatch.StartNew();
        var exception = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, CancellationToken.None).WaitAsync(Watchdog));
        stopwatch.Stop();

        var timeout = Assert.IsType<MediaToolException>(exception);
        _output.WriteLine($"elapsed_ms={stopwatch.ElapsedMilliseconds} message={timeout.Message}");

        // 応答の待ち受けで期限切れになったことを段階名で示す。従来の文言も維持する。
        Assert.Contains(IpcRequestStage.Response, timeout.Message);
        Assert.Contains("応答しませんでした", timeout.Message);
        Assert.True(
            stopwatch.Elapsed < RequestTimeout + Slack,
            $"期限 {RequestTimeout.TotalMilliseconds:0} ms に対して {stopwatch.Elapsed.TotalMilliseconds:0} ms かかりました。ハングしています。");
    }

    [Fact]
    public async Task パイプへ書き込めない場合も期限切れで戻る()
    {
        await using var server = FakeMpvPipeServer.CreateSilent();
        await using var client = await ConnectAsync(server);

        // パイプのバッファーは 4 KiB なので、1 MiB の要求は書き込みで詰まる。
        var largeArgument = new string('x', 1024 * 1024);
        var stopwatch = Stopwatch.StartNew();
        var exception = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "set", "cliptrim-large", largeArgument }, CancellationToken.None).WaitAsync(Watchdog));
        stopwatch.Stop();

        var timeout = Assert.IsType<MediaToolException>(exception);
        _output.WriteLine($"elapsed_ms={stopwatch.ElapsedMilliseconds} stage_message={timeout.Message[..Math.Min(160, timeout.Message.Length)]}");

        Assert.Contains(IpcRequestStage.Write, timeout.Message);
        Assert.Contains("送れませんでした", timeout.Message);

        // 1 MiB の引数をそのままメッセージへ載せない（例外メッセージとログの肥大を防ぐ）。
        _output.WriteLine($"message_length={timeout.Message.Length}");
        Assert.Contains("...(省略)", timeout.Message);
        Assert.True(timeout.Message.Length < 400, $"例外メッセージが {timeout.Message.Length} 文字あります。");
        Assert.True(
            stopwatch.Elapsed < RequestTimeout + Slack,
            $"期限 {RequestTimeout.TotalMilliseconds:0} ms に対して {stopwatch.Elapsed.TotalMilliseconds:0} ms かかりました。書き込みでハングしています。");
    }

    [Fact]
    public async Task 書き込みが詰まっている間に送った2本目も期限内に戻る()
    {
        // 1 バイト読んだ時点で「1 本目が書き込みロックを持って書いている」ことが確定する。
        // 固定スリープで待つと、並列負荷で 1 本目の開始が遅れたときに 2 本目が先に進んでしまう。
        await using var server = StallAfterFirstReadPipeServer.Create();
        await using var client = await ConnectAsync(server);

        var largeArgument = new string('x', 1024 * 1024);
        var firstStopwatch = Stopwatch.StartNew();
        var first = client.SendCommandAsync(new object?[] { "set", "cliptrim-large", largeArgument }, CancellationToken.None);

        // 1 本目が書き込みロックを取って詰まるのを待つ。
        await server.FirstBytesReceived.WaitAsync(Watchdog);

        var secondStopwatch = Stopwatch.StartNew();
        var second = client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, CancellationToken.None);

        // 経過時間は各自の完了時点で止める（片方の完了を待ってから両方を止めると意味がなくなる）。
        var firstException = await Record.ExceptionAsync(() => first.WaitAsync(Watchdog));
        firstStopwatch.Stop();
        var secondException = await Record.ExceptionAsync(() => second.WaitAsync(Watchdog));
        secondStopwatch.Stop();

        var firstTimeout = Assert.IsType<MediaToolException>(firstException);
        var secondTimeout = Assert.IsType<MediaToolException>(secondException);
        _output.WriteLine($"first_ms={firstStopwatch.ElapsedMilliseconds} second_ms={secondStopwatch.ElapsedMilliseconds}");
        _output.WriteLine($"first={firstTimeout.Message[..Math.Min(120, firstTimeout.Message.Length)]}");
        _output.WriteLine($"second={secondTimeout.Message[..Math.Min(120, secondTimeout.Message.Length)]}");

        // どちらも「送れなかった」段階で戻る。1 本目は書き込み、2 本目はロック待ちか書き込みになる
        // （ロックが先に解放されれば 2 本目も書き込みで詰まる）。
        // 1 本目は 1 MiB の書き込みが詰まって必ずパイプ書き込みの段階で期限切れになる。
        Assert.Contains(IpcRequestStage.Write, firstTimeout.Message);

        // 2 本目は期限内に戻ること。1 本目が接続を使用不可にした場合は「使用できません」で
        // 待機中の要求が失敗し、そうでなければ段階名付きの期限切れになる。
        Assert.True(
            secondTimeout.Message.Contains("使用できません", StringComparison.Ordinal)
            || secondTimeout.Message.Contains("（段階: ", StringComparison.Ordinal),
            secondTimeout.Message);
        Assert.True(
            firstStopwatch.Elapsed < RequestTimeout + Slack,
            $"1 本目が {firstStopwatch.Elapsed.TotalMilliseconds:0} ms かかりました。");
        Assert.True(
            secondStopwatch.Elapsed < RequestTimeout + Slack,
            $"2 本目が {secondStopwatch.Elapsed.TotalMilliseconds:0} ms かかりました。ロック待ちでハングしています。");
    }

    [Fact]
    public async Task 呼び出し側のキャンセルは期限切れとして扱わない()
    {
        await using var server = StallAfterFirstReadPipeServer.Create();
        await using var client = await ConnectAsync(server);

        // 要求が書き込み済み（応答待ちの段階に入った）ことを確定させてからキャンセルする。
        // タイマーでキャンセルすると、並列負荷で要求の開始が遅れたときに判定が揺れる。
        using var cancellation = new CancellationTokenSource();
        var request = client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, cancellation.Token);
        await server.FirstBytesReceived.WaitAsync(Watchdog);

        var stopwatch = Stopwatch.StartNew();
        cancellation.Cancel();
        var exception = await Record.ExceptionAsync(() => request.WaitAsync(Watchdog));
        stopwatch.Stop();

        _output.WriteLine($"elapsed_ms={stopwatch.ElapsedMilliseconds} exception={exception?.GetType().Name}");
        Assert.IsAssignableFrom<OperationCanceledException>(exception);
        Assert.True(stopwatch.Elapsed < RequestTimeout, "呼び出し側のキャンセルが期限切れまで待たされています。");
    }

    [Theory]
    [InlineData(IpcRequestStage.WriteLock)]
    [InlineData(IpcRequestStage.Write)]
    [InlineData(IpcRequestStage.Response)]
    public void 期限切れメッセージは段階名を日本語で含む(string stage)
    {
        var message = MpvIpcClient.BuildTimeoutMessage(stage, TimeSpan.FromMilliseconds(250), "get_property time-pos");

        _output.WriteLine(message);
        Assert.Contains(stage, message);
        Assert.Contains("（段階: ", message);
        Assert.Contains("0.25 秒以内に", message);
        Assert.Contains("get_property time-pos", message);

        if (stage == IpcRequestStage.Response)
        {
            Assert.StartsWith("mpv が ", message, StringComparison.Ordinal);
            Assert.Contains("応答しませんでした", message);
        }
        else
        {
            Assert.StartsWith("mpv への要求が ", message, StringComparison.Ordinal);
            Assert.Contains("送れませんでした", message);
        }
    }

    [Fact]
    public void 段階名は3種類あり重複しない()
    {
        Assert.Equal(3, IpcRequestStage.All.Count);
        Assert.Equal(IpcRequestStage.All.Count, IpcRequestStage.All.Distinct().Count());
        Assert.All(IpcRequestStage.All, stage => Assert.False(string.IsNullOrWhiteSpace(stage)));
    }

    [Fact]
    public async Task 書き込みの期限切れで接続が使用不可になり以降は即座に失敗する()
    {
        await using var server = FakeMpvPipeServer.CreateSilent();
        await using var client = await ConnectAsync(server);

        var largeArgument = new string('x', 1024 * 1024);
        var first = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "set", "cliptrim-large", largeArgument }, CancellationToken.None).WaitAsync(Watchdog));
        var firstTimeout = Assert.IsType<MediaToolException>(first);
        _output.WriteLine($"first={firstTimeout.Message[..Math.Min(140, firstTimeout.Message.Length)]}");

        // 書き込みが途中で止まった接続は再利用できない。
        Assert.True(client.IsBroken, "書き込みの期限切れで接続が使用不可になっていません。");
        Assert.False(string.IsNullOrWhiteSpace(client.BrokenReason));

        // 以降のコマンドは書き込みを試みずに即座に失敗する（「使用できません」の例外が証拠）。
        // 経過時間はハングの見張りとして余裕を持たせる。
        var stopwatch = Stopwatch.StartNew();
        var second = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, CancellationToken.None).WaitAsync(Watchdog));
        stopwatch.Stop();

        var secondFailure = Assert.IsType<MediaToolException>(second);
        _output.WriteLine($"second_elapsed_ms={stopwatch.ElapsedMilliseconds} message={secondFailure.Message}");
        Assert.Contains("使用できません", secondFailure.Message);
        Assert.Contains(client.BrokenReason!, secondFailure.Message);
        Assert.True(stopwatch.Elapsed < Slack, $"使用不可の判定後も {stopwatch.ElapsedMilliseconds} ms かかっています。");
    }

    [Fact]
    public async Task 応答待ちの期限切れでは接続を使用不可にしない()
    {
        await using var server = FakeMpvPipeServer.CreateSilent();
        await using var client = await ConnectAsync(server);

        var first = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, CancellationToken.None).WaitAsync(Watchdog));
        Assert.IsType<MediaToolException>(first);
        Assert.False(client.IsBroken, "応答待ちの期限切れで接続を使用不可にしています。mpv は生きている可能性があります。");
        Assert.Null(client.BrokenReason);

        // 2 回目も書き込みは試みられ、応答待ちの段階で期限切れになる（接続は使い続けられる）。
        var second = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, CancellationToken.None).WaitAsync(Watchdog));
        var secondTimeout = Assert.IsType<MediaToolException>(second);
        _output.WriteLine($"second={secondTimeout.Message}");
        Assert.Contains(IpcRequestStage.Response, secondTimeout.Message);
        Assert.False(client.IsBroken);
    }

    [Fact]
    public async Task 書き込みロック待ちの段階で期限切れになる()
    {
        await using var server = StallAfterFirstReadPipeServer.Create();
        await using var client = await ConnectAsync(server);

        // 1 本目は長い期限（3 秒）で 1 MiB を書こうとして書き込みロックを保持したまま詰まる。
        var largeArgument = new string('x', 1024 * 1024);
        var holderTimeout = TimeSpan.FromSeconds(3);
        var holder = client.SendCommandAsync(new object?[] { "set", "cliptrim-large", largeArgument }, holderTimeout, CancellationToken.None);

        // 1 本目がロックを取って書き込みに入るのを待つ（パイプへ最初のバイトが届いた時点で確定）。
        // 固定スリープでは、並列負荷で 1 本目の開始が遅れると 2 本目が先にロックを取ってしまう。
        await server.FirstBytesReceived.WaitAsync(Watchdog);

        // 2 本目は短い期限（200 ms）で、ロック待ちの段階で期限切れになる。
        var secondTimeout = TimeSpan.FromMilliseconds(200);
        var stopwatch = Stopwatch.StartNew();
        var second = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, secondTimeout, CancellationToken.None).WaitAsync(Watchdog));
        stopwatch.Stop();

        var timeout = Assert.IsType<MediaToolException>(second);
        _output.WriteLine($"second_elapsed_ms={stopwatch.ElapsedMilliseconds} message={timeout.Message}");
        Assert.Contains(IpcRequestStage.WriteLock, timeout.Message);
        Assert.Contains("0.2 秒以内に", timeout.Message);
        Assert.True(
            stopwatch.Elapsed < secondTimeout + Slack,
            $"書き込みロック待ちの期限切れに {stopwatch.ElapsedMilliseconds} ms かかっています。");

        // 1 本目は保持したまま自分の期限（3 秒）でパイプ書き込みの段階に達し、接続を使用不可にする。
        var holderException = await Record.ExceptionAsync(() => holder.WaitAsync(Watchdog));
        var holderFailure = Assert.IsType<MediaToolException>(holderException);
        _output.WriteLine($"holder={holderFailure.Message[..Math.Min(140, holderFailure.Message.Length)]}");
        Assert.Contains(IpcRequestStage.Write, holderFailure.Message);
        Assert.True(client.IsBroken);
    }

    [Fact]
    public void 要求ごとの期限は既定値を変えない()
    {
        // 既定は MpvLaunchOptions.RequestTimeout の 2 秒のまま（アプリの通常経路に影響しない）。
        Assert.Equal(TimeSpan.FromSeconds(2), new MpvLaunchOptions().RequestTimeout);
    }

    private static Task<MpvIpcClient> ConnectAsync(FakeMpvPipeServer server) => ConnectAsync(server.PipePath);

    private static Task<MpvIpcClient> ConnectAsync(StallAfterFirstReadPipeServer server) => ConnectAsync(server.PipePath);

    private static Task<MpvIpcClient> ConnectAsync(string pipePath) =>
        MpvIpcClient.ConnectAsync(pipePath, StartupTimeout, RequestTimeout, CancellationToken.None);

    /// <summary>
    /// 接続を受けて要求の先頭 1 バイトだけを読み、以降は読まずに保持する偽サーバー。
    /// <para>
    /// 「クライアントが書き込みを始めた（書き込みロックを持っている）」ことを
    /// <see cref="FirstBytesReceived"/> で確定的に通知するために使う。読み続けないので、
    /// パイプのバッファーが埋まった時点でクライアント側の書き込みは詰まる。
    /// </para>
    /// </summary>
    private sealed class StallAfterFirstReadPipeServer : IAsyncDisposable
    {
        /// <summary>パイプのバッファー。FakeMpvPipeServer と同じく小さくして大きな要求を詰まらせる。</summary>
        private const int PipeBufferSize = 4096;

        private readonly NamedPipeServerStream _server;
        private readonly CancellationTokenSource _cancellation = new();
        private readonly TaskCompletionSource _firstBytes = new(TaskCreationOptions.RunContinuationsAsynchronously);
        private readonly Task _loop;

        private StallAfterFirstReadPipeServer(NamedPipeServerStream server, string pipeName)
        {
            _server = server;
            PipePath = @"\\.\pipe\" + pipeName;
            _loop = Task.Run(RunAsync);
        }

        /// <summary>この偽サーバーが待ち受けているパイプのパス。</summary>
        public string PipePath { get; }

        /// <summary>要求の先頭バイトを読んだ時点で完了する（クライアントが書き込みを始めた合図）。</summary>
        public Task FirstBytesReceived => _firstBytes.Task;

        public static StallAfterFirstReadPipeServer Create()
        {
            var pipeName = "cliptrim-test-" + Guid.NewGuid().ToString("N");
            var server = new NamedPipeServerStream(
                pipeName,
                PipeDirection.InOut,
                maxNumberOfServerInstances: 1,
                PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous,
                inBufferSize: PipeBufferSize,
                outBufferSize: PipeBufferSize);
            return new StallAfterFirstReadPipeServer(server, pipeName);
        }

        public async ValueTask DisposeAsync()
        {
            try
            {
                await _cancellation.CancelAsync().ConfigureAwait(false);
            }
            catch (ObjectDisposedException)
            {
            }

            try
            {
                _server.Dispose();
            }
            catch (ObjectDisposedException)
            {
            }

            try
            {
                await _loop.ConfigureAwait(false);
            }
            catch (Exception)
            {
                // 破棄時の失敗は試験結果に影響しない。
            }

            _cancellation.Dispose();
        }

        private async Task RunAsync()
        {
            try
            {
                await _server.WaitForConnectionAsync(_cancellation.Token).ConfigureAwait(false);

                // 先頭 1 バイトだけ読む。読み続けるとパイプが空いて書き込みが詰まらないため、
                // 以降は破棄されるまで読まずに接続を保持する。
                var buffer = new byte[1];
                var read = await _server.ReadAsync(buffer, _cancellation.Token).ConfigureAwait(false);
                if (read > 0) _firstBytes.TrySetResult();
                _firstBytes.TrySetException(new InvalidOperationException("要求の先頭バイトを読む前に接続が切れました"));
                await Task.Delay(Timeout.Infinite, _cancellation.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
            }
            catch (IOException)
            {
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }
}
