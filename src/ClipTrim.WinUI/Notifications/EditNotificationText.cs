using ClipTrim.Core.Editing;

namespace ClipTrim.WinUI.Notifications;

/// <summary>
/// 編集結果の通知文（ui-spec §9）。Core の通知コードは UI 文言を持たないため、ここで対応付ける。
/// </summary>
public static class EditNotificationText
{
    public static string? For(EditNotificationCode code, string? clipLabel = null, string? detail = null)
    {
        var target = string.IsNullOrWhiteSpace(clipLabel) ? "クリップ" : clipLabel;
        return code switch
        {
            EditNotificationCode.None => null,
            EditNotificationCode.ClipCreated => "クリップを追加しました（" + target + "）",
            EditNotificationCode.StartChanged => target + " の開始を設定しました",
            EditNotificationCode.EndChanged => target + " の終了を設定しました",
            EditNotificationCode.TargetChanged => "I/Oの対象を " + target + " にしました",
            EditNotificationCode.TargetCleared => "I/Oの対象を「新しいクリップ」に戻しました",
            EditNotificationCode.ClipSplit => "クリップを分割しました",
            EditNotificationCode.ClipRemoved => target + " を一覧から削除しました",
            EditNotificationCode.ClipRenamed => "名前を変更しました",
            EditNotificationCode.RangeFullyDuplicate => "完全に重複しています",
            EditNotificationCode.OutBeforeStartRejected => "開始より前は終了にできません",
            EditNotificationCode.SplitAtEdgeIgnored => "端と一致する位置では分割できません",
            EditNotificationCode.NoTargetChanged => "I/Oの対象は変わっていません",
            EditNotificationCode.KeyRepeatSuppressed => null,
            EditNotificationCode.BoundaryMoved => "境界を1つ動かしました",
            EditNotificationCode.ClipMoved => target + " を移動しました",
            EditNotificationCode.NoBoundaryInDirection => detail ?? "これ以上、安全境界がありません",
            EditNotificationCode.UndoApplied => "元に戻しました",
            EditNotificationCode.RedoApplied => "やり直しました",
            EditNotificationCode.NothingToUndo => "元に戻す操作はありません",
            EditNotificationCode.NothingToRedo => "やり直す操作はありません",
            EditNotificationCode.RangeIncomplete => "未完成のクリップです（保存対象外）",
            EditNotificationCode.RangeEmptyOrReversed => "長さがありません",
            EditNotificationCode.RangeOffBoundary => "安全境界の上にありません",
            EditNotificationCode.SuggestionNotReviewed => detail ?? "提案が未確認です（プレビュー再生を最後まで流して承認してください）",
            _ => detail,
        };
    }
}
