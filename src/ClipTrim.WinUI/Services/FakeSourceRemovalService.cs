using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 元動画の削除の Fake。実際にはファイルを消さず、成功したことにする。
/// 本番実装では対象と出力の同一性を再確認してから削除する（technical-spec §9）。
/// </summary>
public sealed class FakeSourceRemovalService : ISourceRemovalService
{
    public Task<SourceRemovalResult> RemoveSourceAsync(ExportPlan plan, ExportRunResult result, IReadOnlyList<OutputReceipt> receipts, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        return Task.FromResult(new SourceRemovalResult(true, plan.Source.Size, null, null));
    }
}
