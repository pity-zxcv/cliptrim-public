using ClipTrim.Core;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Rules;

namespace ClipTrim.WinUI.Editing;

/// <summary>
/// ui-spec §4.1（I/O の対象規則）・§4.3（境界の微調整）・§4.5（一覧と編集）の UI 側実装。
/// 吸着の数式は technical-spec §6 と同じで、Core の <see cref="SafeBoundarySet"/> をそのまま使う。
/// ClipListEditor の実装が入ったら <see cref="CoreEditSession"/> へ差し替えられる（IEditSession）。
/// </summary>
public sealed class UiEditSession : IEditSession
{
    private const int UndoLimit = 100;
    private readonly List<ClipSet> _undo = new();
    private readonly List<ClipSet> _redo = new();
    private readonly SafeBoundarySet _boundaries;

    public UiEditSession(PacketIndex index, CutPlanner planner, ClipSet? initial = null)
    {
        Index = index ?? throw new ArgumentNullException(nameof(index));
        Planner = planner ?? throw new ArgumentNullException(nameof(planner));
        _boundaries = new SafeBoundarySet(index.SafeBoundaryPts);
        State = initial ?? ClipSet.Empty;
    }

    public PacketIndex Index { get; }

    public CutPlanner Planner { get; }

    public ClipSet State { get; private set; }

    public bool CanUndo => _undo.Count > 0;

    public bool CanRedo => _redo.Count > 0;

    private TimeBase VideoTimeBase => Index.Video.TimeBase;

    private long VideoEndPts => Index.Video.EndPts;

    public EditResult ApplyIn(long displayPts, long frameDuration, bool isKeyRepeat = false)
    {
        var snap = SnapStart(displayPts);
        var target = State.Target;

        // 対象が新しいクリップ枠、または現在位置が対象の終了以降なら新しいクリップを作る（§4.1）。
        if (target is null)
        {
            if (isKeyRepeat) return EditResult.Unchanged(State, EditNotificationCode.KeyRepeatSuppressed);
            return CreateWithStart(snap);
        }

        var atOrAfterEnd = target.EndPts is { } end && displayPts >= end;
        if (atOrAfterEnd)
        {
            if (isKeyRepeat) return EditResult.Unchanged(State, EditNotificationCode.KeyRepeatSuppressed);
            return CreateWithStart(snap);
        }

        // 対象があれば、その開始を現在位置へ吸着させる。
        if (target.StartPts == snap) return EditResult.Unchanged(State, EditNotificationCode.StartChanged, target.Id);
        if (target.EndPts is { } targetEnd && snap >= targetEnd)
        {
            return EditResult.Unchanged(State, EditNotificationCode.OutBeforeStartRejected, target.Id, "開始が終了以上になります");
        }

        var updated = target with { RequestedInPts = displayPts, StartPts = snap, Name = target.Name };
        return Commit(Replace(updated), EditNotificationCode.StartChanged, target.Id);
    }

    public EditResult ApplyOut(long displayPts, long frameDuration, bool isKeyRepeat = false)
    {
        var snap = SnapEnd(displayPts, frameDuration);
        var target = State.Target;

        if (target is null)
        {
            if (isKeyRepeat) return EditResult.Unchanged(State, EditNotificationCode.KeyRepeatSuppressed);
            return CreateWithEnd(snap, displayPts);
        }

        // 開始より前は終了にできない（§4.1 の表の最終行）。
        if (target.StartPts is { } start && displayPts <= start)
        {
            return EditResult.Unchanged(State, EditNotificationCode.OutBeforeStartRejected, target.Id);
        }

        if (target.EndPts == snap) return EditResult.Unchanged(State, EditNotificationCode.EndChanged, target.Id);

        var updated = target with { RequestedOutPts = displayPts, EndPts = snap };
        return Commit(Replace(updated), EditNotificationCode.EndChanged, target.Id);
    }

    public EditResult SetTarget(Guid? clipId)
    {
        if (State.TargetClipId == clipId) return EditResult.Unchanged(State, EditNotificationCode.NoTargetChanged, clipId);
        var next = State with { TargetClipId = clipId };
        State = next;
        return new EditResult(State, new EditNotification(clipId is null ? EditNotificationCode.TargetCleared : EditNotificationCode.TargetChanged, clipId), false);
    }

    public EditResult Split(long displayPts)
    {
        var target = State.Target;
        if (target is null || !target.IsComplete) return EditResult.Unchanged(State, EditNotificationCode.SplitAtEdgeIgnored);

        var boundary = NearestBoundary(displayPts);
        if (boundary <= target.StartPts!.Value || boundary >= target.EndPts!.Value)
        {
            return EditResult.Unchanged(State, EditNotificationCode.SplitAtEdgeIgnored);
        }

        var first = target with { RequestedOutPts = boundary, EndPts = boundary };
        var second = new CutRange(Guid.NewGuid(), null, boundary, target.RequestedOutPts, boundary, target.EndPts, VideoTimeBase);
        var clips = State.Clips.Where(c => c.Id != target.Id).ToList();
        clips.Add(first);
        clips.Add(second);
        var next = new ClipSet(clips, second.Id, State.Revision + 1);
        return Commit(next, EditNotificationCode.ClipSplit, second.Id);
    }

    public EditResult Rename(Guid clipId, string name)
    {
        var clip = State.Find(clipId);
        if (clip is null) return EditResult.Unchanged(State, EditNotificationCode.None);
        var trimmed = (name ?? string.Empty).Trim();
        if (!ClipNameValidator.TryNormalize(trimmed, out var normalized, out _))
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }
        if (string.Equals(clip.Name, normalized, StringComparison.Ordinal))
        {
            return EditResult.Unchanged(State, EditNotificationCode.ClipRenamed, clipId);
        }
        return Commit(Replace(clip with { Name = normalized }), EditNotificationCode.ClipRenamed, clipId);
    }

    public EditResult Remove(Guid clipId)
    {
        var clip = State.Find(clipId);
        if (clip is null) return EditResult.Unchanged(State, EditNotificationCode.None);
        var clips = State.Clips.Where(c => c.Id != clipId).ToList();
        var nextId = clipId == State.TargetClipId ? clips.FirstOrDefault()?.Id : State.TargetClipId;
        var next = new ClipSet(clips, nextId, State.Revision + 1);
        return Commit(next, EditNotificationCode.ClipRemoved, clipId);
    }

    public EditResult MoveStartBoundary(Guid clipId, int direction)
    {
        var clip = State.Find(clipId);
        if (clip?.StartPts is not { } start) return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection);
        var limit = clip.EndPts ?? VideoEndPts;
        long? candidate = direction < 0 ? _boundaries.PreviousStrict(start) : _boundaries.NextStrict(start);
        if (candidate is not { } value || value >= limit || value < 0)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection);
        }
        var updated = clip with { StartPts = value };
        return Commit(Replace(updated), EditNotificationCode.BoundaryMoved, clipId);
    }

    public EditResult MoveEndBoundary(Guid clipId, int direction)
    {
        var clip = State.Find(clipId);
        if (clip is null) return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection);
        var start = clip.StartPts ?? 0;
        var currentEnd = clip.EndPts ?? VideoEndPts;

        // 終端は「最後の安全境界」または映像終端。
        long? candidate;
        if (direction > 0)
        {
            var next = _boundaries.NextStrict(currentEnd);
            if (next is { } nextValue && nextValue <= VideoEndPts) candidate = nextValue;
            else if (currentEnd < VideoEndPts) candidate = VideoEndPts;
            else candidate = null;
        }
        else
        {
            candidate = currentEnd == VideoEndPts ? _boundaries.Floor(VideoEndPts - 1) : _boundaries.PreviousStrict(currentEnd);
        }

        if (candidate is not { } value || value <= start || value > VideoEndPts)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection);
        }

        var updated = clip with { EndPts = value };
        return Commit(Replace(updated), EditNotificationCode.BoundaryMoved, clipId);
    }

    public EditResult SetStartPts(Guid clipId, long requestedPts)
    {
        var clip = State.Find(clipId);
        if (clip is null) return EditResult.Unchanged(State, EditNotificationCode.None);
        var snap = SnapStart(requestedPts);
        if (clip.EndPts is { } end && snap >= end)
        {
            return EditResult.Unchanged(State, EditNotificationCode.OutBeforeStartRejected, clipId, "開始が終了以上になります");
        }
        if (clip.StartPts == snap) return EditResult.Unchanged(State, EditNotificationCode.StartChanged, clipId);
        var updated = clip with { RequestedInPts = requestedPts, StartPts = snap };
        return Commit(Replace(updated), EditNotificationCode.StartChanged, clipId);
    }

    public EditResult SetEndPts(Guid clipId, long requestedPts)
    {
        var clip = State.Find(clipId);
        if (clip is null) return EditResult.Unchanged(State, EditNotificationCode.None);
        var snap = SnapEnd(requestedPts, Index.NominalFrameDuration);
        if (clip.StartPts is { } start && snap <= start)
        {
            return EditResult.Unchanged(State, EditNotificationCode.OutBeforeStartRejected, clipId);
        }
        if (clip.EndPts == snap) return EditResult.Unchanged(State, EditNotificationCode.EndChanged, clipId);
        var updated = clip with { RequestedOutPts = requestedPts, EndPts = snap };
        return Commit(Replace(updated), EditNotificationCode.EndChanged, clipId);
    }

    public EditResult AddClip(long requestedStartPts, long requestedEndPts)
    {
        var start = SnapStart(Math.Min(requestedStartPts, requestedEndPts));
        var end = SnapEnd(Math.Max(requestedStartPts, requestedEndPts), Index.NominalFrameDuration);
        if (end <= start) return EditResult.Unchanged(State, EditNotificationCode.SplitAtEdgeIgnored, null, "範囲が短すぎます");

        // 完全重複は作成時に止める（§4.5）。
        if (State.Clips.Any(c => c.IsComplete && c.StartPts == start && c.EndPts == end))
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeFullyDuplicate);
        }

        var clip = new CutRange(Guid.NewGuid(), null, requestedStartPts, requestedEndPts, start, end, VideoTimeBase);
        var clips = State.Clips.ToList();
        clips.Add(clip);
        var next = new ClipSet(clips, clip.Id, State.Revision + 1);
        return Commit(next, EditNotificationCode.ClipCreated, clip.Id);
    }

    public EditResult Undo()
    {
        if (_undo.Count == 0) return EditResult.Unchanged(State, EditNotificationCode.NothingToUndo);
        var previous = _undo[^1];
        _undo.RemoveAt(_undo.Count - 1);
        _redo.Add(State);
        State = previous;
        return new EditResult(State, new EditNotification(EditNotificationCode.UndoApplied), true);
    }

    public EditResult Redo()
    {
        if (_redo.Count == 0) return EditResult.Unchanged(State, EditNotificationCode.NothingToRedo);
        var next = _redo[^1];
        _redo.RemoveAt(_redo.Count - 1);
        _undo.Add(State);
        State = next;
        return new EditResult(State, new EditNotification(EditNotificationCode.RedoApplied), true);
    }

    public EditResult Load(ClipSet state)
    {
        State = state ?? ClipSet.Empty;
        _undo.Clear();
        _redo.Clear();
        return new EditResult(State, EditNotification.None, true);
    }

    public IReadOnlyList<EditNotification> ValidateBeforeExport()
    {
        var notifications = new List<EditNotification>();
        foreach (var clip in State.Clips)
        {
            if (!clip.IsComplete)
            {
                notifications.Add(new EditNotification(EditNotificationCode.NoTargetChanged, clip.Id, "未完成"));
            }
        }
        return notifications;
    }

    /// <summary>表示中フレームの PTS 以下で最も近い安全境界（technical-spec §6 の Sin）。</summary>
    public long SnapStart(long displayPts) => _boundaries.Floor(displayPts) ?? FirstBoundaryOrZero();

    /// <summary>
    /// 表示中フレームを含めるため PTS + duration 以上で最も近い安全境界。
    /// 無ければ映像終端（technical-spec §6 の Sout）。
    /// </summary>
    public long SnapEnd(long displayPts, long frameDuration)
    {
        var wanted = displayPts + Math.Max(frameDuration, 1);
        var boundary = _boundaries.Ceiling(wanted);
        if (boundary is { } value && value < VideoEndPts) return value;
        return VideoEndPts;
    }

    public long? PreviousBoundary(long displayPts) => _boundaries.PreviousStrict(displayPts);

    public long? NextBoundary(long displayPts)
    {
        var next = _boundaries.NextStrict(displayPts);
        if (next is null && displayPts < VideoEndPts) return VideoEndPts;
        return next;
    }

    public long NearestBoundary(long displayPts)
    {
        var floor = _boundaries.Floor(displayPts);
        var ceiling = _boundaries.Ceiling(displayPts);
        if (floor is null) return ceiling ?? VideoEndPts;
        if (ceiling is null) return floor.Value;
        return displayPts - floor.Value <= ceiling.Value - displayPts ? floor.Value : ceiling.Value;
    }

    private long FirstBoundaryOrZero() => _boundaries.Values.Count > 0 ? _boundaries.Values[0] : 0;

    private EditResult CreateWithStart(long snap)
    {
        // 完全重複は作成時に止める（§4.5）。
        var existing = State.Clips.FirstOrDefault(c => c.IsComplete && c.StartPts == snap);
        if (existing is not null && existing.EndPts is null) existing = null;
        var clip = new CutRange(Guid.NewGuid(), null, snap, null, snap, null, VideoTimeBase);
        var clips = State.Clips.ToList();
        clips.Add(clip);
        var next = new ClipSet(clips, clip.Id, State.Revision + 1);
        return Commit(next, EditNotificationCode.ClipCreated, clip.Id);
    }

    private EditResult CreateWithEnd(long snap, long requestedOut)
    {
        var clip = new CutRange(Guid.NewGuid(), null, null, requestedOut, null, snap, VideoTimeBase);
        var clips = State.Clips.ToList();
        clips.Add(clip);
        var next = new ClipSet(clips, clip.Id, State.Revision + 1);
        return Commit(next, EditNotificationCode.ClipCreated, clip.Id);
    }

    private CutRange[] Replace(CutRange updated)
    {
        var clips = State.Clips.ToList();
        for (var i = 0; i < clips.Count; i++)
        {
            if (clips[i].Id == updated.Id)
            {
                clips[i] = updated;
                break;
            }
        }
        return clips.ToArray();
    }

    private EditResult Commit(CutRange[] clips, EditNotificationCode code, Guid? clipId)
    {
        var next = new ClipSet(clips, State.TargetClipId, State.Revision + 1);
        return Commit(next, code, clipId);
    }

    private EditResult Commit(ClipSet next, EditNotificationCode code, Guid? clipId = null)
    {
        var target = next.TargetClipId;
        if (code == EditNotificationCode.ClipCreated && clipId is { } created) target = created;
        var normalized = next with { TargetClipId = target };

        _undo.Add(State);
        if (_undo.Count > UndoLimit) _undo.RemoveAt(0);
        _redo.Clear();
        State = normalized;
        return new EditResult(State, new EditNotification(code, clipId), true);
    }

    /// <summary>映像の1フレーム分の tick。索引の平均間隔から求める（固定 240fps を仮定しない）。</summary>
    public long FrameDurationTicks => Index.NominalFrameDuration;

    public double FrameDurationSeconds => VideoTimeBase.ToSeconds(Index.NominalFrameDuration);
}