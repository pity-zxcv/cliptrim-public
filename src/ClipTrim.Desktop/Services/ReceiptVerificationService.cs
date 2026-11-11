using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Storage;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 実行元の保存計画と強検証IDを照合し、receiptの永続化が終わってから削除可能と通知する。
/// </summary>
internal sealed class ReceiptVerificationService : ISourceDeletionService
{
    private readonly ISourceDeletionService _inner;
    private readonly OutputReceiptStore _receipts;
    private readonly SemaphoreSlim _transitionGate = new(1, 1);
    private readonly object _stateLock = new();
    private VerificationContext? _context;
    private StrongVerificationState _state = new(false, false, null, null);

    public ReceiptVerificationService(ISourceDeletionService inner, OutputReceiptStore receipts)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        _receipts = receipts ?? throw new ArgumentNullException(nameof(receipts));
        _inner.StateChanged += OnInnerStateChanged;
    }

    public StrongVerificationState CurrentState
    {
        get { lock (_stateLock) return _state; }
    }

    public event EventHandler<StrongVerificationState>? StateChanged;

    public async Task<StrongVerificationState> StartStrongVerificationAsync(
        ExportRunResult result,
        ExportPlan plan,
        CancellationToken cancellationToken = default,
        Guid? verificationRunId = null)
    {
        ArgumentNullException.ThrowIfNull(result);
        ArgumentNullException.ThrowIfNull(plan);
        if (!string.Equals(result.PlanId, plan.PlanId, StringComparison.Ordinal))
            throw new ArgumentException("保存結果と保存計画が一致しません。", nameof(result));

        var context = new VerificationContext(plan, result, verificationRunId ?? Guid.NewGuid());
        Task<StrongVerificationState> started;
        // 新しい実行の開始とreceipt更新を直列化する。古い実行が同じ記録を後から更新しない。
        await _transitionGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            lock (_stateLock) _context = context;
            Publish(context, new StrongVerificationState(true, false, 0, "強検証を開始しました"));
            // 開始の順序も固定する。遅れて起動した旧実行が新実行を中止しないようにする。
            started = _inner.StartStrongVerificationAsync(result, plan, cancellationToken, context.RunId);
        }
        catch
        {
            Publish(context, new StrongVerificationState(false, false, null, "強検証を開始できませんでした"));
            throw;
        }
        finally { _transitionGate.Release(); }

        try
        {
            await started.ConfigureAwait(false);
        }
        catch
        {
            Publish(context, new StrongVerificationState(false, false, null, "強検証を開始できませんでした"));
            throw;
        }
        return CurrentState;
    }

    private void OnInnerStateChanged(object? sender, StrongVerificationState state) =>
        _ = HandleStateAsync(state);

    private async Task HandleStateAsync(StrongVerificationState state)
    {
        await _transitionGate.WaitAsync().ConfigureAwait(false);
        VerificationContext? context = null;
        try
        {
            lock (_stateLock) context = _context;
            if (context is null || state.VerificationRunId != context.RunId
                || !string.Equals(state.PlanId, context.Plan.PlanId, StringComparison.Ordinal)) return;

            if (!state.Ready)
            {
                Publish(context, state);
                return;
            }

            Publish(context, state with { Running = true, Ready = false, Message = "検証結果を記録しています" });
            await PersistStrongReceiptsAsync(context, state).ConfigureAwait(false);
            // Readyは全記録の書き込み成功後だけ公開する。失敗時に削除ボタンを有効にしない。
            Publish(context, state);
        }
        catch (Exception ex)
        {
            if (context is not null)
                Publish(context, new StrongVerificationState(false, false, null, "検証結果を記録できませんでした"));
            Interop.Log.WriteException("receipt upgrade failed", ex);
        }
        finally { _transitionGate.Release(); }
    }

    private async Task PersistStrongReceiptsAsync(VerificationContext context, StrongVerificationState state)
    {
        var plan = context.Plan;
        var verified = state.VerifiedClips ?? Array.Empty<ExportClipResult>();
        if (!context.Result.AllSucceeded || plan.Clips.Count == 0 || verified.Count != plan.Clips.Count
            || verified.Select(c => c.RangeId).Distinct().Count() != verified.Count)
            throw new InvalidOperationException("全クリップの強検証結果が揃っていません。");

        var verifiedById = verified.ToDictionary(c => c.RangeId);
        var exportedById = context.Result.Clips.ToDictionary(c => c.RangeId);
        foreach (var clip in plan.Clips)
        {
            if (!verifiedById.TryGetValue(clip.RangeId, out var checkedClip)
                || !exportedById.TryGetValue(clip.RangeId, out var exported)
                || !checkedClip.Succeeded
                || checkedClip.Verification is not { Passed: true, Level: VerificationLevel.Strong }
                || !SamePath(checkedClip.OutputPath, exported.OutputPath))
                throw new InvalidOperationException("保存結果と強検証の対象が一致しません。");

            var receipt = await _receipts.TryLoadAsync(plan.PlanId, clip.RangeId).ConfigureAwait(false);
            if (receipt is null || receipt.EditRevision != plan.EditRevision
                || receipt.Size != checkedClip.Size || !SamePath(receipt.OutputPath, checkedClip.OutputPath)
                || (plan.Source.HasContentFingerprint
                    && !string.Equals(receipt.SourceSha256, plan.Source.Sha256, StringComparison.OrdinalIgnoreCase)))
                throw new InvalidOperationException("保存記録と強検証の対象が一致しません。");

            await _receipts.SaveWithSourceAsync(
                receipt with { VerifiedLevel = VerificationLevel.Strong, Verified = true },
                plan.Source.CanonicalPath).ConfigureAwait(false);
        }
    }

    private void Publish(VerificationContext context, StrongVerificationState state)
    {
        state = state with { PlanId = context.Plan.PlanId, VerificationRunId = context.RunId };
        lock (_stateLock)
        {
            if (!ReferenceEquals(_context, context)) return;
            _state = state;
        }
        StateChanged?.Invoke(this, state);
    }

    private static bool SamePath(string a, string b) =>
        string.Equals(Path.GetFullPath(a), Path.GetFullPath(b), StringComparison.OrdinalIgnoreCase);

    private sealed record VerificationContext(ExportPlan Plan, ExportRunResult Result, Guid RunId);
}
