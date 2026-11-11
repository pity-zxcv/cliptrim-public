using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 削除前の強検証の Fake。保存成功後に低優先度で進み、完了すると Ready になる流れを再現する。
/// 実際の全復号・再照合は行わない。
/// </summary>
public sealed class FakeSourceDeletionService : ISourceDeletionService, IDisposable
{
    private readonly object _gate = new();
    private CancellationTokenSource? _cts;
    private StrongVerificationState _state = new(false, false, null, null);

    /// <summary>強検証にかける時間（段階表示の確認用）。</summary>
    public TimeSpan Duration { get; set; } = TimeSpan.FromMilliseconds(2400);

    public StrongVerificationState CurrentState => _state;

    public event EventHandler<StrongVerificationState>? StateChanged;

    public async Task<StrongVerificationState> StartStrongVerificationAsync(ExportRunResult result, ExportPlan plan, CancellationToken cancellationToken = default, Guid? verificationRunId = null)
    {
        ArgumentNullException.ThrowIfNull(result);
        ArgumentNullException.ThrowIfNull(plan);

        CancellationTokenSource cts;
        lock (_gate)
        {
            _cts?.Cancel();
            _cts?.Dispose();
            _cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            cts = _cts;
        }

        var token = cts.Token;
        var runId = verificationRunId ?? Guid.NewGuid();
        void Publish(StrongVerificationState state)
        {
            lock (_gate)
            {
                if (!ReferenceEquals(_cts, cts)) return;
                SetState(state with { PlanId = plan.PlanId, VerificationRunId = runId });
            }
        }
        Publish(new StrongVerificationState(true, false, 0, "出力を最後まで復号しています"));

        const int steps = 20;
        try
        {
            for (var i = 1; i <= steps; i++)
            {
                await Task.Delay(TimeSpan.FromMilliseconds(Math.Max(1, Duration.TotalMilliseconds / steps)), token).ConfigureAwait(false);
                var fraction = (double)i / steps;
                var message = fraction < 0.6 ? "出力を最後まで復号しています"
                    : fraction < 0.9 ? "圧縮パケットを再照合しています"
                    : "削除条件を確認しています";
                Publish(new StrongVerificationState(true, false, fraction, message));
            }
            Publish(new StrongVerificationState(false, true, 1, "準備完了", result.Clips));
            return _state;
        }
        catch (OperationCanceledException)
        {
            Publish(new StrongVerificationState(false, false, null, "確認を中止しました"));
            return _state;
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            _cts?.Cancel();
            _cts?.Dispose();
            _cts = null;
        }
    }

    private void SetState(StrongVerificationState state)
    {
        _state = state;
        StateChanged?.Invoke(this, state);
    }
}
