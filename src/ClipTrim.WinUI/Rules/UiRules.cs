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
    public static bool CanExport(UiScreenState state, bool hasIndex, int exportableClipCount, bool storageUsable) =>
        state == UiScreenState.Editing && hasIndex && exportableClipCount > 0 && storageUsable;

    /// <summary>保存ボタンを無効にする理由。有効なら null。</summary>
    public static string? ExportDisabledReason(UiScreenState state, bool hasIndex, int exportableClipCount, bool storageUsable, string? storageProblem)
    {
        if (state is UiScreenState.Exporting) return "保存中です";
        if (state is not UiScreenState.Editing) return "動画を開くと保存できます";
        if (!hasIndex) return "境界を計算中です（索引の完成後に保存できます）";
        if (exportableClipCount <= 0) return "完成したクリップがありません";
        if (!storageUsable) return storageProblem ?? "保存先に書き込めません";
        return null;
    }

    /// <summary>保存ボタンの文言。未完成を除外する場合は明示する（ui-spec §4.5）。</summary>
    public static string ExportButtonText(int exportableCount, int incompleteCount)
    {
        var baseText = exportableCount + "件を保存";
        return incompleteCount > 0 ? baseText + "（未完成" + incompleteCount + "件を除く）" : baseText;
    }

    /// <summary>
    /// 元動画の削除可否。強検証が完了し、保存が全成功しているときだけ有効（ui-spec §7）。
    /// 出力の確認再生で出力が消えていた・変わっていた場合は削除を止める（ui-spec §9）。
    /// </summary>
    public static bool CanDeleteSource(
        UiScreenState state,
        bool strongVerificationReady,
        bool allClipsSaved,
        bool outputCheckFailed = false) =>
        !outputCheckFailed
        && (state is UiScreenState.Saved or UiScreenState.ConfirmDelete)
        && strongVerificationReady
        && allClipsSaved;

    /// <summary>録画の切り替え可否。一括保存中は無効（ui-spec §3）。</summary>
    public static bool CanSwitchRecording(UiScreenState state) =>
        state is not UiScreenState.Exporting;
}
