using System.Globalization;
using System.Numerics;
using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;

namespace ClipTrim.Media.Export;

/// <summary>保存結果のエラーコード。成功と失敗・キャンセルを区別する（design §8）。</summary>
public static class ExportErrorCodes
{
    public const string Cancelled = "cancelled";
    public const string SourceChanged = "source-changed";
    public const string FfmpegFailed = "ffmpeg-failed";
    public const string VerificationFailed = "verification-failed";
    public const string IoError = "io-error";
    public const string NotStarted = "not-started";
}

/// <summary>
/// FFmpeg CLI の stream copy による無劣化保存（technical-spec §8、design §3）。
/// <para>
/// 1クリップずつ直列に処理し、保存先と同じフォルダーの一意な .cliptrim-partial.mp4 へ書き出す。
/// 全パケット照合・時刻・境界復号（Standard）が通った後だけ FlushFileBuffers → 上書きなし rename し、
/// receipt を記録する。キャンセル・容量不足・プロセス異常では partial を成功出力にしない。
/// </para>
/// <para>
/// 再エンコードは禁止。ffmpeg の引数は ArgumentList で渡し、-c copy を固定する。
/// 採用経路は単一入力（-ss Sin で入力シーク）で、AAC の先行1アクセスユニットは物理保存しない
/// （plan 側が PrimingOrdinal = -1 で組まれる。technical-spec §7-2 の「可能なら」は CLI 経路では未達）。
/// </para>
/// </summary>
public sealed class FfmpegExportService : IExportService
{
    private readonly MediaToolLocator _locator;
    private readonly ExportFfprobe _ffprobe;
    private readonly OutputVerifier _verifier;
    private readonly IExportTransactionFactory _transactions;
    private readonly IOutputReceiptSink? _receipts;

    public FfmpegExportService(
        MediaToolLocator locator,
        OutputVerifier verifier,
        IExportTransactionFactory transactions,
        IOutputReceiptSink? receipts = null)
    {
        _locator = locator ?? throw new ArgumentNullException(nameof(locator));
        _verifier = verifier ?? throw new ArgumentNullException(nameof(verifier));
        _transactions = transactions ?? throw new ArgumentNullException(nameof(transactions));
        _receipts = receipts;
        _ffprobe = new ExportFfprobe(locator);
    }

    public async Task<ExportRunResult> RunAsync(
        ExportPlan plan,
        IProgress<ExportProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        var results = new List<ExportClipResult>(plan.Clips.Count);
        var total = plan.Clips.Count;
        var cancelled = false;
        MediaTool ffmpeg;
        FfprobeDocument sourceProbe;

        try
        {
            progress?.Report(ExportProgress.Preparing("元動画の同一性と入力仕様を確認しています"));
            ffmpeg = await _locator.ResolveAsync(MediaToolKind.Ffmpeg, cancellationToken).ConfigureAwait(false);
            sourceProbe = await ValidateSourceAsync(plan, cancellationToken).ConfigureAwait(false);
            Directory.CreateDirectory(plan.OutputDirectory);
        }
        catch (OperationCanceledException)
        {
            return new ExportRunResult(plan.PlanId, MarkAllCancelled(plan), true, DateTimeOffset.Now);
        }
        catch (Exception exception)
        {
            var code = exception is SourceChangedException ? ExportErrorCodes.SourceChanged : ExportErrorCodes.IoError;
            for (var index = 0; index < plan.Clips.Count; index++)
            {
                results.Add(new ExportClipResult(plan.Clips[index].RangeId, string.Empty, false, 0, null, code, Truncate(exception.Message)));
            }

            return new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.Now);
        }

        for (var index = 0; index < plan.Clips.Count; index++)
        {
            var clip = plan.Clips[index];
            if (cancellationToken.IsCancellationRequested)
            {
                cancelled = true;
                for (var rest = index; rest < plan.Clips.Count; rest++)
                {
                    results.Add(NotStarted(plan.Clips[rest], ExportErrorCodes.Cancelled, "キャンセルにより未処理"));
                }

                break;
            }

            var result = await ExportClipAsync(plan, clip, ffmpeg, sourceProbe, index, total, progress, cancellationToken).ConfigureAwait(false);
            results.Add(result);
            if (string.Equals(result.ErrorCode, ExportErrorCodes.Cancelled, StringComparison.Ordinal))
            {
                cancelled = true;
                for (var rest = index + 1; rest < plan.Clips.Count; rest++)
                {
                    results.Add(NotStarted(plan.Clips[rest], ExportErrorCodes.Cancelled, "キャンセルにより未処理"));
                }

                break;
            }
        }

        return new ExportRunResult(plan.PlanId, results, cancelled, DateTimeOffset.Now);
    }

    /// <summary>
    /// ffmpeg の引数列。保存経路は -c copy 固定で、再エンコードのオプションを含めない。
    /// -ss は入力シーク、-t は出力時間で、端数は「開始は切り上げ・時間は切り捨て」て境界をまたがない。
    /// </summary>
    public static IReadOnlyList<string> BuildFfmpegArguments(
        ExportPlan plan,
        ExportClip clip,
        FfprobeDocument sourceProbe,
        string partialPath)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(clip);
        ArgumentNullException.ThrowIfNull(sourceProbe);
        var videoTimeBase = sourceProbe.PrimaryVideo!.TimeBase;
        var seekSeconds = FormatSeconds(clip.VideoInPts, videoTimeBase, roundUp: true);
        var durationTicks = checked(clip.VideoOutPtsExclusive - clip.VideoInPts);
        var durationSeconds = FormatSeconds(durationTicks, videoTimeBase, roundUp: false);

        var arguments = new List<string>
        {
            "-hide_banner",
            "-nostdin",
            "-v", "error",
            "-y",
            "-progress", "pipe:1",
            "-stats_period", "0.5",
            "-ss", seekSeconds,
            "-i", plan.Source.CanonicalPath,
            "-map", "0:" + clip.Video.StreamIndex.ToString(CultureInfo.InvariantCulture),
        };
        foreach (var audio in clip.Audio)
        {
            arguments.Add("-map");
            arguments.Add("0:" + audio.StreamIndex.ToString(CultureInfo.InvariantCulture));
        }

        arguments.Add("-c");
        arguments.Add("copy");
        arguments.Add("-t");
        arguments.Add(durationSeconds);
        arguments.Add(partialPath);
        return arguments;
    }

    /// <summary>秒の文字列。10進10桁で丸め、開始は切り上げ・時間は切り下げる（境界の取り違えを防ぐ）。</summary>
    public static string FormatSeconds(long ticks, TimeBase timeBase, bool roundUp)
    {
        const long scale = 10_000_000_000L;
        var numerator = (BigInteger)ticks * timeBase.Numerator * scale;
        var denominator = (BigInteger)timeBase.Denominator;
        var scaled = roundUp
            ? (numerator + denominator - 1) / denominator
            : numerator / denominator;
        if (scaled < 0) scaled = -scaled;
        var whole = scaled / scale;
        var fraction = (long)(scaled % scale);
        if (fraction == 0) return whole.ToString(CultureInfo.InvariantCulture);
        var fractionText = fraction.ToString("D10", CultureInfo.InvariantCulture).TrimEnd('0');
        return whole.ToString(CultureInfo.InvariantCulture) + "." + fractionText;
    }

    private async Task<FfprobeDocument> ValidateSourceAsync(ExportPlan plan, CancellationToken cancellationToken)
    {
        var sourcePath = plan.Source.CanonicalPath;
        if (!File.Exists(sourcePath))
        {
            throw new SourceChangedException($"元動画が見つかりません: {sourcePath}");
        }

        var identity = Win32FileIdentityReader.Read(sourcePath);
        if (plan.Source.VolumeSerial.Length > 0
            && (!string.Equals(identity.VolumeSerial, plan.Source.VolumeSerial, StringComparison.OrdinalIgnoreCase)
                || !string.Equals(identity.FileId, plan.Source.FileId, StringComparison.OrdinalIgnoreCase)))
        {
            throw new SourceChangedException("元動画のファイル実体が保存計画の作成時と変わっています。再読み込みしてください。");
        }

        if (identity.Size != plan.Source.Size)
        {
            throw new SourceChangedException($"元動画のサイズが保存計画の作成時と変わっています（計画 {plan.Source.Size}、現在 {identity.Size}）。");
        }

        if (plan.Source.Sha256.Length == 64)
        {
            var sha256 = await FileFingerprint.ComputeSha256Async(sourcePath, cancellationToken: cancellationToken).ConfigureAwait(false);
            if (!string.Equals(sha256, plan.Source.Sha256, StringComparison.OrdinalIgnoreCase))
            {
                throw new SourceChangedException("元動画の内容指紋が保存計画の作成時と変わっています。再読み込みしてください。");
            }
        }
        else if (plan.Source.LastWriteTime != default
                 && Math.Abs((identity.LastWriteTimeUtc - plan.Source.LastWriteTime).TotalMilliseconds) > 1)
        {
            throw new SourceChangedException("元動画の更新時刻が保存計画の作成時と変わっています。再読み込みしてください。");
        }

        var probe = await _ffprobe.GetDocumentAsync(sourcePath, cancellationToken).ConfigureAwait(false);
        if (probe.PrimaryVideo is null)
        {
            throw new SourceChangedException("元動画に映像ストリームがありません。");
        }

        foreach (var audio in plan.Clips.SelectMany(clip => clip.Audio))
        {
            if (probe.Streams.All(stream => stream.Index != audio.StreamIndex))
            {
                throw new SourceChangedException($"保存計画の音声ストリーム {audio.StreamIndex} が元動画にありません。");
            }
        }

        return probe;
    }

    private async Task<ExportClipResult> ExportClipAsync(
        ExportPlan plan,
        ExportClip clip,
        MediaTool ffmpeg,
        FfprobeDocument sourceProbe,
        int index,
        int total,
        IProgress<ExportProgress>? progress,
        CancellationToken cancellationToken)
    {
        IExportTransaction? transaction = null;
        var videoTimeBase = sourceProbe.PrimaryVideo!.TimeBase;
        var durationSeconds = videoTimeBase.ToSeconds(checked(clip.VideoOutPtsExclusive - clip.VideoInPts));
        try
        {
            progress?.Report(ClipProgress(ExportStage.Preparing, clip, index, total));
            transaction = await _transactions
                .BeginAsync(plan.OutputDirectory, plan.PlanId, clip.RangeId, clip.OutputFileName, cancellationToken)
                .ConfigureAwait(false);

            var arguments = BuildFfmpegArguments(plan, clip, sourceProbe, transaction.PartialPath);
            progress?.Report(ClipProgress(ExportStage.Writing, clip, index, total, 0));
            var stderr = new StringBuilder();
            ExportProcessResult run;
            try
            {
                run = await ExportProcess.RunAsync(
                        ffmpeg.ExecutablePath,
                        arguments,
                        onStandardOutputLine: line => ReportWriteProgress(line, durationSeconds, clip, index, total, progress),
                        onStandardErrorLine: line =>
                        {
                            if (stderr.Length < 16 * 1024) stderr.Append(line).Append('\n');
                        },
                        cancellationToken: cancellationToken)
                    .ConfigureAwait(false);
            }
            catch (Exception exception) when (exception is not OperationCanceledException)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return Failed(clip, ExportErrorCodes.FfmpegFailed, Truncate($"ffmpeg を起動できません: {exception.Message}"));
            }

            if (run.Canceled)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return Failed(clip, ExportErrorCodes.Cancelled, "キャンセルされました");
            }

            if (!run.Succeeded)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                var message = run.StandardErrorLines.Count > 0
                    ? string.Join(" / ", run.StandardErrorLines.Take(3))
                    : stderr.ToString().Trim();
                return Failed(clip, ExportErrorCodes.FfmpegFailed, Truncate($"ffmpeg が終了コード {run.ExitCode} で失敗しました: {message}"));
            }

            progress?.Report(ClipProgress(ExportStage.Verifying, clip, index, total));
            var report = await _verifier
                .VerifyAsync(plan, clip, transaction.PartialPath, VerificationLevel.Standard, cancellationToken)
                .ConfigureAwait(false);
            if (!report.Passed)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return new ExportClipResult(
                    clip.RangeId,
                    string.Empty,
                    false,
                    0,
                    report,
                    ExportErrorCodes.VerificationFailed,
                    Truncate($"保存結果を確認できませんでした: {report.Summary}"));
            }

            progress?.Report(ClipProgress(ExportStage.Committing, clip, index, total));
            var partialIdentity = Win32FileIdentityReader.Read(transaction.PartialPath);
            var sha256 = await FileFingerprint.ComputeSha256Async(transaction.PartialPath, cancellationToken: cancellationToken).ConfigureAwait(false);
            var committed = await transaction.CommitAsync(cancellationToken).ConfigureAwait(false);

            if (_receipts is not null)
            {
                var receipt = new OutputReceipt(
                    clip.RangeId,
                    committed.Path,
                    committed.Identity.VolumeSerial,
                    committed.Identity.FileId,
                    sha256,
                    committed.Identity.Size,
                    plan.PlanId,
                    plan.EditRevision,
                    DateTimeOffset.Now,
                    VerificationLevel.Standard,
                    true,
                    plan.Source.Sha256);
                try
                {
                    await _receipts.SaveAsync(receipt, cancellationToken).ConfigureAwait(false);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    progress?.Report(new ExportProgress(
                        ExportStage.Committing,
                        new ExportClipProgress(index + 1, total, ExportStage.Committing, clip.OutputFileName),
                        Truncate($"receipt を記録できませんでした（出力は保存済み）: {exception.Message}")));
                }
            }

            if (partialIdentity.Size != committed.Identity.Size)
            {
                progress?.Report(new ExportProgress(
                    ExportStage.Committing,
                    new ExportClipProgress(index + 1, total, ExportStage.Committing, clip.OutputFileName),
                    $"注意: rename の前後でサイズが変わりました（{partialIdentity.Size} -> {committed.Identity.Size}）"));
            }

            progress?.Report(ClipProgress(ExportStage.Completed, clip, index, total));
            return new ExportClipResult(clip.RangeId, committed.Path, true, committed.Identity.Size, report, null, null);
        }
        catch (OperationCanceledException)
        {
            if (transaction is not null) await SafeAbortAsync(transaction).ConfigureAwait(false);
            return Failed(clip, ExportErrorCodes.Cancelled, "キャンセルされました");
        }
        catch (SourceChangedException exception)
        {
            if (transaction is not null) await SafeAbortAsync(transaction).ConfigureAwait(false);
            return Failed(clip, ExportErrorCodes.SourceChanged, Truncate(exception.Message));
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            if (transaction is not null) await SafeAbortAsync(transaction).ConfigureAwait(false);
            return Failed(clip, ExportErrorCodes.IoError, Truncate($"ファイル操作に失敗しました: {exception.Message}"));
        }
        catch (Exception exception)
        {
            if (transaction is not null) await SafeAbortAsync(transaction).ConfigureAwait(false);
            return Failed(clip, ExportErrorCodes.VerificationFailed, Truncate($"保存処理で失敗しました: {exception.Message}"));
        }
    }

    private static void ReportWriteProgress(
        string line,
        double durationSeconds,
        ExportClip clip,
        int index,
        int total,
        IProgress<ExportProgress>? progress)
    {
        if (progress is null) return;
        var separator = line.IndexOf('=');
        if (separator <= 0) return;
        var key = line[..separator].Trim();
        var value = line[(separator + 1)..].Trim();
        if (key == "out_time_us"
            && long.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out var microseconds))
        {
            var fraction = durationSeconds <= 0 ? (double?)null : Math.Clamp(microseconds / 1_000_000d / durationSeconds, 0, 0.999);
            progress.Report(ClipProgress(ExportStage.Writing, clip, index, total, fraction));
        }
    }

    private static ExportProgress ClipProgress(ExportStage stage, ExportClip clip, int index, int total, double? fraction = null) =>
        new(stage, new ExportClipProgress(index + 1, total, stage, clip.OutputFileName, fraction), null);

    private static ExportClipResult Failed(ExportClip clip, string code, string message) =>
        new(clip.RangeId, string.Empty, false, 0, null, code, message);

    private static ExportClipResult NotStarted(ExportClip clip, string code, string message) =>
        new(clip.RangeId, string.Empty, false, 0, null, code, message);

    private static IReadOnlyList<ExportClipResult> MarkAllCancelled(ExportPlan plan)
    {
        var results = new List<ExportClipResult>(plan.Clips.Count);
        foreach (var clip in plan.Clips) results.Add(NotStarted(clip, ExportErrorCodes.Cancelled, "キャンセルされました"));
        return results;
    }

    private static async Task SafeAbortAsync(IExportTransaction transaction)
    {
        try
        {
            await transaction.AbortAsync(CancellationToken.None).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 残骸は起動時の検出と保存先の案内で扱う（成功扱いにはしない）。
        }
    }

    private static string Truncate(string text) =>
        text.Length <= 400 ? text : text[..400] + "...";
}

/// <summary>保存開始後に元動画の同一性が崩れた。</summary>
public sealed class SourceChangedException : Exception
{
    public SourceChangedException(string message)
        : base(message)
    {
    }
}
