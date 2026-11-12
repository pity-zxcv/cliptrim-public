using ClipTrim.Core;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.WinUI.Editing;

/// <summary>
/// ClipTrim.Core の <see cref="ClipListEditor"/> へ委譲する実装。範囲編集の正本は Core 側に置く
/// （ui-spec §4.1・§4.3・§4.5 の規則、安全境界への吸着、Undo 100 操作）。
/// UI はこのクラス越しにだけ編集状態を変える。
/// </summary>
public sealed class CoreEditSession : IEditSession
{
    private readonly ClipListEditor _editor;

    public CoreEditSession(PacketIndex index, CutPlanner planner, ClipSet? initial = null) =>
        _editor = new ClipListEditor(index, planner, initial);

    public ClipListEditor Editor => _editor;

    public PacketIndex Index => _editor.Index;

    public CutPlanner Planner => _editor.Planner;

    public ClipSet State => _editor.State;

    public bool CanUndo => _editor.CanUndo;

    public bool CanRedo => _editor.CanRedo;

    public EditResult ApplyIn(long displayPts, long frameDuration, bool isKeyRepeat = false) =>
        _editor.ApplyIn(displayPts, frameDuration, isKeyRepeat);

    public EditResult ApplyOut(long displayPts, long frameDuration, bool isKeyRepeat = false) =>
        _editor.ApplyOut(displayPts, frameDuration, isKeyRepeat);

    public EditResult SetTarget(Guid? clipId) => _editor.SetTarget(clipId);

    public EditResult Split(long displayPts) => _editor.Split(displayPts);

    public EditResult Rename(Guid clipId, string name) => _editor.Rename(clipId, name);

    public EditResult Remove(Guid clipId) => _editor.Remove(clipId);

    public EditResult MoveStartBoundary(Guid clipId, int direction) => _editor.MoveStartBoundary(clipId, direction);

    public EditResult MoveEndBoundary(Guid clipId, int direction) => _editor.MoveEndBoundary(clipId, direction);

    public EditResult SetStartPts(Guid clipId, long requestedPts) => _editor.SetStartPts(clipId, requestedPts);

    public EditResult SetEndPts(Guid clipId, long requestedPts) => _editor.SetEndPts(clipId, requestedPts);

    public EditResult SetClipPosition(Guid clipId, long requestedStartPts) => _editor.SetClipPosition(clipId, requestedStartPts);

    public EditResult AddClip(long requestedStartPts, long requestedEndPts) => _editor.AddClip(requestedStartPts, requestedEndPts);

    public EditResult AddSuggestedClip(long startPts, long endPts, Guid suggestionId) =>
        _editor.AddSuggestedClip(startPts, endPts, suggestionId);

    public EditResult SetReview(Guid clipId, ReviewState state) => _editor.SetReview(clipId, state);

    public EditResult Undo() => _editor.Undo();

    public EditResult Redo() => _editor.Redo();

    public EditResult Load(ClipSet state) => _editor.Load(state);

    public IReadOnlyList<EditNotification> ValidateBeforeExport() => _editor.ValidateBeforeExport();

    public IReadOnlyList<CutRange> ExportableClips() => _editor.ExportableClips();

    public IReadOnlyList<EditNotification> BlockingExportIssues() => _editor.BlockingExportIssues();

    public int PendingReviewCount => _editor.PendingReviewCount;
}
