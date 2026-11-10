using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;
using ClipTrim.Media.Probe;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 保存処理の入出力をログに残す薄いデコレーター。失敗時はどのチェックが落ちたかを記録する。
/// </summary>
internal sealed class LoggingExportService : IExportService
{
    private readonly IExportService _inner;

    public LoggingExportService(IExportService inner)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
    }

    public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        var watch = Stopwatch.StartNew();
        // 保存前に元動画の完全指紋を確定する（technical-spec §8.2）。開いた時点では計算していない。
        if (plan.Source.Sha256.Length != 64)
        {
            var fingerprint = await FileFingerprint.ComputeSha256Async(plan.Source.CanonicalPath, cancellationToken: cancellationToken).ConfigureAwait(false);
            plan = plan with { Source = plan.Source.WithFingerprint(fingerprint) };
            Log.Write($"export: source fingerprint {fingerprint[..16]}… ({plan.Source.Size} bytes)");
        }

        Log.Write($"export: start plan={plan.PlanId} clips={plan.Clips.Count} dir={plan.OutputDirectory} sourceSha={plan.Source.Sha256.Length} movieTb={plan.MovieTimeBase}");
        foreach (var clip in plan.Clips)
        {
            Log.Write($"export: clip {clip.OrdinalInList} {clip.OutputFileName} video={clip.VideoInPts}..{clip.VideoOutPtsExclusive} frames={clip.VideoFrameCount} audio={clip.Audio.Count} sampleBytes={clip.SampleBytes}");
        }

        ExportRunResult result;
        try
        {
            result = await _inner.RunAsync(plan, progress, cancellationToken).ConfigureAwait(false);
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
                Log.Write($"export: ok {clip.OutputPath} size={clip.Size} verify={clip.Verification?.Summary}");
                continue;
            }

            Log.Write($"export: FAILED {clip.RangeId} code={clip.ErrorCode} message={clip.ErrorMessage}");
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