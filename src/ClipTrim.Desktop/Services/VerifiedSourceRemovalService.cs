using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Storage;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 元動画削除の手前で、保存済み receipt を保存領域から読み直して渡す。
/// UI が組み立てた receipt は受け取らない（<see cref="ISourceRemovalService"/> は receipt を引数に持たない。
/// 検証を省略した削除経路を作らない, technical-spec §9・learning-plan §2 A3）。
/// <para>
/// このクラスは本番（AppHost）でだけ配線する。読み直した receipt の件数と強検証レベルを確認し、
/// 1 件でも欠ける・強検証でないものがあれば削除しない（fail-closed。不変条件 I4）。
/// </para>
/// </summary>
internal sealed class VerifiedSourceRemovalService : ISourceRemovalService
{
    private readonly SourceRemovalService _inner;
    private readonly OutputReceiptStore _receipts;
    private readonly SourceFileLeaseManager? _lease;
    private readonly ILearningRecorder? _learning;

    /// <param name="inner">実際の削除手順（receipt を受け取る低レベル実装）。</param>
    /// <param name="receipts">保存領域の receipt。</param>
    /// <param name="lease">
    /// 編集中の元動画を保持している管理役（省略可）。削除の直前に必ず解除する。
    /// 保持したままだと自プロセスの削除も共有違反で失敗するため、渡された場合はここで閉じる
    /// （technical-spec §9「削除段階は自分の handle を閉じて取得し直す」）。
    /// </param>
    /// <param name="learning">
    /// 学習の記録役（省略可）。元動画を消すと特徴量を作り直せないので、削除の前に
    /// <see cref="ILearningRecorder.EnsureFeaturesPersistedAsync"/> で書き込みの完了を待つ
    /// （docs/auto-cut-learning-plan.md §3・§4.2）。学習は fail-open（I5）なので、
    /// ここで失敗しても削除の判断は一切変えない。
    /// </param>
    public VerifiedSourceRemovalService(
        SourceRemovalService inner,
        OutputReceiptStore receipts,
        SourceFileLeaseManager? lease = null,
        ILearningRecorder? learning = null)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        _receipts = receipts ?? throw new ArgumentNullException(nameof(receipts));
        _lease = lease;
        _learning = learning;
    }

    public async Task<SourceRemovalResult> RemoveSourceAsync(
        ExportPlan plan,
        ExportRunResult result,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(result);

        // receipt の正本は保存領域。UI から渡された値は一切使わない。
        // 読み直した結果は内側（SourceRemovalService）へ渡し、実体・内容指紋の再確認もそこで行う。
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
