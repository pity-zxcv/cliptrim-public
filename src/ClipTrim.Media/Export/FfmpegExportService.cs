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
/// <summary>
/// AAC の直前 access unit を物理保持したか（technical-spec §7-2）。
/// 保持は「可能なら」の要求なので、2 入力で作れない・検証で不合格の場合は単一入力へ戻す。
/// </summary>
public enum AudioPrimingRoute
{
    /// <summary>計画が先行パケットを要求していない。</summary>
    NotRequested = 0,

    /// <summary>音声のみの複製と 2 入力で、先行パケットを物理保持して保存した。</summary>
    PrimingUsed = 1,

    /// <summary>2 入力では作れない・検証で不合格だったため、単一入力経路で保存した。</summary>
    FallbackSingleInput = 2,
}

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
    private readonly string _primingTempDirectory;
    private readonly Dictionary<Guid, AudioPrimingRoute> _audioPrimingRoutes = new();

    /// <param name="primingTempDirectory">
    /// AAC の先行パケット保持用に音声のみを複製する場所。省略時は
    /// <c>%LOCALAPPDATA%\ClipTrim\cache\temp</c>（technical-spec §10 のキャッシュ配下）。
    /// </param>
    public FfmpegExportService(
        MediaToolLocator locator,
        OutputVerifier verifier,
        IExportTransactionFactory transactions,
        IOutputReceiptSink? receipts = null,
        string? primingTempDirectory = null)
    {
        _locator = locator ?? throw new ArgumentNullException(nameof(locator));
        _verifier = verifier ?? throw new ArgumentNullException(nameof(verifier));
        _transactions = transactions ?? throw new ArgumentNullException(nameof(transactions));
        _receipts = receipts;
        _ffprobe = new ExportFfprobe(locator);
        _primingTempDirectory = string.IsNullOrWhiteSpace(primingTempDirectory)
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ClipTrim", "cache", "temp")
            : primingTempDirectory;
    }

    /// <summary>
    /// 直近の <see cref="RunAsync"/> で各クリップが使った音声先行パケットの経路。
    /// 保存結果に経路を残すための材料（ExportClipResult への項目追加は契約側の判断）。
    /// </summary>
    public IReadOnlyDictionary<Guid, AudioPrimingRoute> LastAudioPrimingRoutes => _audioPrimingRoutes;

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
            return new ExportRunResult(plan.PlanId, WithPrimingModes(MarkAllCancelled(plan)), true, DateTimeOffset.Now);
        }
        catch (Exception exception)
        {
            var code = exception is SourceChangedException ? ExportErrorCodes.SourceChanged : ExportErrorCodes.IoError;
            for (var index = 0; index < plan.Clips.Count; index++)
            {
                results.Add(new ExportClipResult(plan.Clips[index].RangeId, string.Empty, false, 0, null, code, Truncate(exception.Message)));
            }

            return new ExportRunResult(plan.PlanId, WithPrimingModes(results), false, DateTimeOffset.Now);
        }

        // AAC の直前 access unit を物理保持する計画（technical-spec §7-2）では、
        // 音声だけを事前に音声のみの MP4 へ複製し、2 本目の入力として時間を正確に置く。
        // 元動画を直接 2 本目の入力にすると seek が映像キーフレームへ着地し、余計な音声パケットが入る。
        // 保持は「可能なら」の要求なので、用意できない・2 入力で不合格の場合は単一入力へ戻す。
        _audioPrimingRoutes.Clear();
        var primingAudio = new Dictionary<int, PrimingAudioSource>();
        string? primingUnavailable = null;
        if (RequiresAudioPriming(plan))
        {
            primingUnavailable = DescribePrimingUnavailable(plan, sourceProbe);
            if (primingUnavailable is null)
            try
            {
                progress?.Report(ExportProgress.Preparing("AAC の先行パケット保持用に音声を複製しています"));
                CleanStalePrimingAudio(progress);
                foreach (var streamIndex in PlanPrimingStreams(plan))
                {
                    primingAudio[streamIndex] = await ExtractPrimingAudioAsync(plan, sourceProbe, streamIndex, ffmpeg, progress, cancellationToken).ConfigureAwait(false);
                }
            }
            catch (OperationCanceledException)
            {
                DeletePrimingAudio(primingAudio, progress);
                return new ExportRunResult(plan.PlanId, MarkAllCancelled(plan), true, DateTimeOffset.Now);
            }
            catch (Exception exception)
            {
                DeletePrimingAudio(primingAudio, progress);
                primingAudio.Clear();
                primingUnavailable = Truncate($"先行パケット保持用の音声を用意できないため単一入力で保存します: {exception.Message}");
            }

            if (primingUnavailable is not null)
            {
                progress?.Report(ExportProgress.Preparing(primingUnavailable));
            }
        }

        try
        {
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

                var result = await ExportClipWithPrimingFallbackAsync(
                        plan, clip, ffmpeg, sourceProbe, primingAudio, primingUnavailable, index, total, progress, cancellationToken)
                    .ConfigureAwait(false);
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
        }
        finally
        {
            DeletePrimingAudio(primingAudio, progress);
        }

        return new ExportRunResult(plan.PlanId, WithPrimingModes(results), cancelled, DateTimeOffset.Now);
    }

    /// <summary>
    /// 各結果に音声 priming の経路を付ける（technical-spec §7-2 の記録）。
    /// 計画が要求していても物理保持できなかった場合は "fallback-single-input" になる。
    /// </summary>
    private IReadOnlyList<ExportClipResult> WithPrimingModes(IReadOnlyList<ExportClipResult> results)
    {
        var enriched = new List<ExportClipResult>(results.Count);
        foreach (var result in results)
        {
            var route = _audioPrimingRoutes.TryGetValue(result.RangeId, out var value)
                ? value
                : AudioPrimingRoute.NotRequested;
            enriched.Add(result with { AudioPrimingMode = AudioPrimingModeText(route) });
        }

        return enriched;
    }

    private static string AudioPrimingModeText(AudioPrimingRoute route) => route switch
    {
        AudioPrimingRoute.PrimingUsed => "used",
        AudioPrimingRoute.FallbackSingleInput => "fallback-single-input",
        _ => "not-requested",
    };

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

    /// <summary>
    /// AAC の直前 access unit を物理保持する場合の ffmpeg 引数（technical-spec §7-2）。
    /// <para>
    /// 映像は元動画から、音声は事前に複製した「音声のみの MP4」から取る。音声のみのファイルは
    /// 映像キーフレームの制約が無いので、区間開始の 1 アクセスユニット前から正確に取り出せる。
    /// -itsoffset で「非提示にするサンプル数」だけ手前に置き、提示は編集情報で原点から始める。
    /// </para>
    /// </summary>
    public static IReadOnlyList<string> BuildFfmpegArgumentsWithPriming(
        ExportPlan plan,
        ExportClip clip,
        FfprobeDocument sourceProbe,
        string partialPath,
        IReadOnlyDictionary<int, PrimingAudioSource> primingAudio)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(clip);
        ArgumentNullException.ThrowIfNull(sourceProbe);
        ArgumentNullException.ThrowIfNull(primingAudio);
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
        };

        var audioInputs = new List<AudioTrackSelection>(clip.Audio.Count);
        foreach (var audio in clip.Audio)
        {
            if (audio.PrimingOrdinal < 0 || !primingAudio.TryGetValue(audio.StreamIndex, out var source))
            {
                throw new VerificationToolException(
                    $"音声 stream {audio.StreamIndex} の先行パケット保持用の入力がありません。",
                    string.Empty);
            }

            var stream = sourceProbe.Streams.FirstOrDefault(candidate => candidate.Index == audio.StreamIndex)
                         ?? throw new VerificationToolException($"音声 stream {audio.StreamIndex} が元動画にありません。", string.Empty);
            var origin = MediaMath.Rescale(clip.VideoInPts, videoTimeBase, stream.TimeBase);
            var hiddenTicks = origin - audio.PrimingPts;
            if (hiddenTicks <= 0)
            {
                throw new VerificationToolException(
                    $"音声 stream {audio.StreamIndex} の先行サンプル数が不正です（origin={origin} priming={audio.PrimingPts}）。",
                    string.Empty);
            }

            // 音声のみの入力は元動画の音声タイムラインをそのまま持つ（先頭パケットの PTS が 0 になる）。
            var primingTicks = audio.PrimingPts - source.StartPts;
            arguments.Add("-ss");
            arguments.Add(FormatSeconds(primingTicks, source.TimeBase, roundUp: false));
            arguments.Add("-itsoffset");
            arguments.Add("-" + FormatSeconds(hiddenTicks, source.TimeBase, roundUp: false));
            arguments.Add("-i");
            arguments.Add(source.Path);
            audioInputs.Add(audio);
        }

        arguments.Add("-map");
        arguments.Add("0:" + clip.Video.StreamIndex.ToString(CultureInfo.InvariantCulture));
        for (var audioIndex = 0; audioIndex < audioInputs.Count; audioIndex++)
        {
            arguments.Add("-map");
            arguments.Add((audioIndex + 1).ToString(CultureInfo.InvariantCulture) + ":0");
        }

        arguments.Add("-c");
        arguments.Add("copy");
        arguments.Add("-t");
        arguments.Add(durationSeconds);
        arguments.Add(partialPath);
        return arguments;
    }

    /// <summary>計画が AAC の先行パケット物理保持を要求しているか。</summary>
    public static bool RequiresAudioPriming(ExportPlan plan) =>
        plan.Clips.Any(clip => clip.Audio.Any(audio => audio.PrimingOrdinal >= 0));

    private static IEnumerable<int> PlanPrimingStreams(ExportPlan plan) =>
        plan.Clips
            .SelectMany(clip => clip.Audio)
            .Where(audio => audio.PrimingOrdinal >= 0)
            .Select(audio => audio.StreamIndex)
            .Distinct()
            .OrderBy(index => index);

    /// <summary>
    /// 音声のみの MP4 を作る（codec config を保つため raw/ADTS にしない）。
    /// 置き場所はキャッシュ配下の一時領域で、名前は一意にする（同時実行や残骸と衝突させない）。
    /// <para>
    /// 必要な区間だけ切り出せれば、録画全体で複製らない（1 時間録画で約 75 MB → 約 1 MB）。
    /// 切り出しは <c>-copyts</c> で行い、切り出したファイルの開始 PTS を実測して
    /// 必要な区間を含んでいることを確認する。確認できなければ全体の複製へ戻る
    /// （保存は失敗させない）。
    /// </para>
    /// </summary>
    private async Task<PrimingAudioSource> ExtractPrimingAudioAsync(
        ExportPlan plan,
        FfprobeDocument sourceProbe,
        int streamIndex,
        MediaTool ffmpeg,
        IProgress<ExportProgress>? progress,
        CancellationToken cancellationToken)
    {
        var stream = sourceProbe.Streams.FirstOrDefault(candidate => candidate.Index == streamIndex)
                     ?? throw new SourceChangedException($"保存計画の音声ストリーム {streamIndex} が元動画にありません。");
        Directory.CreateDirectory(_primingTempDirectory);

        var range = PrimingAudioWindow.Collect(plan, streamIndex);
        if (!range.IsEmpty)
        {
            var windowed = await TryExtractWindowAsync(plan, stream, streamIndex, ffmpeg, range, progress, cancellationToken)
                .ConfigureAwait(false);
            if (windowed is not null) return windowed;
        }

        return await ExtractWholeAudioAsync(plan, stream, streamIndex, ffmpeg, progress, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// 必要な区間だけを切り出して音声のみの MP4 を作る。
    /// 検証を通らなかったときは null（呼び出し側が全体複製へ戻る）。
    /// </summary>
    private async Task<PrimingAudioSource?> TryExtractWindowAsync(
        ExportPlan plan,
        FfprobeStreamInfo stream,
        int streamIndex,
        MediaTool ffmpeg,
        PrimingAudioWindow.Range range,
        IProgress<ExportProgress>? progress,
        CancellationToken cancellationToken)
    {
        var path = BuildPrimingAudioPath(plan, streamIndex);
        var arguments = new List<string>
        {
            "-hide_banner",
            "-nostdin",
            "-v", "error",
            "-y",
            // 元の時刻を保ったまま切り出す（切り出したファイルの開始 PTS を実測するため）。
            "-copyts",
            "-ss", PrimingAudioWindow.StartSeconds(range, stream.TimeBase),
            "-t", PrimingAudioWindow.LengthSeconds(range, stream.TimeBase),
            "-i", plan.Source.CanonicalPath,
            "-map", "0:" + streamIndex.ToString(CultureInfo.InvariantCulture),
            "-c", "copy",
            path,
        };

        var run = await ExportProcess
            .RunAsync(ffmpeg.ExecutablePath, arguments, timeout: ExportProcess.DefaultSaveTimeout, cancellationToken: cancellationToken)
            .ConfigureAwait(false);
        if (run.Canceled) throw new OperationCanceledException(cancellationToken);
        if (!run.Succeeded || run.TimedOut)
        {
            TryDelete(path, progress);
            return null;
        }

        if (!File.Exists(path) || new FileInfo(path).Length == 0)
        {
            TryDelete(path, progress);
            return null;
        }

        // 切り出したファイルの実際の開始 PTS を読み、 필요한区間を含んでいるか確認する。
        FfprobeDocument extracted;
        try
        {
            extracted = await _ffprobe.GetDocumentAsync(path, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            TryDelete(path, progress);
            return null;
        }

        var extractedStream = extracted.AudioStreams.FirstOrDefault();
        if (extractedStream?.StartPts is not { } startPts || extractedStream.TimeBase != stream.TimeBase)
        {
            TryDelete(path, progress);
            return null;
        }

        if (!PrimingAudioWindow.Covers(range, startPts, extractedStream.DurationTicks ?? 0))
        {
            // 必要な区間がそろっていない（境界の当たり方でごくまれに起きる）。全体複製へ戻る。
            TryDelete(path, progress);
            return null;
        }

        return new PrimingAudioSource(path, startPts, stream.TimeBase);
    }

    /// <summary>録画の音声トラック全体を複製する（従来の経路・フォールバック）。</summary>
    private async Task<PrimingAudioSource> ExtractWholeAudioAsync(
        ExportPlan plan,
        FfprobeStreamInfo stream,
        int streamIndex,
        MediaTool ffmpeg,
        IProgress<ExportProgress>? progress,
        CancellationToken cancellationToken)
    {
        var path = BuildPrimingAudioPath(plan, streamIndex);
        var arguments = new List<string>
        {
            "-hide_banner",
            "-nostdin",
            "-v", "error",
            "-y",
            "-i", plan.Source.CanonicalPath,
            "-map", "0:" + streamIndex.ToString(CultureInfo.InvariantCulture),
            "-c", "copy",
            path,
        };
        var run = await ExportProcess
            .RunAsync(ffmpeg.ExecutablePath, arguments, timeout: ExportProcess.DefaultSaveTimeout, cancellationToken: cancellationToken)
            .ConfigureAwait(false);
        if (run.Canceled) throw new OperationCanceledException(cancellationToken);
        if (run.TimedOut)
        {
            TryDelete(path, progress);
            throw new VerificationToolException(
                $"音声のみの複製が {ExportProcess.DefaultSaveTimeout.TotalMinutes:0} 分以内に終わりませんでした",
                run.StandardError);
        }

        if (!run.Succeeded)
        {
            TryDelete(path, progress);
            throw new VerificationToolException(
                $"音声のみの複製に失敗しました（終了コード {run.ExitCode}）",
                run.StandardError);
        }

        if (!File.Exists(path) || new FileInfo(path).Length == 0)
        {
            TryDelete(path, progress);
            throw new VerificationToolException("音声のみの複製が空です。", string.Empty);
        }

        var startPts = stream.StartPts ?? 0;
        return new PrimingAudioSource(path, startPts, stream.TimeBase);
    }

    /// <summary>音声のみの複製の一時ファイル名（一意にする）。</summary>
    private string BuildPrimingAudioPath(ExportPlan plan, int streamIndex) =>
        Path.Combine(
            _primingTempDirectory,
            "priming." + plan.PlanId + "." + Guid.NewGuid().ToString("N")[..8]
            + ".cliptrim-audio" + streamIndex.ToString(CultureInfo.InvariantCulture) + ".m4a");

    private static void DeletePrimingAudio(
        IReadOnlyDictionary<int, PrimingAudioSource> primingAudio,
        IProgress<ExportProgress>? progress)
    {
        foreach (var source in primingAudio.Values) TryDelete(source.Path, progress);
    }

    /// <summary>
    /// 一時ファイルの後始末。成功・失敗・キャンセルのいずれでも必ず呼ぶ。
    /// 消せなかった場合は黙って捨てず、利用者に出せる形（進捗メッセージ）で残す。
    /// 残ったファイルはキャッシュ配下の一時領域なので、次回の <see cref="CleanStalePrimingAudio"/> で片づく。
    /// </summary>
    private static void TryDelete(string path, IProgress<ExportProgress>? progress)
    {
        try
        {
            if (File.Exists(path)) File.Delete(path);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            progress?.Report(ExportProgress.Preparing(
                $"先行パケット保持用の一時ファイルを削除できませんでした（次回起動時に整理します）: {Truncate(path)} / {exception.Message}"));
        }
    }

    /// <summary>事前に複製した音声のみの入力（元動画の音声タイムラインを持つ）。</summary>
    public sealed record PrimingAudioSource(string Path, long StartPts, TimeBase TimeBase);

    /// <summary>
    /// ffmpeg の失敗理由を組み立てる。stderr の先頭（先頭数行）と末尾（要約）を両方出す。
    /// ffmpeg のエラー要約は末尾に出るため、先頭だけだと原因が分からない。
    /// </summary>
    private static string DescribeFailure(ExportProcessResult run, StringBuilder stderr)
    {
        var parts = new List<string>();
        var head = run.StandardErrorLines;
        if (head.Count > 0)
        {
            parts.Add(string.Join(" / ", head.Take(3)));
        }
        else if (stderr.Length > 0)
        {
            parts.Add(stderr.ToString().Trim());
        }

        var tail = run.StandardErrorTailLines;
        if (tail.Count > 0)
        {
            var tailText = string.Join(" / ", tail);
            if (!parts.Any(part => part.Contains(tailText, StringComparison.Ordinal)))
            {
                parts.Add(tailText);
            }
        }

        return parts.Count == 0 ? "理由不明" : string.Join(" / ", parts);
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
        IReadOnlyDictionary<int, PrimingAudioSource> primingAudio,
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

            var arguments = primingAudio.Count == 0
                ? BuildFfmpegArguments(plan, clip, sourceProbe, transaction.PartialPath)
                : BuildFfmpegArgumentsWithPriming(plan, clip, sourceProbe, transaction.PartialPath, primingAudio);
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
                        timeout: ExportProcess.DefaultSaveTimeout,
                        cancellationToken: cancellationToken,
                        // -progress の行は逐次処理するだけで、戻り値の stdout は使わない。
                        captureStandardOutput: false)
                    .ConfigureAwait(false);
            }            catch (Exception exception) when (exception is not OperationCanceledException)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return Failed(clip, ExportErrorCodes.FfmpegFailed, Truncate($"ffmpeg を起動できません: {exception.Message}"));
            }

            if (run.Canceled)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return Failed(clip, ExportErrorCodes.Cancelled, "キャンセルされました");
            }

            if (run.TimedOut)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return Failed(
                    clip,
                    ExportErrorCodes.FfmpegFailed,
                    Truncate($"ffmpeg が {ExportProcess.DefaultSaveTimeout.TotalMinutes:0} 分以内に終了しませんでした（保存先の I/O が停止している可能性があります）"));
            }

            if (!run.Succeeded)
            {
                await SafeAbortAsync(transaction).ConfigureAwait(false);
                return Failed(clip, ExportErrorCodes.FfmpegFailed, Truncate($"ffmpeg が終了コード {run.ExitCode} で失敗しました: {DescribeFailure(run, stderr)}"));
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

            // receipt は rename の前に残す（トランザクション側で行う）。
            // rename と receipt の間でプロセスが落ちても「出力があるのに receipt が無い」状態にならない。
            Func<CommittedOutput, CancellationToken, Task>? persistRecord = _receipts is null
                ? null
                : async (committed, ct) =>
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
                    await _receipts.SaveAsync(receipt, ct).ConfigureAwait(false);
                };

            var committed = await transaction.CommitAsync(persistRecord, cancellationToken).ConfigureAwait(false);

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

    /// <summary>
    /// 1 クリップを保存する。先行パケット保持が指定されていれば 2 入力で試し、
    /// 保存か検証が不合格なら単一入力経路（従来の合格方式）へ戻して保存を成立させる。
    /// </summary>
    private async Task<ExportClipResult> ExportClipWithPrimingFallbackAsync(
        ExportPlan plan,
        ExportClip clip,
        MediaTool ffmpeg,
        FfprobeDocument sourceProbe,
        IReadOnlyDictionary<int, PrimingAudioSource> primingAudio,
        string? primingUnavailable,
        int index,
        int total,
        IProgress<ExportProgress>? progress,
        CancellationToken cancellationToken)
    {
        if (!RequiresAudioPriming(clip))
        {
            _audioPrimingRoutes[clip.RangeId] = AudioPrimingRoute.NotRequested;
            return await ExportClipAsync(plan, clip, ffmpeg, sourceProbe, EmptyPrimingAudio, index, total, progress, cancellationToken)
                .ConfigureAwait(false);
        }

        var singleInputClip = WithoutAudioPriming(clip);
        if (primingUnavailable is not null || primingAudio.Count == 0)
        {
            progress?.Report(ClipMessage(ExportStage.Preparing, clip, index, total,
                $"先行パケットは保持せず単一入力で保存します{(primingUnavailable is null ? string.Empty : ": " + primingUnavailable)}"));
            var fallback = await ExportClipAsync(plan, singleInputClip, ffmpeg, sourceProbe, EmptyPrimingAudio, index, total, progress, cancellationToken)
                .ConfigureAwait(false);
            if (fallback is { Succeeded: true })
            {
                _audioPrimingRoutes[clip.RangeId] = AudioPrimingRoute.FallbackSingleInput;
                fallback = fallback with { EffectiveClip = singleInputClip };
            }

            return fallback;
        }

        var primed = await ExportClipAsync(plan, clip, ffmpeg, sourceProbe, primingAudio, index, total, progress, cancellationToken)
            .ConfigureAwait(false);
        if (primed.Succeeded)
        {
            _audioPrimingRoutes[clip.RangeId] = AudioPrimingRoute.PrimingUsed;
            return primed;
        }

        if (string.Equals(primed.ErrorCode, ExportErrorCodes.Cancelled, StringComparison.Ordinal))
        {
            return primed;
        }

        // 2 入力では合格しなかった（時間制御が合わない素材など）。保存を失敗させず現行方式へ戻す。
        progress?.Report(ClipMessage(ExportStage.Preparing, clip, index, total,
            $"先行パケット保持では合格しなかったため単一入力へ戻します: {primed.ErrorMessage}"));
        var retried = await ExportClipAsync(plan, singleInputClip, ffmpeg, sourceProbe, EmptyPrimingAudio, index, total, progress, cancellationToken)
            .ConfigureAwait(false);
        if (retried is { Succeeded: true })
        {
            _audioPrimingRoutes[clip.RangeId] = AudioPrimingRoute.FallbackSingleInput;
            retried = retried with { EffectiveClip = singleInputClip };
        }

        return retried;
    }

    private static readonly IReadOnlyDictionary<int, PrimingAudioSource> EmptyPrimingAudio =
        new Dictionary<int, PrimingAudioSource>();

    /// <summary>先行パケットを要求しない形にしたクリップ（単一入力経路の検証・引数生成に使う）。</summary>
    public static ExportClip WithoutAudioPriming(ExportClip clip) => clip with
    {
        Audio = clip.Audio
            .Select(audio => audio with { PrimingOrdinal = -1, PrimingPts = 0, PrimingIsPresented = false })
            .ToList(),
    };

    private static bool RequiresAudioPriming(ExportClip clip) => clip.Audio.Any(audio => audio.PrimingOrdinal >= 0);

    /// <summary>
    /// 元動画の編集情報が提示内容を変えている（AAC priming を隠している）場合、こちらの
    /// 先行パケット保持は前提が合わない（音声のみの複製の先頭も非提示になる）ため、
    /// 2 入力を試さず単一入力経路へ回す。MP4 以外や判定できない場合は試す（不合格なら戻す）。
    /// </summary>
    private static string? DescribePrimingUnavailable(ExportPlan plan, FfprobeDocument sourceProbe)
    {
        Mp4SampleTable? table;
        try
        {
            table = Mp4SampleTableReader.TryRead(plan.Source.CanonicalPath);
        }
        catch (Exception)
        {
            return null;
        }

        if (table is null) return null;
        var audioStreams = sourceProbe.AudioStreams;
        var audioTracks = table.AudioTracks;
        foreach (var audio in plan.Clips.SelectMany(clip => clip.Audio).Where(audio => audio.PrimingOrdinal >= 0))
        {
            var position = -1;
            for (var index = 0; index < audioStreams.Count; index++)
            {
                if (audioStreams[index].Index != audio.StreamIndex) continue;
                position = index;
                break;
            }

            if (position < 0 || position >= audioTracks.Count) return null;
            if (table.HasNoOpEditList(audioTracks[position])) continue;
            return "元動画の編集情報が提示範囲を変えているため、先行パケットは保持せず単一入力で保存します";
        }

        return null;
    }

    /// <summary>前回の異常終了などで残った複製を片づける（既定 1 日より古いものだけ）。</summary>
    private void CleanStalePrimingAudio(IProgress<ExportProgress>? progress)
    {
        try
        {
            if (!Directory.Exists(_primingTempDirectory)) return;
            var threshold = DateTime.UtcNow.AddDays(-1);
            foreach (var path in Directory.EnumerateFiles(_primingTempDirectory, "*.cliptrim-audio*.m4a"))
            {
                if (File.GetLastWriteTimeUtc(path) > threshold) continue;
                File.Delete(path);
            }
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            progress?.Report(ExportProgress.Preparing($"古い先行パケット用の複製を片づけられませんでした: {exception.Message}"));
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

    private static ExportProgress ClipMessage(ExportStage stage, ExportClip clip, int index, int total, string message) =>
        new(stage, new ExportClipProgress(index + 1, total, stage, clip.OutputFileName), message);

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
