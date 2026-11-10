using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Storage;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 保存成功後の強検証を実行し、完了したら receipt を「強検証済み」に書き換える。
/// <para>
/// 保存時の receipt は Standard 検証で作られる。元動画の削除は Strong 検証済みの receipt を要求するため
/// （technical-spec §9）、検証が通った時点で receipt を更新しておく。検証を省略した削除経路は作らない。
/// </para>
/// </summary>
internal sealed class ReceiptVerificationService : ISourceDeletionService
{
    private readonly ISourceDeletionService _inner;
    private readonly OutputReceiptStore _receipts;
    private readonly object _lock = new();
    private ExportPlan? _plan;
    private ExportRunResult? _result;

    public ReceiptVerificationService(ISourceDeletionService inner, OutputReceiptStore receipts)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        _receipts = receipts ?? throw new ArgumentNullException(nameof(receipts));
        _inner.StateChanged += OnInnerStateChanged;
    }

    public StrongVerificationState CurrentState => _inner.CurrentState;

    public event EventHandler<StrongVerificationState>? StateChanged;

    public Task<StrongVerificationState> StartStrongVerificationAsync(
        ExportRunResult result,
        ExportPlan plan,
        CancellationToken cancellationToken = default)
    {
        lock (_lock)
        {
            _plan = plan;
            _result = result;
        }

        return _inner.StartStrongVerificationAsync(result, plan, cancellationToken);
    }

    private void OnInnerStateChanged(object? sender, StrongVerificationState state)
    {
        StateChanged?.Invoke(this, state);
        if (!state.Ready) return;

        ExportPlan? plan;
        ExportRunResult? result;
        lock (_lock)
        {
            plan = _plan;
            result = _result;
        }

        if (plan is null || result is null) return;
        _ = Task.Run(async () =>
        {
            try
            {
                await PersistStrongReceiptsAsync(plan, result, state).ConfigureAwait(false);
            }
            catch (Exception ex)
            {
                Interop.Log.WriteException("receipt upgrade failed", ex);
            }
        });
    }

    private async Task PersistStrongReceiptsAsync(ExportPlan plan, ExportRunResult result, StrongVerificationState state)
    {
        var verifiedIds = new HashSet<Guid>();
        if (state.VerifiedClips is { } verified)
        {
            foreach (var clip in verified.Where(c => c.Succeeded && c.Verification is { Passed: true }))
            {
                verifiedIds.Add(clip.RangeId);
            }
        }

        foreach (var clip in plan.Clips)
        {
            if (!verifiedIds.Contains(clip.RangeId)) continue;
            var receipt = await _receipts.TryLoadAsync(plan.PlanId, clip.RangeId).ConfigureAwait(false);
            if (receipt is null)
            {
                Interop.Log.Write($"receipt upgrade: receipt がありません {plan.PlanId}/{clip.RangeId}");
                continue;
            }

            if (receipt.VerifiedLevel == VerificationLevel.Strong && receipt.Verified) continue;
            // 元動画のパスも記録しておく。起動時の receipt 整理で「元動画も出力も無い」ことを確認するため。
            await _receipts.SaveWithSourceAsync(
                receipt with { VerifiedLevel = VerificationLevel.Strong, Verified = true },
                plan.Source.CanonicalPath).ConfigureAwait(false);
            Interop.Log.Write($"receipt upgraded to Strong: {clip.OutputFileName}");
        }
    }
}
