using System.Diagnostics;
using System.IO.Pipes;
using System.Text;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 試験用の mpv 代替サーバー（名前付きパイプ）。
/// <para>
/// 正常な mpv（要求を読んで成功応答を返す）と、応答しない mpv（接続だけ受け、要求を読まない）を
/// 再現する。ソケット名は <c>\\.\pipe\cliptrim-test-&lt;GUID&gt;</c> で毎回一意にする。
/// </para>
/// </summary>
internal sealed class FakeMpvPipeServer : IAsyncDisposable
{
    /// <summary>パイプのバッファーを小さくして、1 MiB の要求が書き込みで詰まるようにする。</summary>
    private const int PipeBufferSize = 4096;

    private readonly NamedPipeServerStream _server;
    private readonly CancellationTokenSource _cancellation = new();
    private readonly bool _readRequests;
    private readonly Task _loop;

    private FakeMpvPipeServer(NamedPipeServerStream server, string pipeName, bool readRequests)
    {
        _server = server;
        PipePath = @"\\.\pipe\" + pipeName;
        _readRequests = readRequests;
        _loop = Task.Run(RunAsync);
    }

    /// <summary>この偽サーバーが待ち受けているパイプのパス。</summary>
    public string PipePath { get; }

    /// <summary>接続だけ受け、要求を読まないサーバー（応答しない mpv）。</summary>
    public static FakeMpvPipeServer CreateSilent() => Create(readRequests: false);

    /// <summary>要求を読んで成功応答を返すサーバー（正常な mpv）。</summary>
    public static FakeMpvPipeServer CreateEcho() => Create(readRequests: true);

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

    private static FakeMpvPipeServer Create(bool readRequests)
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
        return new FakeMpvPipeServer(server, pipeName, readRequests);
    }

    private async Task RunAsync()
    {
        try
        {
            await _server.WaitForConnectionAsync(_cancellation.Token).ConfigureAwait(false);
            if (!_readRequests)
            {
                // 要求を読まない = mpv が要求を処理しない状態。接続は開いたまま保持する。
                return;
            }

            using var reader = new StreamReader(_server, new UTF8Encoding(false), detectEncodingFromByteOrderMarks: false, bufferSize: 8192, leaveOpen: true);
            using var writer = new StreamWriter(_server, new UTF8Encoding(false), bufferSize: 8192, leaveOpen: true)
            {
                AutoFlush = true,
                NewLine = "\n",
            };

            while (!_cancellation.IsCancellationRequested)
            {
                var line = await reader.ReadLineAsync(_cancellation.Token).ConfigureAwait(false);
                if (line is null) break;
                if (!TryGetRequestId(line, out var requestId)) continue;
                await writer.WriteLineAsync($"{{\"request_id\":{requestId},\"error\":\"success\",\"data\":\"ok\"}}").ConfigureAwait(false);
            }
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

    /// <summary>要求 JSON から request_id を取り出す。</summary>
    private static bool TryGetRequestId(string requestJson, out long requestId)
    {
        requestId = 0;
        try
        {
            using var document = System.Text.Json.JsonDocument.Parse(requestJson);
            if (document.RootElement.TryGetProperty("request_id", out var element)
                && element.ValueKind == System.Text.Json.JsonValueKind.Number
                && element.TryGetInt64(out requestId))
            {
                return true;
            }
        }
        catch (System.Text.Json.JsonException)
        {
        }

        return false;
    }
}
