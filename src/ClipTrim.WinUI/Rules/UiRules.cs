using ClipTrim.WinUI.Screens;

namespace ClipTrim.WinUI.Rules;

/// <summary>
/// 画面の可否判定。ui-spec §3・§6・§7・§8 の規則を1か所に集め、ボタン文言と無効理由を一致させる。
/// </summary>
public static class UiRules
{
    /// <summary>範囲の編集ができる状態か（保存中は編集を無効にする。ui-spec §7）。</summary>
    public static bool IsEditingEnabled(UiScreenState state) =>
        state is UiScreenState.Loading or UiScreenState.Editing;

    /// <summary>索引完成までの保存禁止（ui-spec §3）。</summary>
    /// <param name="blockedClipCount">
    /// 保存できないクリップの数（安全境界の外・完全重複）。1件でもある間は保存しない
    /// （画面に見える完成クリップが保存されないまま「保存成功」になるのを防ぐ）。
    /// </param>
    public static bool CanExport(
        UiScreenState state,
        bool hasIndex,
        int exportableClipCount,
        bool storageUsable,
        int blockedClipCount = 0) =>
        state == UiScreenState.Editing && hasIndex && exportableClipCount > 0 && storageUsable && blockedClipCount == 0;

    /// <summary>
    /// 提案クリップが未確認のときに保存ボタンを無効にする理由（docs/auto-cut-learning-plan.md §6.1）。
    /// 承認するまでは保存させない（不変条件 I2）。Core の保存計画でも止まるが、
    /// 押せてしまうと「押したのに保存されない」体験になるため、UI 側でも同じ条件で止める。
    /// </summary>
    public static string? PendingReviewReason(int pendingReviewCount) =>
        pendingReviewCount <= 0
            ? null
            : "提案クリップ " + pendingReviewCount + " 件が未確認です（N キーで確認）";

    /// <summary>保存ボタンを無効にする理由。有効なら null。</summary>
    public static string? ExportDisabledReason(
        UiScreenState state,
        bool hasIndex,
        int exportableClipCount,
        bool storageUsable,
        string? storageProblem,
        string? blockedReason = null)
    {
        if (state is UiScreenState.Exporting) return "保存中です";
        if (state is not UiScreenState.Editing) return "動画を開くと保存できます";
        if (!hasIndex) return "境界を計算中です（索引の完成後に保存できます）";
        if (!string.IsNullOrEmpty(blockedReason)) return blockedReason;
        if (exportableClipCount <= 0) return "完成したクリップがありません";
        if (!storageUsable) return storageProblem ?? "保存先に書き込めません";
        return null;
    }

    /// <summary>保存ボタンの文言。除外するクリップがあれば明示する（ui-spec §4.5）。</summary>
    public static string ExportButtonText(int exportableCount, int incompleteCount, int blockedCount = 0)
    {
        var baseText = exportableCount + "件を保存";
        var notes = new List<string>();
        if (incompleteCount > 0) notes.Add("未完成" + incompleteCount + "件");
        if (blockedCount > 0) notes.Add("保存不可" + blockedCount + "件");
        return notes.Count == 0 ? baseText : baseText + "（" + string.Join("・", notes) + "を除く）";
    }

    /// <summary>
    /// 元動画の削除可否。強検証が完了し、保存が全成功しているときだけ有効（ui-spec §7）。
    /// 出力の確認再生で出力が消えていた・変わっていた場合は削除を止める（ui-spec §9）。
    /// </summary>
    /// <param name="discardReviewPending">
    /// 「捨てる部分の確認」が済んでいない（docs/auto-cut-learning-plan.md §6.4・不変条件 I4）。
    /// 見逃し候補のすべてに「再生」か「残さない」を押すまで削除させない。
    /// </param>
    public static bool CanDeleteSource(
        UiScreenState state,
        bool strongVerificationReady,
        bool allClipsSaved,
        bool outputCheckFailed = false,
        bool discardReviewPending = false) =>
        !outputCheckFailed
        && !discardReviewPending
        && (state is UiScreenState.Editing or UiScreenState.Saved or UiScreenState.ConfirmDelete)
        && strongVerificationReady
        && allClipsSaved;

    /// <summary>
    /// 「元動画を完全削除」の可否。既存の削除可否に加えて、捨てる部分の確認が済んでいること
    /// （docs/auto-cut-learning-plan.md §6.4-3・不変条件 I4）。確認は削除確認の画面でだけ求める。
    /// </summary>
    public static bool CanConfirmDeleteSource(
        UiScreenState state,
        bool canRequestDelete,
        bool discardReviewDone) =>
        state == UiScreenState.ConfirmDelete && canRequestDelete && discardReviewDone;

    /// <summary>
    /// 録画の切り替え可否。保存は <c>ExportCoordinator</c> が裏で直列に続けるので、
    /// 保存中の画面からでも別の録画へ移れる（learning-plan M5「承認後・保存開始後に次の録画へ」）。
    /// </summary>
    public static bool CanSwitchRecording(UiScreenState state) => true;
}
