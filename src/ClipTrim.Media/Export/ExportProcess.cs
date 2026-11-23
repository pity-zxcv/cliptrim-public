using System.Diagnostics;
using System.Text;
using ClipTrim.Media.Internal;

namespace ClipTrim.Media.Export;

/// <summary>ffmpeg 実行の結果。キャンセルと時間切れを失敗と区別する。</summary>
internal sealed record ExportProcessResult(
    int ExitCode,
    string StandardOutput,
    string StandardError,
    bool Canceled,
    bool TimedOut = false,
    string StandardErrorTail = "")
{
    public bool Succeeded => !Canceled && !TimedOut && ExitCode == 0;

    public IReadOnlyList<string> StandardErrorLines =>
        StandardError.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);

    /// <summary>stderr の末尾。ffmpeg のエラー要約は最後に出るため、先頭だけでは見落とす。</summary>
    public IReadOnlyList<string> StandardErrorTailLines =>
        StandardErrorTail.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
}

/// <summary>
/// stderr を「先頭」と「末尾」で保持する。
/// ffmpeg のエラー要約は末尾に出るため、先頭だけを残すと原因が分からない。
/// </summary>
internal sealed class HeadTailText
{
    private readonly StringBuilder _head = new();
    private readonly Queue<string> _tail = new();
    private readonly int _headLimit;
    private readonly int _tailLines;

    public HeadTailText(int headLimit, int tailLines)
    {
        _headLimit = headLimit;
        _tailLines = tailLines;
    }

    public void Append(string line)
    {
        if (_head.Length < _headLimit)
        {
            _head.Append(line).Append('\n');
        }

        _tail.Enqueue(line);
        while (_tail.Count > _tailLines) _tail.Dequeue();
    }

    public string Head => _head.ToString();

    public string Tail => string.Join('\n', _tail);
}

/// <summary>
/// 進捗行を逐次読む必要がある ffmpeg 実行だけを Export 側に閉じて持つ。
/// プロセス起動そのものは media の <see cref="ProcessRunner"/> を使い、引数は ArgumentList で渡す。
/// </summary>
internal static class ExportProcess
{
    private const int MaxCapturedCharacters = 256 * 1024;

    /// <summary>stderr の先頭に保持する文字数。</summary>
    private const int HeadLimitCharacters = 16 * 1024;

    /// <summary>stderr の末尾に保持する行数。</summary>
    private const int TailLineCount = 32;

    /// <summary>保存（stream copy）の上限時間。異常に長い時間終わらない保存を防ぐ。</summary>
    public static readonly TimeSpan DefaultSaveTimeout = TimeSpan.FromMinutes(60);

    /// <summary>検証（復号・照合）の上限時間。</summary>
    public static readonly TimeSpan DefaultVerifyTimeout = TimeSpan.FromMinutes(30);

    /// <param name="captureStandardOutput">
    /// false のとき stdout を返り値へ溜め込まない（onStandardOutputLine への逐次通知だけを行う）。
    /// -progress の進捗行など、戻り値の <see cref="ExportProcessResult.StandardOutput"/> を
    /// 参照しない呼び出しでは false にして、長い実行でバッファーが膨らむのを防ぐ。
    /// </param>
    public static async Task<ExportProcessResult> RunAsync(
        string executablePath,
        IReadOnlyList<string> arguments,
        Action<string>? onStandardOutputLine = null,
        Action<string>? onStandardErrorLine = null,
        TimeSpan? timeout = null,
        CancellationToken cancellationToken = default,
        bool captureStandardOutput = true)
    {
        var startInfo = ProcessRunner.CreateStartInfo(executablePath, arguments);
        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);

        var stdout = captureStandardOutput ? new StringBuilder() : null;
        var stderr = new HeadTailText(HeadLimitCharacters, TailLineCount);
        var stdoutTask = PumpAsync(process.StandardOutput, stdout, onStandardOutputLine);
        var stderrTask = PumpAsync(process.StandardError, stderr, onStandardErrorLine);

        using var limitSource = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        if (timeout is { } limit && limit > TimeSpan.Zero) limitSource.CancelAfter(limit);

        var canceled = false;
        var timedOut = false;
        try
        {
            await process.WaitForExitAsync(limitSource.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            canceled = true;
            timedOut = !cancellationToken.IsCancellationRequested;
            ProcessRunner.Kill(process);
            // kill したプロセスが終了しないまま待つと無限にブロックする。有限時間だけ待つ。
            if (!await ProcessRunner.WaitExitBoundedAsync(process, ProcessRunner.KillGracePeriod).ConfigureAwait(false))
            {
                throw new MediaToolException($"外部ツールを終了できませんでした: {executablePath}");
            }
        }

        await Task.WhenAll(stdoutTask, stderrTask).ConfigureAwait(false);
        var exitCode = process.HasExited ? process.ExitCode : -1;
        return new ExportProcessResult(exitCode, stdout?.ToString() ?? string.Empty, stderr.Head, canceled, timedOut, stderr.Tail);
    }

    private static async Task PumpAsync(StreamReader reader, StringBuilder? sink, Action<string>? onLine)
    {
        while (true)
        {
            string? line;
            try
            {
                line = await reader.ReadLineAsync().ConfigureAwait(false);
            }
            catch (ObjectDisposedException)
            {
                return;
            }
            catch (IOException)
            {
                return;
            }

            if (line is null) return;
            if (sink is not null && sink.Length < MaxCapturedCharacters) sink.Append(line).Append('\n');
            onLine?.Invoke(line);
        }
    }

    private static async Task PumpAsync(StreamReader reader, HeadTailText sink, Action<string>? onLine)
    {
        while (true)
        {
            string? line;
            try
            {
                line = await reader.ReadLineAsync().ConfigureAwait(false);
            }
            catch (ObjectDisposedException)
            {
                return;
            }
            catch (IOException)
            {
                return;
            }

            if (line is null) return;
            sink.Append(line);
            onLine?.Invoke(line);
        }
    }
}
