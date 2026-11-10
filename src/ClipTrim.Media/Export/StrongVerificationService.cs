using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.Media.Export;

/// <summary>
/// 保存成功後の強検証（technical-spec §9、ui-spec §7）。元動画の削除可否はこの結果にだけ従う。
/// 低優先度で裏実行し、検証を省略した削除は提供しない。
/// </summary>
public sealed class StrongVerificationService : ISourceDeletionService
{
    private readonly OutputVerifier _verifier;
    private readonly object _stateLock = new();
    private StrongVerificationState _state = new(false, false, null, null);

    public StrongVerificationService(OutputVerifier verifier)
    {
        _verifier = verifier ?? throw new ArgumentNullException(nameof(verifier));
    }

    public StrongVerificationState CurrentState
    {
        get
        {
            lock (_stateLock) return _state;
        }
    }

    public event EventHandler<StrongVerificationState>? StateChanged;

    public Task<StrongVerificationState> StartStrongVerificationAsync(
        ExportRunResult result,
        ExportPlan plan,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(result);
        ArgumentNullException.ThrowIfNull(plan);
        SetState(new StrongVerificationState(true, false, 0, "強検証を開始しました"));
        _ = Task.Run(() => RunAsync(result, plan, cancellationToken), CancellationToken.None);
        return Task.FromResult(CurrentState);
    }

    private async Task RunAsync(ExportRunResult result, ExportPlan plan, CancellationToken cancellationToken)
    {
        var clipsById = plan.Clips.ToDictionary(clip => clip.RangeId);
        var targets = result.Clips.Where(clip => clip.Succeeded).ToList();
        var verified = new List<ExportClipResult>(targets.Count);
        var index = 0;
        foreach (var target in targets)
        {
            if (cancellationToken.IsCancellationRequested) break;
            if (!clipsById.TryGetValue(target.RangeId, out var clip))
            {
                verified.Add(target with { Succeeded = false, ErrorCode = "plan-mismatch", ErrorMessage = "保存計画に範囲がありません" });
                index++;
                continue;
            }

            try
            {
                var report = await _verifier
                    .VerifyAsync(plan, clip, target.OutputPath, VerificationLevel.Strong, cancellationToken)
                    .ConfigureAwait(false);
                verified.Add(target with
                {
                    Succeeded = report.Passed,
                    Verification = report,
                    ErrorCode = report.Passed ? null : ExportErrorCodes.VerificationFailed,
                    ErrorMessage = report.Passed ? null : report.Summary,
                });
            }
            catch (OperationCanceledException)
            {
                break;
            }
            catch (Exception exception)
            {
                verified.Add(target with
                {
                    Succeeded = false,
                    ErrorCode = ExportErrorCodes.VerificationFailed,
                    ErrorMessage = exception.Message,
                });
            }

            index++;
            var fraction = targets.Count == 0 ? (double?)null : (double)index / targets.Count;
            SetState(new StrongVerificationState(true, false, fraction, $"強検証 {index}/{targets.Count}", verified.ToList()));
        }

        var ready = verified.Count == targets.Count && verified.All(clip => clip.Succeeded);
        SetState(new StrongVerificationState(
            false,
            ready,
            1.0,
            ready ? "強検証が完了しました" : "強検証に失敗した出力があります",
            verified.ToList()));
    }

    private void SetState(StrongVerificationState state)
    {
        lock (_stateLock) _state = state;
        StateChanged?.Invoke(this, state);
    }
}
