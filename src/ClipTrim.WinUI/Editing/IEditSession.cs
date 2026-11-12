using ClipTrim.Core;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.WinUI.Editing;

/// <summary>
/// 範囲編集のセッション。ui-spec §4.1・§4.3・§4.5 の規則を UI から呼ぶための境界。
/// 実装は <see cref="UiEditSession"/>（Core 実装が入るまでの UI 側実装）と、
/// <see cref="CoreEditSession"/>（ClipTrim.Core の ClipListEditor への委譲）を差し替えられるようにしてある。
/// </summary>
public interface IEditSession
{
    PacketIndex Index { get; }

    CutPlanner Planner { get; }

    ClipSet State { get; }

    bool CanUndo { get; }

    bool CanRedo { get; }

    EditResult ApplyIn(long displayPts, long frameDuration, bool isKeyRepeat = false);

    EditResult ApplyOut(long displayPts, long frameDuration, bool isKeyRepeat = false);

    EditResult SetTarget(Guid? clipId);

    EditResult Split(long displayPts);

    EditResult Rename(Guid clipId, string name);

    EditResult Remove(Guid clipId);

    EditResult MoveStartBoundary(Guid clipId, int direction);

    EditResult MoveEndBoundary(Guid clipId, int direction);

    /// <summary>ハンドルのドラッグ: 開始境界を指定位置へ吸着させて設定する（ui-spec §4.2）。</summary>
    EditResult SetStartPts(Guid clipId, long requestedPts);

    /// <summary>ハンドルのドラッグ: 終了境界を指定位置へ吸着させて設定する。</summary>
    EditResult SetEndPts(Guid clipId, long requestedPts);

    /// <summary>クリップ中央のドラッグ: 長さを保ったまま開始位置を移動する。</summary>
    EditResult SetClipPosition(Guid clipId, long requestedStartPts);

    /// <summary>空き部分のドラッグ: 両端を安全境界へ吸着させて新しいクリップを作る。</summary>
    EditResult AddClip(long requestedStartPts, long requestedEndPts);

    /// <summary>
    /// 提案から来たクリップを未確認として追加する（docs/auto-cut-learning-plan.md §6.1・§6.3）。
    /// <paramref name="endPts"/> は排他。承認するまで保存対象にならない。
    /// </summary>
    EditResult AddSuggestedClip(long startPts, long endPts, Guid suggestionId);

    /// <summary>提案クリップの確認状態を変える（プレビュー再生を最後まで流せたことを記録する）。</summary>
    EditResult SetReview(Guid clipId, ReviewState state);

    EditResult Undo();

    EditResult Redo();

    EditResult Load(ClipSet state);

    IReadOnlyList<EditNotification> ValidateBeforeExport();

    /// <summary>保存対象になるクリップ（安全境界の外・完全重複は含まない）。</summary>
    IReadOnlyList<CutRange> ExportableClips();

    /// <summary>保存を妨げるクリップの指摘（安全境界の外・完全重複・提案の未確認）。</summary>
    IReadOnlyList<EditNotification> BlockingExportIssues();

    /// <summary>
    /// 提案から作られたクリップのうち、まだ確認されていない件数
    /// （docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。保存ボタンの無効理由に使う。
    /// </summary>
    int PendingReviewCount { get; }
}
