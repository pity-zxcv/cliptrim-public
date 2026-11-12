using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 元動画の削除の Fake。実際にはファイルを消さず、成功したことにする。
/// 本番実装では対象と出力の同一性を再確認してから削除する（technical-spec §9）。
/// <para>
/// receipt の組み立て（<see cref="BuildReceipts"/>）は本番の ViewModel からここへ移した
/// （learning-plan §2 A3）。本物の receipt は保存領域にしか無く、削除サービスが自分で読み直す。
/// この Fake の receipt は <c>FAKEVOL</c> / <c>FAKEFILE</c> のダミーで、
/// <see cref="FakeExportService"/> の見かけ上の保存結果に合わせるためだけのもの。
/// 「Fake の receipt が本番経路へ流れ込む余地が無い」ことは次の 2 点で担保する:
/// <list type="bullet">
/// <item><see cref="ISourceRemovalService"/> は receipt を引数に持たない（本番の VM は receipt を渡せない）。</item>
/// <item>本番の配線（AppHost）は保存領域から読み直す VerifiedSourceRemovalService を使う。</item>
/// </list>
/// </para>
/// </summary>
public sealed class FakeSourceRemovalService : ISourceRemovalService
{
    private readonly TimeProvider _time;

    public FakeSourceRemovalService(TimeProvider? time = null) => _time = time ?? TimeProvider.System;

    public Task<SourceRemovalResult> RemoveSourceAsync(
        ExportPlan plan,
        ExportRunResult result,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(result);
        return Task.FromResult(new SourceRemovalResult(true, plan.Source.Size, null, null));
    }

    /// <summary>
    /// 削除時の receipt（ヘッドレス検証用）。本番では保存トランザクションが出力した receipt を
    /// 保存領域から読み直す。画面の検証では保存結果から同じ内容の receipt を組み立てる。
    /// </summary>
    public IReadOnlyList<OutputReceipt> BuildReceipts(ExportPlan plan, ExportRunResult run)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(run);
        var receipts = new List<OutputReceipt>();
        var now = _time.GetUtcNow();
        foreach (var clip in run.Succeeded)
        {
            receipts.Add(new OutputReceipt(
                clip.RangeId,
                clip.OutputPath,
                "FAKEVOL",
                "FAKEFILE",
                new string('c', 64),
                clip.Size,
                plan.PlanId,
                plan.EditRevision,
                now,
                VerificationLevel.Strong,
                true,
                plan.Source.Sha256));
        }

        return receipts;
    }
}
