using ClipTrim.Core.Time;

namespace ClipTrim.Core.Editing;

/// <summary>
/// 1本の出力に対応する、残す範囲。開始は包含、終了は排他（design §4、technical-spec §6）。
/// 実効値（StartPts/EndPts）は常に安全境界の上にあり、希望値（Requested*）は履歴とツールチップ用。
/// </summary>
public sealed record CutRange(
    Guid Id,
    string? Name,
    long? RequestedInPts,
    long? RequestedOutPts,
    long? StartPts,
    long? EndPts,
    TimeBase VideoTimeBase)
{
    public static CutRange CreateEmpty(TimeBase videoTimeBase) =>
        new(Guid.NewGuid(), null, null, null, null, null, videoTimeBase);

    public bool IsComplete => StartPts.HasValue && EndPts.HasValue && EndPts.Value > StartPts.Value;

    public bool IsEmpty => StartPts is null || EndPts is null;

    public long? LengthTicks => IsComplete ? EndPts!.Value - StartPts!.Value : null;

    public double? LengthSeconds => LengthTicks is { } ticks ? VideoTimeBase.ToSeconds(ticks) : null;

    /// <summary>希望位置より後ろへ伸びた量（終了側の余白）。</summary>
    public long? EndPaddingTicks => RequestedOutPts is { } requested && EndPts is { } effective ? effective - requested : null;

    /// <summary>希望位置より前へ伸びた量（開始側の余白）。</summary>
    public long? StartPaddingTicks => RequestedInPts is { } requested && StartPts is { } effective ? requested - effective : null;

    public long? TotalPaddingTicks => (StartPaddingTicks ?? 0) + (EndPaddingTicks ?? 0);

    public double? TotalPaddingSeconds => TotalPaddingTicks is { } ticks ? VideoTimeBase.ToSeconds(ticks) : null;

    public MediaTime? StartTime => StartPts is { } pts ? new MediaTime(pts, VideoTimeBase) : null;

    public MediaTime? EndTime => EndPts is { } pts ? new MediaTime(pts, VideoTimeBase) : null;

    public bool Overlaps(CutRange other)
    {
        if (!IsComplete || !other.IsComplete) return false;
        return StartPts!.Value < other.EndPts!.Value && other.StartPts!.Value < EndPts!.Value;
    }

    public bool IsExactDuplicateOf(CutRange other) =>
        IsComplete && other.IsComplete && StartPts == other.StartPts && EndPts == other.EndPts;

    /// <summary>表示名。未設定なら空。</summary>
    public string DisplayName => string.IsNullOrWhiteSpace(Name) ? string.Empty : Name!;

    /// <summary>
    /// このクリップの由来。既定は手動（<see cref="ClipOrigin.Manual"/>）。
    /// 位置引数を増やさないため init プロパティで持つ（既存の呼び出しはそのまま通る）。
    /// </summary>
    public ClipOrigin Origin { get; init; } = ClipOrigin.Manual;

    /// <summary>提案から作られたクリップの提案ID。手動なら null。</summary>
    public Guid? SuggestionId { get; init; }

    /// <summary>
    /// プレビュー確認の状態。既定は <see cref="ReviewState.NotRequired"/>（手動クリップ）。
    /// 提案由来のクリップは <see cref="ReviewState.Pending"/> で作り、保存には承認が要る（不変条件 I2）。
    /// </summary>
    public ReviewState Review { get; init; } = ReviewState.NotRequired;

    /// <summary>提案由来で、まだ確認されていない。保存対象から外し保存も止める。</summary>
    public bool IsAwaitingReview => Review == ReviewState.Pending;
}

/// <summary>
/// 編集モデル全体の状態。UI スレッドからの操作は <c>ClipListEditor</c> を経由する。
/// Revision は保存対象の固定に使う（technical-spec §8.1）。
/// </summary>
public sealed record ClipSet(IReadOnlyList<CutRange> Clips, Guid? TargetClipId, int Revision)
{
    public static ClipSet Empty { get; } = new(Array.Empty<CutRange>(), null, 0);

    /// <summary>一覧の並び順（元動画の開始時刻順。開始未設定は末尾）。</summary>
    public IReadOnlyList<CutRange> OrderedClips =>
        Clips
            .OrderBy(c => c.StartPts is null ? 1 : 0)
            .ThenBy(c => c.StartPts ?? c.RequestedInPts ?? long.MaxValue)
            .ThenBy(c => c.EndPts ?? long.MaxValue)
            .ToList();

    /// <summary>並び順での 1 始まり番号。保存名 clipNN の元になる。</summary>
    public int OrdinalOf(Guid id)
    {
        var ordered = OrderedClips;
        for (var i = 0; i < ordered.Count; i++)
        {
            if (ordered[i].Id == id) return i + 1;
        }
        return 0;
    }

    public CutRange? Find(Guid id) => Clips.FirstOrDefault(c => c.Id == id);

    public CutRange? Target => TargetClipId is { } id ? Find(id) : null;

    public IReadOnlyList<CutRange> CompleteClips => OrderedClips.Where(c => c.IsComplete).ToList();

    public IReadOnlyList<CutRange> IncompleteClips => OrderedClips.Where(c => !c.IsComplete).ToList();
}

/// <summary>通知帯に出す編集結果（ui-spec §9）。文言は UI 側が決める。</summary>
public enum EditNotificationCode
{
    None = 0,
    ClipCreated,
    StartChanged,
    EndChanged,
    TargetChanged,
    TargetCleared,
    ClipSplit,
    ClipRemoved,
    ClipRenamed,
    RangeFullyDuplicate,
    OutBeforeStartRejected,
    SplitAtEdgeIgnored,
    NoTargetChanged,
    KeyRepeatSuppressed,
    BoundaryMoved,
    ClipMoved,
    NoBoundaryInDirection,
    UndoApplied,
    RedoApplied,
    NothingToUndo,
    NothingToRedo,

    /// <summary>開始または終了が未設定（未完成）。保存対象から除外する（ui-spec §4.5）。</summary>
    RangeIncomplete,

    /// <summary>開始と終了が同一または逆転していて長さが無い。保存できない。</summary>
    RangeEmptyOrReversed,

    /// <summary>実効範囲が安全境界の上に無い（復元後に境界集合が変わった場合など）。保存できない。</summary>
    RangeOffBoundary,

    // 学習・提案（docs/auto-cut-learning-plan.md §6.1）。既存値の数値を変えないよう末尾に足す。
    /// <summary>提案クリップが未確認。そのクリップのプレビュー再生を最後まで流して承認するまで保存できない（I2）。</summary>
    SuggestionNotReviewed,
}

public sealed record EditNotification(EditNotificationCode Code, Guid? ClipId = null, string? Detail = null)
{
    public static readonly EditNotification None = new(EditNotificationCode.None);
}

/// <summary>編集操作の結果。失敗しても状態は失わない。</summary>
public sealed record EditResult(ClipSet State, EditNotification Notification, bool Changed)
{
    public static EditResult Unchanged(ClipSet state, EditNotificationCode code, Guid? clipId = null, string? detail = null) =>
        new(state, new EditNotification(code, clipId, detail), false);
}
