using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;
using ClipTrim.Desktop.Diagnostics;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 保存処理の入出力をログに残す薄いデコレーター。失敗時はどのチェックが落ちたかを記録する。
/// </summary>
internal sealed class LoggingExportService : IExportService
{
    private readonly IExportService _inner;
    private readonly SourceFingerprintCache _fingerprints;

    public LoggingExportService(IExportService inner, SourceFingerprintCache fingerprints)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        _fingerprints = fingerprints ?? throw new ArgumentNullException(nameof(fingerprints));
    }

    public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        var watch = Stopwatch.StartNew();
        // 保存前に元動画の完全指紋を確定する（technical-spec §8.2）。
        // 開いた直後から低優先度で先読みしているので、通常はここで待たない。
        if (plan.Source.Sha256.Length != 64)
        {
            if (SourceFingerprintCache.MatchesPlan(plan.Source, out var reason))
            {
                var started = Stopwatch.GetTimestamp();
                var fingerprint = await _fingerprints.GetOrComputeAsync(plan.Source.CanonicalPath, cancellationToken).ConfigureAwait(false);
                var waited = Stopwatch.GetElapsedTime(started);
                plan = plan with { Source = plan.Source.WithFingerprint(fingerprint) };
                Log.Write($"export: source fingerprint {fingerprint[..16]}… ({plan.Source.Size} bytes, wait {waited.TotalMilliseconds:0} ms)");
            }
            else
            {
                // 計画作成後に元動画が変わっている。指紋を捏造せず、保存側の変更検出に委ねる。
                Log.Write("export: source changed before save: " + reason);
            }
        }

        Log.Write($"export: start plan={plan.PlanId} clips={plan.Clips.Count} dir={plan.OutputDirectory} sourceSha={plan.Source.Sha256.Length} movieTb={plan.MovieTimeBase}");
        foreach (var clip in plan.Clips)
        {
            Log.Write($"export: clip {clip.OrdinalInList} {clip.OutputFileName} video={clip.VideoInPts}..{clip.VideoOutPtsExclusive} frames={clip.VideoFrameCount} audio={clip.Audio.Count} sampleBytes={clip.SampleBytes}");
        }

        // 進捗メッセージ（AAC priming のフォールバック理由など）を後から追えるようにログへ残す。
        var loggingProgress = new Progress<ExportProgress>(value =>
        {
            if (!string.IsNullOrEmpty(value.Message)) Log.Write("export: progress " + value.Message);
            progress?.Report(value);
        });

        ExportRunResult result;
        try
        {
            result = await _inner.RunAsync(plan, loggingProgress, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            Log.WriteException("export: threw", ex);
            throw;
        }

        Log.Write($"export: done in {watch.ElapsedMilliseconds} ms cancelled={result.Cancelled} ok={result.Succeeded.Count} failed={result.Failed.Count}");
        foreach (var clip in result.Clips)
        {
            if (clip.Succeeded)
            {
                Log.Write($"export: ok {clip.OutputPath} size={clip.Size} priming={clip.AudioPrimingMode} verify={clip.Verification?.Summary}");
                continue;
            }

            Log.Write($"export: FAILED {clip.RangeId} priming={clip.AudioPrimingMode} code={clip.ErrorCode} message={clip.ErrorMessage}");
            if (clip.Verification is { } report)
            {
                foreach (var check in report.Checks)
                {
                    Log.Write($"export: check {check.Code} pass={check.Passed} mismatches={check.MismatchCount} detail={check.Detail}");
                }
            }
        }

        return result;
    }
}