using System.Diagnostics;
using System.Text;
using ClipTrim.Media.Internal;

namespace ClipTrim.Media.Export;

/// <summary>ffmpeg 実行の結果。キャンセルを失敗と区別する。</summary>
internal sealed record ExportProcessResult(int ExitCode, string StandardOutput, string StandardError, bool Canceled)
{
    public bool Succeeded => !Canceled && ExitCode == 0;

    public IReadOnlyList<string> StandardErrorLines =>
        StandardError.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
}

/// <summary>
/// 進捗行を逐次読む必要がある ffmpeg 実行だけを Export 側に閉じて持つ。
/// プロセス起動そのものは media の <see cref="ProcessRunner"/> を使い、引数は ArgumentList で渡す。
/// </summary>
internal static class ExportProcess
{
    private const int MaxCapturedCharacters = 256 * 1024;

    public static async Task<ExportProcessResult> RunAsync(
        string executablePath,
        IReadOnlyList<string> arguments,
        Action<string>? onStandardOutputLine = null,
        Action<string>? onStandardErrorLine = null,
        CancellationToken cancellationToken = default)
    {
        var startInfo = ProcessRunner.CreateStartInfo(executablePath, arguments);
        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);

        var stdout = new StringBuilder();
        var stderr = new StringBuilder();
        var stdoutTask = PumpAsync(process.StandardOutput, stdout, onStandardOutputLine);
        var stderrTask = PumpAsync(process.StandardError, stderr, onStandardErrorLine);

        var canceled = false;
        try
        {
            await process.WaitForExitAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            canceled = true;
            ProcessRunner.Kill(process);
            try
            {
                await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
            }
            catch (InvalidOperationException)
            {
            }
        }

        await Task.WhenAll(stdoutTask, stderrTask).ConfigureAwait(false);
        var exitCode = process.HasExited ? process.ExitCode : -1;
        return new ExportProcessResult(exitCode, stdout.ToString(), stderr.ToString(), canceled);
    }

    private static async Task PumpAsync(StreamReader reader, StringBuilder sink, Action<string>? onLine)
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
            if (sink.Length < MaxCapturedCharacters) sink.Append(line).Append('\n');
            onLine?.Invoke(line);
        }
    }
}
