using ClipTrim.Core.Editing;

namespace ClipTrim.Core.Planning;

/// <summary>
/// 保存対象になるクリップの判定（technical-spec §6・§8、ui-spec §4.5、docs/auto-cut-learning-plan.md §6.1）。
/// 保存計画・容量見積もり・保存前検査で同じ規則を使うために1か所へ集める。
/// </summary>
/// <remarks>
/// 除外する理由:
/// <list type="bullet">
/// <item><description>開始または終了が未設定（未完成）。保存対象から外す（除外を明示して残りを保存する）。</description></item>
/// <item><description>空・逆転。保存対象から外す。</description></item>
/// <item><description>安全境界（映像の独立復号開始点）の上にない。画面に表示した範囲＝保存される範囲を守るため保存しない。</description></item>
/// <item><description>先に現れたクリップと完全に重複。保存対象から外す。</description></item>
/// </list>
/// <para>
/// さらに、提案から作られた未確認のクリップ（<see cref="CutRange.Review"/> が
/// <see cref="ReviewState.Pending"/>）は保存対象から外し、<see cref="BlockingIssues"/> でも報告する
/// （docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。UI のボタン制御だけに頼らず、保存計画を作る
/// この層で止めることで、提案が確認されないまま保存される経路を無くす。未完成クリップと違い
/// 「除外してよい」ものではないので、1件でもあれば保存全体を止める。
/// </para>
/// 並び順は <see cref="ClipSet.OrderedClips"/>（元の開始時刻順）に従い、重複判定も並び順の先勝ちで行う。
/// </remarks>
public static class ExportableClipSelector
{
    /// <summary>保存できるクリップだけを、並び順のまま返す。未確認の提案クリップは含まない。</summary>
    public static IReadOnlyList<CutRange> Select(CutPlanner planner, ClipSet clips)
    {
        ArgumentNullException.ThrowIfNull(planner);
        ArgumentNullException.ThrowIfNull(clips);

        var exportable = new List<CutRange>();
        var kept = new List<CutRange>();
        foreach (var clip in clips.OrderedClips)
        {
            if (clip.IsAwaitingReview) continue;
            if (clip.StartPts is not { } start || clip.EndPts is not { } end) continue;
            if (end <= start) continue;
            if (!planner.IsOnSafeBoundary(start, end)) continue;
            if (kept.Any(other => other.IsExactDuplicateOf(clip))) continue;
            kept.Add(clip);
            exportable.Add(clip);
        }

        return exportable;
    }

    /// <summary>保存できないクリップの理由（通知帯に出す）。未完成は「除外してよい」ので混ざらない。</summary>
    public static IReadOnlyList<EditNotification> BlockingIssues(CutPlanner planner, ClipSet clips)
    {
        ArgumentNullException.ThrowIfNull(planner);
        ArgumentNullException.ThrowIfNull(clips);

        var issues = new List<EditNotification>();
        var kept = new List<CutRange>();
        foreach (var clip in clips.OrderedClips)
        {
            if (clip.StartPts is not { } start || clip.EndPts is not { } end) continue;

            // 未確認の提案クリップは、範囲が正しくても保存させない（不変条件 I2）。
            // 完成していない提案クリップは未完成として扱い、確認を求める理由にはしない。
            if (clip.IsAwaitingReview && end > start)
            {
                issues.Add(new EditNotification(
                    EditNotificationCode.SuggestionNotReviewed,
                    clip.Id,
                    "提案が未確認です（プレビュー再生を最後まで流して承認してください）"));
                continue;
            }

            if (end <= start) continue;
            if (!planner.IsOnSafeBoundary(start, end))
            {
                issues.Add(new EditNotification(EditNotificationCode.RangeOffBoundary, clip.Id, "安全境界の上にありません"));
                continue;
            }

            var duplicate = kept.FirstOrDefault(other => other.IsExactDuplicateOf(clip));
            if (duplicate is not null)
            {
                issues.Add(new EditNotification(
                    EditNotificationCode.RangeFullyDuplicate,
                    clip.Id,
                    "保存できるクリップと完全に重複しています"));
                continue;
            }

            kept.Add(clip);
        }

        return issues;
    }
}
