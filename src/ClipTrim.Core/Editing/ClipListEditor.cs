using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Editing;

/// <summary>
/// ui-spec §4.1（I/O の対象規則）、§4.3（境界の微調整）、§4.5（一覧と編集）、§10（分割・削除・名前変更）の実装。
/// 再生位置の移動と対象の切り替えは編集履歴に残さない（§4.5）。
/// </summary>
public sealed class ClipListEditor
{
    private readonly List<ClipSet> _history = new();

    public ClipListEditor(PacketIndex index, CutPlanner planner, ClipSet? initial = null)
    {
        Index = index ?? throw new ArgumentNullException(nameof(index));
        Planner = planner ?? throw new ArgumentNullException(nameof(planner));
        State = initial ?? ClipSet.Empty;
    }

    public PacketIndex Index { get; }

    public CutPlanner Planner { get; }

    public ClipSet State { get; private set; }

    public bool CanUndo => _history.Count > 1;

    public bool CanRedo => throw new NotImplementedException("ClipTrim.Core: ClipListEditor.CanRedo");

    /// <summary>I キー。対象と現在位置で規則が決まる（ui-spec §4.1）。</summary>
    public EditResult ApplyIn(long displayPts, long frameDuration, bool isKeyRepeat = false)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.ApplyIn");
    }

    /// <summary>O キー。</summary>
    public EditResult ApplyOut(long displayPts, long frameDuration, bool isKeyRepeat = false)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.ApplyOut");
    }

    /// <summary>対象を切り替える。履歴には残さない。</summary>
    public EditResult SetTarget(Guid? clipId)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.SetTarget");
    }

    /// <summary>現在位置の直近の安全境界で分割。端と一致する場合は分割しない。</summary>
    public EditResult Split(long displayPts)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.Split");
    }

    public EditResult Rename(Guid clipId, string name)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.Rename");
    }

    public EditResult Remove(Guid clipId)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.Remove");
    }

    /// <summary>一覧行の ◀▶: 開始境界を1つ動かす。direction は -1（前）/ +1（次）。</summary>
    public EditResult MoveStartBoundary(Guid clipId, int direction)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.MoveStartBoundary");
    }

    public EditResult MoveEndBoundary(Guid clipId, int direction)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.MoveEndBoundary");
    }

    public EditResult Undo()
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.Undo");
    }

    public EditResult Redo()
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.Redo");
    }

    /// <summary>セッション復元。履歴は初期化する。</summary>
    public EditResult Load(ClipSet state)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.Load");
    }

    /// <summary>保存直前の検査。未完成・空・逆転・完全重複を検出する。</summary>
    public IReadOnlyList<EditNotification> ValidateBeforeExport()
    {
        throw new NotImplementedException("ClipTrim.Core: ClipListEditor.ValidateBeforeExport");
    }

    /// <summary>確定済み編集の履歴上限（ui-spec §4.5: 100 操作）。</summary>
    public const int UndoLimit = 100;
}
