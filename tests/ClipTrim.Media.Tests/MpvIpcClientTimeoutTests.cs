using System.Diagnostics;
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

    /// <summary>期限に加えて許す余裕。プロセス起動や GC の揺れを吸収する。</summary>
    private static readonly TimeSpan Slack = TimeSpan.FromSeconds(1);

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
        await using var server = FakeMpvPipeServer.CreateSilent();
        await using var client = await ConnectAsync(server);

        var largeArgument = new string('x', 1024 * 1024);
        var firstStopwatch = Stopwatch.StartNew();
        var first = client.SendCommandAsync(new object?[] { "set", "cliptrim-large", largeArgument }, CancellationToken.None);

        // 1 本目が書き込みロックを取って詰まるのを待つ。
        await Task.Delay(150);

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

        // 2 本目は、1 本目が保持していた書き込みロックが解放されたあとの段階で期限切れになる。
        // 共有の期限では保持側が自分の期限で先に諦めるため、ロック待ちではなく書き込みか応答待ちに
        // なることが多い。ここで固定したいのは「どの段階でも期限内に段階名付きで戻る」こと。
        Assert.Contains("（段階: ", secondTimeout.Message);
        Assert.Contains(IpcRequestStage.All, stage => secondTimeout.Message.Contains(stage, StringComparison.Ordinal));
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
        await using var server = FakeMpvPipeServer.CreateSilent();
        await using var client = await ConnectAsync(server);

        using var cancellation = new CancellationTokenSource(TimeSpan.FromMilliseconds(120));
        var stopwatch = Stopwatch.StartNew();
        var exception = await Record.ExceptionAsync(() =>
            client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, cancellation.Token).WaitAsync(Watchdog));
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

    private static Task<MpvIpcClient> ConnectAsync(FakeMpvPipeServer server) =>
        MpvIpcClient.ConnectAsync(server.PipePath, StartupTimeout, RequestTimeout, CancellationToken.None);
}
