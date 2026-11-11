using System.Collections.Concurrent;
using System.Globalization;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;

namespace ClipTrim.Media.Playback;

/// <summary>mpv のコマンド応答。応答値は JSON の生テキストで持つ（ドキュメントを outlive させない）。</summary>
internal sealed record MpvCommandResult(string Error, string? Data);

/// <summary>
/// mpv から届いたイベント。
/// </summary>
/// <remarks>
/// <see cref="Data"/> はイベントの処理中だけ有効（イベントを配り終えたら文档は破棄される）。
/// クローンを作らないので、240 Hz で届く time-pos でも割り当てが起きない。
/// 処理中に値が必要な場合はイベント処理の中で読むこと。
/// </remarks>
internal sealed record MpvEvent(string Name, string? PropertyName, long? ObserveId, JsonElement? Data);

/// <summary>
/// mpv の JSON IPC（名前付きパイプ）クライアント。
/// <para>
/// 1接続・非同期の読み取りループ・要求 ID による対応付け。要求1件の全体（書き込みロックの取得・
/// パイプへの書き込み・flush・応答の待ち受け）を <see cref="MpvLaunchOptions.RequestTimeout"/>
/// （既定 2 秒）で打ち切り、UI スレッドで待たない（technical-spec §2）。読み取りループの終了時は
/// 未完了の要求をすべて失敗させ、呼び出し側が hang したと誤認したまま待ち続けないようにする。
/// </para>
/// </summary>
internal sealed class MpvIpcClient : IAsyncDisposable
{
    private const string PipePathPrefix = @"\\.\pipe\";

    /// <summary>例外メッセージに載せる引数表現の上限文字数。</summary>
    private const int MaximumDescribedArgumentsLength = 200;

    private readonly NamedPipeClientStream _pipe;
    private readonly StreamReader _reader;
    private readonly SemaphoreSlim _writeLock = new(1, 1);
    private readonly ConcurrentDictionary<long, TaskCompletionSource<MpvCommandResult>> _pending = new();
    private readonly CancellationTokenSource _readLoopCancellation = new();
    private readonly TimeSpan _requestTimeout;
    private Task? _readLoop;
    private long _nextRequestId;
    private int _disposed;

    /// <summary>この接続が再利用できないと判定した理由。null なら使用可能。</summary>
    private string? _brokenReason;

    private MpvIpcClient(NamedPipeClientStream pipe, TimeSpan requestTimeout)
    {
        _pipe = pipe;
        _requestTimeout = requestTimeout;
        _reader = new StreamReader(pipe, new UTF8Encoding(false), detectEncodingFromByteOrderMarks: false, bufferSize: 8192, leaveOpen: true);
    }

    /// <summary>
    /// この接続がもう使えないと判定したか。
    /// <para>
    /// パイプへの書き込みが期限切れになった場合や、書き込みが入出力エラーになった場合、
    /// 読み取りループが終了した場合に真になる。書き込みが途中で止まった接続は、要求が
    /// 一部だけパイプに残っていて再利用できないため。<see cref="MpvPlaybackController"/> は
    /// これを検知して接続を作り直す。
    /// </para>
    /// <para>
    /// 応答待ちの期限切れでは偽のまま。mpv 自体は生きている可能性があり、接続を作り直す理由にならない。
    /// </para>
    /// </summary>
    internal bool IsBroken => Volatile.Read(ref _brokenReason) is not null;

    /// <summary>使用不可と判定した理由（日本語）。使用可能なら null。</summary>
    internal string? BrokenReason => Volatile.Read(ref _brokenReason);

    /// <summary>このクライアントに設定された既定の要求期限。</summary>
    internal TimeSpan RequestTimeout => _requestTimeout;

    /// <summary>読み取りループが終わったときに呼ばれる。引数は異常終了の原因（正常終了なら null）。</summary>
    public event Action<Exception?>? Closed;

    /// <summary>mpv のイベント。</summary>
    public event Action<MpvEvent>? EventReceived;

    /// <summary>名前付きパイプへ接続する。mpv の起動直後はサーバーがまだ無いので、期限内で再試行する。</summary>
    public static Task<MpvIpcClient> ConnectAsync(string ipcPipePath, TimeSpan timeout, TimeSpan requestTimeout, CancellationToken cancellationToken)
        => ConnectCoreAsync(ipcPipePath, timeout, requestTimeout, ConnectAttemptTimeout, cancellationToken);

    /// <summary>1 回の接続試行で待つ時間の既定値。mpv の起動待ちでは長めに取る。</summary>
    private static readonly TimeSpan ConnectAttemptTimeout = TimeSpan.FromMilliseconds(200);

    /// <summary>
    /// 動いている mpv の同じパイプへ、IPC クライアントだけを作り直して接続し直す。
    /// <para>
    /// mpv の <c>--input-ipc-server</c> は、クライアントが切断したあとに別のクライアントの接続を
    /// 受け付ける（実測）。そのため mpv プロセスを終了せずに IPC だけ復旧でき、再生位置と
    /// 読み込み状態を失わない。呼び出し側は、この呼び出しの前に古いクライアントを破棄して
    /// パイプを閉じておくこと（mpv は同時に 1 クライアントしか扱わない）。
    /// </para>
    /// <para>接続試行の間隔を短くしてあるので、動いている mpv 相手なら数ミリ秒で戻る。</para>
    /// </summary>
    internal static Task<MpvIpcClient> ReconnectAsync(string ipcPipePath, TimeSpan timeout, TimeSpan requestTimeout, CancellationToken cancellationToken)
        => ConnectCoreAsync(ipcPipePath, timeout, requestTimeout, ReconnectAttemptTimeout, cancellationToken);

    /// <summary>再接続時の 1 回あたりの接続試行の待ち時間。短くして復帰を速くする。</summary>
    private static readonly TimeSpan ReconnectAttemptTimeout = TimeSpan.FromMilliseconds(25);

    private static async Task<MpvIpcClient> ConnectCoreAsync(string ipcPipePath, TimeSpan timeout, TimeSpan requestTimeout, TimeSpan attemptTimeout, CancellationToken cancellationToken)
    {
        var pipeName = ToPipeName(ipcPipePath);
        var pipe = new NamedPipeClientStream(".", pipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
        var deadline = DateTime.UtcNow + timeout;
        var lastError = string.Empty;

        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            try
            {
                await pipe.ConnectAsync((int)attemptTimeout.TotalMilliseconds, cancellationToken).ConfigureAwait(false);
                break;
            }
            catch (TimeoutException)
            {
                lastError = "接続がタイムアウトしました";
            }
            catch (IOException ex)
            {
                lastError = ex.Message;
            }

            if (DateTime.UtcNow >= deadline)
            {
                pipe.Dispose();
                throw new MediaToolException(
                    $"mpv の IPC に接続できませんでした（{timeout.TotalSeconds:0.#} 秒待機、パイプ {ipcPipePath}）: {lastError}");
            }
        }

        var client = new MpvIpcClient(pipe, requestTimeout);
        client.StartReadLoop();
        return client;
    }

    /// <summary>
    /// コマンドを送り、応答の data を返す。
    /// <para>
    /// 期限 <see cref="MpvLaunchOptions.RequestTimeout"/> は「応答待ち」だけではなく、要求1件の全体
    /// （書き込みロックの取得・パイプへの書き込み・flush・応答の待ち受け）に適用する。mpv がパイプを
    /// 読まない場合や書き込みが詰まった場合でも、呼び出し側が無期限に待たされない。
    /// </para>
    /// <para>
    /// 期限切れは <see cref="MediaToolException"/> とし、どの段階で止まったかをメッセージに日本語で含める
    /// （書き込みロック待ち / パイプ書き込み / 応答待ち）。呼び出し側が渡した
    /// <paramref name="cancellationToken"/> によるキャンセルは期限切れと区別し、
    /// <see cref="OperationCanceledException"/> のまま伝える。
    /// </para>
    /// <para>
    /// 注意: パイプ書き込みの段階で期限切れになった場合、パイプには要求の一部だけが残りうる。
    /// その接続は継続利用せず、<c>MpvPlaybackController.RestartAsync</c> で作り直すこと。
    /// </para>
    /// </summary>
    public Task<string?> SendCommandAsync(IReadOnlyList<object?> arguments, CancellationToken cancellationToken)
        => SendCommandCoreAsync(arguments, _requestTimeout, cancellationToken);

    /// <summary>
    /// 要求ごとの期限を指定して送る（試験・診断用）。
    /// <para>
    /// 通常の運用では <see cref="SendCommandAsync(IReadOnlyList{object?}, CancellationToken)"/> を使う。
    /// 書き込みが詰まった状態で「長い期限の要求」と「短い期限の要求」を同時に送り、
    /// 書き込みロック待ちの段階を再現するために用意している。
    /// </para>
    /// </summary>
    internal Task<string?> SendCommandAsync(IReadOnlyList<object?> arguments, TimeSpan requestTimeout, CancellationToken cancellationToken)
        => SendCommandCoreAsync(arguments, requestTimeout, cancellationToken);

    private async Task<string?> SendCommandCoreAsync(IReadOnlyList<object?> arguments, TimeSpan requestTimeout, CancellationToken cancellationToken)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);

        // 使用不可と判定済みの接続には書き込みを試みない（即座に失敗させる）。
        var brokenReason = Volatile.Read(ref _brokenReason);
        if (brokenReason is not null)
        {
            throw new MediaToolException(BuildUnusableMessage(brokenReason));
        }

        var requestId = Interlocked.Increment(ref _nextRequestId);
        var completion = new TaskCompletionSource<MpvCommandResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        _pending[requestId] = completion;

        // 要求1件の全体で共有する単一の期限。呼び出し側のキャンセルと期限切れは
        // cancellationToken.IsCancellationRequested で区別する。
        using var deadlineSource = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadlineSource.CancelAfter(requestTimeout);
        var deadline = deadlineSource.Token;

        var bytes = Encoding.UTF8.GetBytes(BuildRequest(requestId, arguments) + "\n");

        try
        {
            try
            {
                await _writeLock.WaitAsync(deadline).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
            {
                // ロック待ちの期限切れは接続自体の異常とは限らない（保持側が詰まっているだけ）。印は付けない。
                throw CreateTimeoutException(IpcRequestStage.WriteLock, requestTimeout, arguments);
            }

            try
            {
                try
                {
                    await _pipe.WriteAsync(bytes, deadline).ConfigureAwait(false);
                    await _pipe.FlushAsync(deadline).ConfigureAwait(false);
                }
                catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
                {
                    // 書き込みが途中で止まった接続は要求が一部だけ残るため再利用できない。
                    var reason = "パイプへの書き込みが期限切れになりました";
                    MarkBroken(reason);
                    throw CreateTimeoutException(IpcRequestStage.Write, requestTimeout, arguments);
                }
                catch (Exception ex) when (ex is IOException or ObjectDisposedException)
                {
                    var reason = "パイプへの書き込みに失敗しました: " + ex.Message;
                    MarkBroken(reason);
                    throw new MediaToolException(BuildUnusableMessage(reason), ex);
                }
            }
            finally
            {
                _writeLock.Release();
            }

            MpvCommandResult result;
            try
            {
                result = await completion.Task.WaitAsync(deadline).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
            {
                // 応答待ちの期限切れでは接続を使用不可にしない。mpv が生きている可能性がある
                // （重い処理中など）。再接続すると再生位置や読み込み状態を無駄に失う。
                throw CreateTimeoutException(IpcRequestStage.Response, requestTimeout, arguments);
            }

            if (!string.Equals(result.Error, "success", StringComparison.Ordinal))
            {
                throw new MpvCommandException(DescribeArguments(arguments), result.Error);
            }

            return result.Data;
        }
        finally
        {
            _pending.TryRemove(requestId, out _);
        }
    }

    /// <summary>要求のどの段階で期限切れになったかをメッセージに含めた例外を作る。</summary>
    private MediaToolException CreateTimeoutException(string stage, TimeSpan requestTimeout, IReadOnlyList<object?> arguments)
    {
        var message = BuildTimeoutMessage(stage, requestTimeout, DescribeArguments(arguments));
        return new MediaToolException(message, new TimeoutException(message));
    }

    /// <summary>
    /// 接続を使用不可として印を付け、待機中の要求をすべて失敗させる。
    /// 実体は最初の理由だけを保持する（後続の失敗で上書きしない）。
    /// </summary>
    internal void MarkBroken(string reason)
    {
        if (Interlocked.CompareExchange(ref _brokenReason, reason, null) is not null) return;
        FailAllPending(new MediaToolException(BuildUnusableMessage(reason)));
    }

    /// <summary>接続が使用不可であることを伝えるメッセージを組み立てる。</summary>
    internal static string BuildUnusableMessage(string reason) =>
        $"mpv の IPC 接続は使用できません（{reason}）。再接続が必要です。";

    /// <summary>
    /// 期限切れのメッセージを組み立てる。
    /// <para>
    /// 応答待ちの段階は従来どおり「mpv が N 秒以内に応答しませんでした」で始め、
    /// 送信側（書き込みロック待ち・パイプ書き込み）は「mpv への要求が N 秒以内に送れませんでした」とする。
    /// どちらも末尾に段階名を付ける。
    /// </para>
    /// </summary>
    internal static string BuildTimeoutMessage(string stage, TimeSpan timeout, string argumentsText)
    {
        var seconds = timeout.TotalSeconds.ToString("0.###", CultureInfo.InvariantCulture);
        return string.Equals(stage, IpcRequestStage.Response, StringComparison.Ordinal)
            ? $"mpv が {seconds} 秒以内に応答しませんでした（段階: {stage}）: {argumentsText}"
            : $"mpv への要求が {seconds} 秒以内に送れませんでした（段階: {stage}）: {argumentsText}";
    }

    /// <summary>失敗してよいコマンド（存在しないプロパティの取得など）。</summary>
    public async Task<string?> TrySendCommandAsync(IReadOnlyList<object?> arguments, CancellationToken cancellationToken)
    {
        try
        {
            return await SendCommandAsync(arguments, cancellationToken).ConfigureAwait(false);
        }
        catch (MpvCommandException)
        {
            return null;
        }
        catch (MediaToolException)
        {
            return null;
        }
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;

        try
        {
            _readLoopCancellation.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }

        if (_readLoop is not null)
        {
            try
            {
                await _readLoop.ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
            }
        }

        FailAllPending(new MediaToolException("mpv の IPC を閉じました。"));

        try
        {
            _reader.Dispose();
        }
        catch (ObjectDisposedException)
        {
        }
        finally
        {
            _pipe.Dispose();
            _writeLock.Dispose();
            _readLoopCancellation.Dispose();
        }
    }

    internal static string ToPipeName(string ipcPipePath)
    {
        if (string.IsNullOrWhiteSpace(ipcPipePath)) throw new ArgumentException("IPC パイプのパスが空です", nameof(ipcPipePath));
        return ipcPipePath.StartsWith(PipePathPrefix, StringComparison.OrdinalIgnoreCase)
            ? ipcPipePath.Substring(PipePathPrefix.Length)
            : ipcPipePath;
    }

    private void StartReadLoop() => _readLoop = Task.Run(ReadLoopAsync);

    private async Task ReadLoopAsync()
    {
        Exception? failure = null;
        try
        {
            while (!_readLoopCancellation.IsCancellationRequested)
            {
                var line = await _reader.ReadLineAsync(_readLoopCancellation.Token).ConfigureAwait(false);
                if (line is null) break;
                if (line.Length == 0) continue;
                HandleLine(line);
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex) when (ex is IOException or ObjectDisposedException)
        {
            failure = ex;
        }
        catch (Exception ex)
        {
            failure = ex;
        }
        finally
        {
            // 読み取りが終わった接続は書き込みを試みても意味がないため、使用不可として印を付ける。
            // これ以降の SendCommandAsync は即座に失敗し、呼び出し側は再接続へ進める。
            MarkBroken(failure is null ? "読み取りループが終了しました" : "読み取りループが失敗しました: " + failure.Message);
            FailAllPending(new MediaToolException("mpv の IPC が切断されました。", failure ?? new IOException("パイプが閉じられました")));
            try
            {
                Closed?.Invoke(failure);
            }
            catch (Exception)
            {
                // 購読側の例外で読み取りループを壊さない。
            }
        }
    }

    private void HandleLine(string line)
    {
        JsonDocument document;
        try
        {
            document = JsonDocument.Parse(line);
        }
        catch (JsonException)
        {
            return;
        }

        using (document)
        {
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object) return;

            if (root.TryGetProperty("request_id", out var requestIdElement)
                && requestIdElement.ValueKind == JsonValueKind.Number
                && requestIdElement.TryGetInt64(out var requestId))
            {
                var error = root.TryGetProperty("error", out var errorElement) && errorElement.ValueKind == JsonValueKind.String
                    ? errorElement.GetString() ?? "success"
                    : "success";
                // 応答値は生テキストで返す。JsonElement を持ち出すとドキュメントが outlive して
                // 破棄漏れになる（コマンドは低頻度だが、破棄できないまま残る）。
                var data = root.TryGetProperty("data", out var dataElement) && dataElement.ValueKind != JsonValueKind.Null
                    ? dataElement.GetRawText()
                    : null;
                if (_pending.TryRemove(requestId, out var completion))
                {
                    completion.TrySetResult(new MpvCommandResult(error, data));
                }

                return;
            }

            if (!root.TryGetProperty("event", out var eventElement) || eventElement.ValueKind != JsonValueKind.String) return;
            var eventName = eventElement.GetString() ?? string.Empty;
            var propertyName = root.TryGetProperty("name", out var nameElement) && nameElement.ValueKind == JsonValueKind.String
                ? nameElement.GetString()
                : null;
            long? observeId = root.TryGetProperty("id", out var idElement) && idElement.ValueKind == JsonValueKind.Number && idElement.TryGetInt64(out var parsedId)
                ? parsedId
                : null;

            // end-file の reason / file_error はイベント直下にある。データ列を要求するイベントだけ
            // data を使い、end-file は文書全体を同期コールバックの間だけ渡す。
            var eventData = string.Equals(eventName, "end-file", StringComparison.Ordinal)
                ? root
                : root.TryGetProperty("data", out var payload) ? payload : (JsonElement?)null;

            try
            {
                EventReceived?.Invoke(new MpvEvent(eventName, propertyName, observeId, eventData));
            }
            catch (Exception)
            {
                // 購読側の例外で読み取りループを壊さない。
            }
        }
    }

    private void FailAllPending(MediaToolException exception)
    {
        foreach (var key in _pending.Keys.ToArray())
        {
            if (_pending.TryRemove(key, out var completion)) completion.TrySetException(exception);
        }
    }

    private static string BuildRequest(long requestId, IReadOnlyList<object?> arguments)
    {
        using var buffer = new MemoryStream(256);
        using (var writer = new Utf8JsonWriter(buffer))
        {
            writer.WriteStartObject();
            writer.WriteNumber("request_id", requestId);
            writer.WriteStartArray("command");
            foreach (var argument in arguments)
            {
                switch (argument)
                {
                    case null:
                        writer.WriteNullValue();
                        break;
                    case string text:
                        writer.WriteStringValue(text);
                        break;
                    case bool flag:
                        // mpv のフラグ型は JSON の真偽値ではなく "yes"/"no" を期待する（実測）。
                        writer.WriteStringValue(flag ? "yes" : "no");
                        break;
                    case int integer:
                        writer.WriteNumberValue(integer);
                        break;
                    case long wide:
                        writer.WriteNumberValue(wide);
                        break;
                    case double number:
                        writer.WriteNumberValue(number);
                        break;
                    default:
                        writer.WriteStringValue(Convert.ToString(argument, CultureInfo.InvariantCulture));
                        break;
                }
            }

            writer.WriteEndArray();
            writer.WriteEndObject();
        }

        return Encoding.UTF8.GetString(buffer.ToArray());
    }

    /// <summary>
    /// 例外メッセージ用に引数を短く表す。
    /// 大きな文字列引数（書き込み詰まりの再現などで 1 MiB を渡す場合がある）をそのまま連結すると
    /// 例外メッセージとログが肥大するため、上限を設けて省略する。
    /// </summary>
    private static string DescribeArguments(IReadOnlyList<object?> arguments)
    {
        var text = arguments.Count == 0
            ? "(空)"
            : string.Join(" ", arguments.Select(a => Convert.ToString(a, CultureInfo.InvariantCulture) ?? "null"));
        return text.Length <= MaximumDescribedArgumentsLength
            ? text
            : string.Concat(text.AsSpan(0, MaximumDescribedArgumentsLength), "...(省略)");
    }
}

/// <summary>
/// mpv の IPC 要求がどの段階で止まったか。期限切れのメッセージに日本語で含める。
/// </summary>
internal static class IpcRequestStage
{
    /// <summary>書き込みロックの取得待ち。</summary>
    public const string WriteLock = "書き込みロック待ち";

    /// <summary>パイプへの書き込みと flush。</summary>
    public const string Write = "パイプ書き込み";

    /// <summary>mpv からの応答の待ち受け。</summary>
    public const string Response = "応答待ち";

    public static IReadOnlyList<string> All { get; } = new[] { WriteLock, Write, Response };
}

/// <summary>mpv がコマンドを拒否したことを表す。</summary>
public sealed class MpvCommandException : Exception
{
    public MpvCommandException(string command, string error)
        : base($"mpv のコマンド '{command}' に失敗しました: {error}")
    {
        Command = command;
        Error = error;
    }

    public string Command { get; }

    /// <summary>mpv が返したエラー種別（例 "property unavailable"）。</summary>
    public string Error { get; }
}
