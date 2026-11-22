using System.ComponentModel;
using System.Diagnostics;
using System.Text;

namespace ClipTrim.Media.Internal;

/// <summary>外部ツールの終了コードと出力。</summary>
internal sealed record ProcessCapture(int ExitCode, string StandardOutput, string StandardError);

/// <summary>
/// ffmpeg / ffprobe / mpv をシェル経由せずに起動する共通処理。
/// <para>
/// 引数は必ず <see cref="ProcessStartInfo.ArgumentList"/> へ1要素ずつ渡す。文字列連結でコマンドラインを
/// 組み立てると、空白・日本語・引用符を含むパス（本プロジェクトの素材は
/// "D:\obs\Replay 2026-11-07 15-13-25.mp4"）で壊れる。設計 §8 の必須条件。
/// </para>
/// </summary>
internal static class ProcessRunner
{
    public static ProcessStartInfo CreateStartInfo(string executablePath, IEnumerable<string> arguments)
    {
        if (string.IsNullOrWhiteSpace(executablePath)) throw new ArgumentException("実行ファイルのパスが空です", nameof(executablePath));

        var startInfo = new ProcessStartInfo(executablePath)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            // ffmpeg / ffprobe / mpv はパイプへ UTF-8 で書き出す。規定のシステムコードページ
            // （日本語 Windows では CP932）で読むと、マルチバイト文字の末尾バイトが先行バイトとして
            // 次のバックスラッシュを飲み込み、JSON では \. のような不正なエスケープになる
            // （例: 全角・絵文字を含むディレクトリ名の直後の区切り）。BaseStream を使う
            // バイナリ出力（サムネイル等）には影響しない。
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };

        // 色制御シーケンスが混ざると stderr の解析が壊れるため、ツール側の色付けを無効にする。
        startInfo.Environment["AV_LOG_FORCE_NOCOLOR"] = "1";

        foreach (var argument in arguments)
        {
            startInfo.ArgumentList.Add(argument);
        }

        return startInfo;
    }

    /// <summary>標準出力・標準エラーを文字列として読み切る。大きな出力には使わない。</summary>
    public static async Task<ProcessCapture> RunToEndAsync(
        ProcessStartInfo startInfo,
        TimeSpan timeout,
        ProcessPriorityClass? priority,
        CancellationToken cancellationToken)
    {
        using var process = StartProcess(startInfo);
        TrySetPriority(process, priority);

        var standardOutput = process.StandardOutput.ReadToEndAsync(CancellationToken.None);
        var standardError = process.StandardError.ReadToEndAsync(CancellationToken.None);

        await WaitOrKillAsync(process, startInfo.FileName, timeout, cancellationToken).ConfigureAwait(false);

        var output = await standardOutput.ConfigureAwait(false);
        var error = await standardError.ConfigureAwait(false);
        return new ProcessCapture(process.ExitCode, output, error);
    }

    /// <summary>
    /// <see cref="Process"/> を起動する。実行ファイルが見つからない場合などは日本語メッセージの例外へ包む。
    /// </summary>
    public static Process StartProcess(ProcessStartInfo startInfo)
    {
        var process = new Process { StartInfo = startInfo, EnableRaisingEvents = true };
        try
        {
            if (!process.Start())
            {
                process.Dispose();
                throw new MediaToolException($"外部ツールを起動できませんでした: {startInfo.FileName}");
            }
        }
        catch (Win32Exception ex)
        {
            process.Dispose();
            throw new MediaToolException($"外部ツールを起動できませんでした: {startInfo.FileName}（{ex.NativeErrorCode}）", ex);
        }
        catch
        {
            process.Dispose();
            throw;
        }

        return process;
    }

    /// <summary>プロセスの終了を待つ。タイムアウトや中止ではプロセスツリーを強制終了してから例外を投げる。</summary>
    public static async Task WaitOrKillAsync(Process process, string executablePath, TimeSpan timeout, CancellationToken cancellationToken)
    {
        using var timeoutSource = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        if (timeout > TimeSpan.Zero) timeoutSource.CancelAfter(timeout);

        try
        {
            await process.WaitForExitAsync(timeoutSource.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            Kill(process);
            // kill したプロセスが終了しないまま待つと、無限にブロックしてアプリが応答しなくなる。
            // 終了を待てるのは有限時間までにして、待てなければエラーとして扱う。
            if (!await WaitExitBoundedAsync(process, KillGracePeriod).ConfigureAwait(false))
            {
                throw new MediaToolException($"外部ツールを終了できませんでした: {executablePath}");
            }

            cancellationToken.ThrowIfCancellationRequested();
            throw new MediaToolException($"外部ツールが {timeout.TotalSeconds:0.#} 秒以内に終了しませんでした: {executablePath}");
        }
    }

    /// <summary>kill してから終了を待つの上限時間。</summary>
    public static readonly TimeSpan KillGracePeriod = TimeSpan.FromSeconds(5);

    /// <summary>終了を有限時間だけ待つ。時間内に終了しなければ false。</summary>
    public static async Task<bool> WaitExitBoundedAsync(Process process, TimeSpan grace)
    {
        using var source = new CancellationTokenSource(grace);
        try
        {
            await process.WaitForExitAsync(source.Token).ConfigureAwait(false);
            return true;
        }
        catch (OperationCanceledException)
        {
            return false;
        }
        catch (InvalidOperationException)
        {
            // 既に終了している。
            return true;
        }
    }

    /// <summary>プロセスツリーごと終了させる。既に終了している場合は何もしない。</summary>
    public static void Kill(Process process)
    {
        try
        {
            if (process.HasExited) return;
            process.Kill(entireProcessTree: true);
        }
        catch (InvalidOperationException)
        {
        }
        catch (Win32Exception)
        {
        }
        catch (NotSupportedException)
        {
        }
    }

    /// <summary>
    /// CPU 優先度を下げる。probe・サムネイル・検証は BelowNormal とする（technical-spec §3）。
    /// 設定できない環境（権限不足など）でも処理自体は続行する。
    /// </summary>
    public static void TrySetPriority(Process process, ProcessPriorityClass? priority)
    {
        if (priority is null) return;
        try
        {
            process.PriorityClass = priority.Value;
        }
        catch (InvalidOperationException)
        {
        }
        catch (Win32Exception)
        {
        }
        catch (NotSupportedException)
        {
        }
    }
}
