using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 無劣化保存の Fake。段階（準備 → 書き出し → データ確認 → 保存）と進捗、キャンセルだけを再現する。
/// 実際の ffmpeg 実行・パケット照合は行わない。実装が入ったら IExportService を差し替える。
/// </summary>
public sealed class FakeExportService : IExportService
{
    public TimeSpan PerClipWriteTime { get; set; } = TimeSpan.FromMilliseconds(700);

    public TimeSpan PerClipVerifyTime { get; set; } = TimeSpan.FromMilliseconds(450);

    public TimeSpan PreparingTime { get; set; } = TimeSpan.FromMilliseconds(260);

    public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        var results = new List<ExportClipResult>(plan.Clips.Count);
        var completedAt = DateTimeOffset.UtcNow;

        progress?.Report(ExportProgress.Preparing("保存範囲と保存先を固定しています"));
        await DelayAsync(PreparingTime, cancellationToken).ConfigureAwait(false);

        try
        {
            await Task.Delay(1, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return new ExportRunResult(plan.PlanId, results, true, completedAt);
        }

        for (var i = 0; i < plan.Clips.Count; i++)
        {
            var clip = plan.Clips[i];
            var ordinal = i + 1;

            try
            {
                progress?.Report(new ExportProgress(ExportStage.Writing, new ExportClipProgress(ordinal, plan.Clips.Count, ExportStage.Writing, clip.OutputFileName, 0), "書き出しています"));
                var writeSteps = 8;
                for (var step = 1; step <= writeSteps; step++)
                {
                    await DelayAsync(Scale(PerClipWriteTime, step, writeSteps), cancellationToken).ConfigureAwait(false);
                    progress?.Report(new ExportProgress(ExportStage.Writing, new ExportClipProgress(ordinal, plan.Clips.Count, ExportStage.Writing, clip.OutputFileName, (double)step / writeSteps), null));
                }

                progress?.Report(new ExportProgress(ExportStage.Verifying, new ExportClipProgress(ordinal, plan.Clips.Count, ExportStage.Verifying, clip.OutputFileName, 0), "圧縮パケットを照合しています"));
                await DelayAsync(PerClipVerifyTime, cancellationToken).ConfigureAwait(false);

                progress?.Report(new ExportProgress(ExportStage.Committing, new ExportClipProgress(ordinal, plan.Clips.Count, ExportStage.Committing, clip.OutputFileName, 1), "正式名へ変更しています"));
                await DelayAsync(TimeSpan.FromMilliseconds(120), cancellationToken).ConfigureAwait(false);

                results.Add(new ExportClipResult(
                    clip.RangeId,
                    Path.Combine(plan.OutputDirectory, clip.OutputFileName),
                    true,
                    clip.EstimatedBytes,
                    FakeVerificationReport(),
                    null,
                    null));

                progress?.Report(new ExportProgress(ExportStage.Completed, new ExportClipProgress(ordinal, plan.Clips.Count, ExportStage.Completed, clip.OutputFileName, 1), null));
            }
            catch (OperationCanceledException)
            {
                results.Add(new ExportClipResult(clip.RangeId, clip.OutputFileName, false, 0, null, "cancelled", "キャンセルされました"));
                return new ExportRunResult(plan.PlanId, results, true, DateTimeOffset.UtcNow);
            }
            catch (Exception ex)
            {
                results.Add(new ExportClipResult(clip.RangeId, clip.OutputFileName, false, 0, null, "failed", ex.Message));
            }
        }

        return new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.UtcNow);
    }

    private static VerificationReport FakeVerificationReport() =>
        new(
            DateTimeOffset.UtcNow,
            VerificationLevel.Standard,
            true,
            new[]
            {
                new VerificationCheck(VerificationCheckCode.VideoPayload, true, "全映像パケットの payload 一致"),
                new VerificationCheck(VerificationCheckCode.AudioPayload, true, "音声 access unit 一致"),
                new VerificationCheck(VerificationCheckCode.VideoTimestamps, true, "PTS/DTS 一致"),
                new VerificationCheck(VerificationCheckCode.BoundaryDecode, true, "開始境界を単独復号"),
            },
            "fake-export",
            "0.0.0-fake");

    private static TimeSpan Scale(TimeSpan total, int step, int steps) =>
        TimeSpan.FromMilliseconds(Math.Max(1, total.TotalMilliseconds / steps));

    private static Task DelayAsync(TimeSpan delay, CancellationToken cancellationToken) =>
        delay <= TimeSpan.Zero ? Task.CompletedTask : Task.Delay(delay, cancellationToken);
}
