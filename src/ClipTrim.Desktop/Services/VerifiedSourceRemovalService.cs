using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Storage;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 元動画削除の手前で、保存済み receipt を保存領域から読み直して渡す。
/// UI が組み立てた receipt は使わない（検証を省略した削除経路を作らない, technical-spec §9）。
/// </summary>
internal sealed class VerifiedSourceRemovalService : ISourceRemovalService
{
    private readonly ISourceRemovalService _inner;
    private readonly OutputReceiptStore _receipts;
    private readonly SourceFileLeaseManager? _lease;

    /// <param name="inner">実際の削除手順。</param>
    /// <param name="receipts">保存領域の receipt。</param>
    /// <param name="lease">
    /// 編集中の元動画を保持している管理役（省略可）。削除の直前に必ず解除する。
    /// 保持したままだと自プロセスの削除も共有違反で失敗するため、渡された場合はここで閉じる
    /// （technical-spec §9「削除段階は自分の handle を閉じて取得し直す」）。
    /// </param>
    public VerifiedSourceRemovalService(ISourceRemovalService inner, OutputReceiptStore receipts, SourceFileLeaseManager? lease = null)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        _receipts = receipts ?? throw new ArgumentNullException(nameof(receipts));
        _lease = lease;
    }

    public async Task<SourceRemovalResult> RemoveSourceAsync(
        ExportPlan plan,
        ExportRunResult result,
        IReadOnlyList<OutputReceipt> receipts,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(result);

        var wanted = plan.Clips.Select(clip => clip.RangeId).ToHashSet();
        var stored = (await _receipts.LoadAllAsync(cancellationToken).ConfigureAwait(false))
            .Where(receipt => string.Equals(receipt.PlanId, plan.PlanId, StringComparison.Ordinal) && wanted.Contains(receipt.RangeId))
            .ToList();

        if (stored.Count != plan.Clips.Count)
        {
            Interop.Log.Write($"remove source: receipt 不足 stored={stored.Count} expected={plan.Clips.Count}");
            return new SourceRemovalResult(false, 0, "receipt-missing", "保存記録を確認できないため元動画を削除できません。");
        }

        var notStrong = stored.Where(receipt => !receipt.Verified || receipt.VerifiedLevel != VerificationLevel.Strong).ToList();
        if (notStrong.Count > 0)
        {
            Interop.Log.Write($"remove source: 強検証未完了 {notStrong.Count} 件");
            return new SourceRemovalResult(false, 0, "not-strong-verified", "強検証が完了していないため元動画を削除できません。");
        }

        // 削除の直前に元動画の読み取り保持を閉じる（開いたままだと削除が共有違反になる）。
        if (_lease is { IsHeld: true })
        {
            Interop.Log.Write("remove source: 読み取り保持を解除します " + _lease.CurrentPath);
            _lease.Release();
        }

        return await _inner.RemoveSourceAsync(plan, result, stored, cancellationToken).ConfigureAwait(false);
    }
}
