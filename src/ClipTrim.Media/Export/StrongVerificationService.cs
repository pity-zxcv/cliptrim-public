using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.Media.Export;

/// <summary>実行ID付きの強検証。再実行時は前の処理を中止し、遅い通知を採用しない。</summary>
public sealed class StrongVerificationService : ISourceDeletionService
{
    private readonly OutputVerifier _verifier;
    private readonly SemaphoreSlim _verificationGate = new(1, 1);
    private readonly object _stateLock = new();
    private StrongVerificationState _state = new(false, false, null, null);
    private CancellationTokenSource? _activeCancellation;
    private Guid _activeRunId;

    public StrongVerificationService(OutputVerifier verifier) =>
        _verifier = verifier ?? throw new ArgumentNullException(nameof(verifier));

    public StrongVerificationState CurrentState
    {
        get { lock (_stateLock) return _state; }
    }

    public event EventHandler<StrongVerificationState>? StateChanged;

    public Task<StrongVerificationState> StartStrongVerificationAsync(
        ExportRunResult result, ExportPlan plan, CancellationToken cancellationToken = default, Guid? verificationRunId = null)
    {
        ArgumentNullException.ThrowIfNull(result);
        ArgumentNullException.ThrowIfNull(plan);
        if (!string.Equals(result.PlanId, plan.PlanId, StringComparison.Ordinal))
            throw new ArgumentException("保存結果と保存計画が一致しません。", nameof(result));

        var runId = verificationRunId ?? Guid.NewGuid();
        var cancellation = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        CancellationTokenSource? previous;
        lock (_stateLock)
        {
            previous = _activeCancellation;
            _activeCancellation = cancellation;
            _activeRunId = runId;
        }
        try { previous?.Cancel(); }
        catch (ObjectDisposedException) { /* 前の実行は既に終了した。 */ }
        SetState(new StrongVerificationState(true, false, 0, "強検証を開始しました"), plan.PlanId, runId);
        _ = Task.Run(() => RunAsync(result, plan, runId, cancellation), CancellationToken.None);
        return Task.FromResult(CurrentState);
    }

    private async Task RunAsync(ExportRunResult result, ExportPlan plan, Guid runId, CancellationTokenSource cancellation)
    {
        var token = cancellation.Token;
        var entered = false;
        try
        {
            // 前回の中止処理と新しい復号が同じverifierを同時に使わない。
            await _verificationGate.WaitAsync(token).ConfigureAwait(false);
            entered = true;
            var clipsById = plan.Clips.ToDictionary(c => c.RangeId);
            var targets = result.Clips.Where(c => c.Succeeded).ToList();
            var verified = new List<ExportClipResult>(targets.Count);
            foreach (var target in targets)
            {
                token.ThrowIfCancellationRequested();
                if (!clipsById.TryGetValue(target.RangeId, out var clip))
                    throw new InvalidOperationException("保存計画に範囲がありません。");
                clip = target.EffectiveClip ?? clip;
                try
                {
                    var report = await _verifier.VerifyAsync(plan, clip, target.OutputPath, VerificationLevel.Strong, token).ConfigureAwait(false);
                    verified.Add(target with
                    {
                        Succeeded = report.Passed, Verification = report,
                        ErrorCode = report.Passed ? null : ExportErrorCodes.VerificationFailed,
                        ErrorMessage = report.Passed ? null : report.Summary,
                    });
                }
                catch (OperationCanceledException) { throw; }
                catch (Exception ex)
                {
                    verified.Add(target with { Succeeded = false, ErrorCode = ExportErrorCodes.VerificationFailed, ErrorMessage = ex.Message });
                }
                SetState(new StrongVerificationState(true, false, (double)verified.Count / targets.Count,
                    $"強検証 {verified.Count}/{targets.Count}", verified.ToList()), plan.PlanId, runId);
            }
            token.ThrowIfCancellationRequested();
            var ready = result.AllSucceeded && plan.Clips.Count > 0 && verified.Count == plan.Clips.Count
                && verified.Select(c => c.RangeId).Distinct().Count() == plan.Clips.Count && verified.All(c => c.Succeeded);
            SetState(new StrongVerificationState(false, ready, 1,
                ready ? "強検証が完了しました" : "強検証に失敗した出力があります", verified.ToList()), plan.PlanId, runId);
        }
        catch (OperationCanceledException)
        {
            SetState(new StrongVerificationState(false, false, null, "強検証を中止しました"), plan.PlanId, runId);
        }
        catch (Exception ex)
        {
            SetState(new StrongVerificationState(false, false, null, "強検証に失敗しました: " + ex.Message), plan.PlanId, runId);
        }
        finally
        {
            if (entered) _verificationGate.Release();
            lock (_stateLock)
            {
                if (ReferenceEquals(_activeCancellation, cancellation)) _activeCancellation = null;
            }
            cancellation.Dispose();
        }
    }

    private void SetState(StrongVerificationState state, string planId, Guid runId)
    {
        state = state with { PlanId = planId, VerificationRunId = runId };
        lock (_stateLock)
        {
            if (_activeRunId != runId) return;
            _state = state;
        }
        StateChanged?.Invoke(this, state);
    }
}
