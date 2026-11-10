using ClipTrim.Core;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.WinUI.Editing;

/// <summary>
/// ClipTrim.Core の <see cref="ClipListEditor"/> へ委譲する実装。
/// Core 側の実装が入ったら <see cref="UiEditSession"/> と差し替えて使う（UiServices.EditSessionFactory）。
/// </summary>
public sealed class CoreEditSession : IEditSession
{
    private readonly ClipListEditor _editor;

    public CoreEditSession(PacketIndex index, CutPlanner planner, ClipSet? initial = null) =>
        _editor = new ClipListEditor(index, planner, initial);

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

    /// <summary>
    /// ハンドルのドラッグ。ClipListEditor に絶対指定の API が無いため、隣の境界へ1つずつ動かして近づける。
    /// Core 側に SetStartPts/SetEndPts が入ったら置き換える。
    /// </summary>
    public EditResult SetStartPts(Guid clipId, long requestedPts)
    {
        var result = EditResult.Unchanged(State, EditNotificationCode.None);
        for (var i = 0; i < 512; i++)
        {
            var clip = State.Find(clipId);
            if (clip?.StartPts is not { } start) return result;
            var boundary = _editor.Planner.Boundaries.Floor(requestedPts);
            if (boundary is null || start == boundary) return result;
            result = _editor.MoveStartBoundary(clipId, boundary < start ? -1 : 1);
            if (!result.Changed) return result;
        }
        return result;
    }

    public EditResult SetEndPts(Guid clipId, long requestedPts)
    {
        var result = EditResult.Unchanged(State, EditNotificationCode.None);
        for (var i = 0; i < 512; i++)
        {
            var clip = State.Find(clipId);
            if (clip?.EndPts is not { } end) return result;
            var boundary = _editor.Planner.Boundaries.Ceiling(requestedPts) ?? _editor.Planner.VideoEndPts;
            if (end == boundary) return result;
            result = _editor.MoveEndBoundary(clipId, boundary < end ? -1 : 1);
            if (!result.Changed) return result;
        }
        return result;
    }

    public EditResult AddClip(long requestedStartPts, long requestedEndPts)
    {
        var from = Math.Min(requestedStartPts, requestedEndPts);
        var to = Math.Max(requestedStartPts, requestedEndPts);
        var target = _editor.SetTarget(null);
        if (!target.State.TargetClipId.Equals(Guid.Empty)) { /* 対象を外す */ }
        var inResult = _editor.ApplyIn(from, _editor.Index.NominalFrameDuration);
        var outResult = _editor.ApplyOut(to, _editor.Index.NominalFrameDuration);
        return outResult.Changed ? outResult : inResult;
    }

    public EditResult Undo() => _editor.Undo();

    public EditResult Redo() => _editor.Redo();

    public EditResult Load(ClipSet state) => _editor.Load(state);

    public IReadOnlyList<EditNotification> ValidateBeforeExport() => _editor.ValidateBeforeExport();
}