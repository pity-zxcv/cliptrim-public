using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Editing;

/// <summary>
/// ui-spec §4.1（I/O の対象規則）、§4.3（境界の微調整）、§4.5（一覧と編集）、§10（分割・削除・名前変更）の実装。
/// 再生位置の移動と対象の切り替えは編集履歴に残さない（§4.5）。
/// </summary>
/// <remarks>
/// <para>
/// I/O の規則（ui-spec §4.1 の表）。対象 X と現在位置 P で決まる。
/// </para>
/// <list type="table">
/// <item><description>対象＝新規: I は開始だけ設定した新規クリップ、O は終了だけ設定した新規クリップを作り、対象にする。</description></item>
/// <item><description>X の終了より前（終了未設定を含む）: I は X の開始を変更、O は P が X の開始より後なら X の終了を変更。</description></item>
/// <item><description>P が X の終了以降: I は新規クリップを作り対象を移す、O は X の終了を延長。</description></item>
/// <item><description>P が X の開始以前: I は X の開始を変更、O は変更せず通知する。</description></item>
/// </list>
/// <para>
/// 吸着は <see cref="CutPlanner"/> が行う。境界は常に安全境界の上に置かれ、希望位置は
/// <see cref="CutRange.RequestedInPts"/> / <see cref="CutRange.RequestedOutPts"/> に残す（余白表示用）。
/// </para>
/// <para>
/// 履歴はクリップ集合のスナップショットで持つ。確定した編集を最大 <see cref="UndoLimit"/> 操作まで戻せる。
/// 対象の切り替えは履歴を作らず、元に戻した後も現在の対象が残っていれば維持する。
/// 再生位置はこのクラスが持たないため履歴に入らない。
/// </para>
/// <para>
/// 提案から作ったクリップ（<see cref="ClipOrigin.Suggested"/>）は確認状態を持つ
/// （docs/auto-cut-learning-plan.md §6.1）。範囲が変わる編集では <see cref="ReviewState.Pending"/> へ戻るので、
/// 承認には改めてプレビューの完了が要る。履歴はクリップ集合ごとなので、Undo/Redo で
/// 承認状態もそのまま戻る（この遷移に追加の実装は要らない）。
/// </para>
/// </remarks>
public sealed class ClipListEditor
{
    private readonly List<ClipSet> _history = new();
    private int _cursor;

    public ClipListEditor(PacketIndex index, CutPlanner planner, ClipSet? initial = null)
    {
        Index = index ?? throw new ArgumentNullException(nameof(index));
        Planner = planner ?? throw new ArgumentNullException(nameof(planner));
        State = initial ?? ClipSet.Empty;
        _history.Add(State);
        _cursor = 0;
    }

    public PacketIndex Index { get; }

    public CutPlanner Planner { get; }

    public ClipSet State { get; private set; }

    public bool CanUndo => _cursor > 0;

    public bool CanRedo => _cursor < _history.Count - 1;

    /// <summary>I キー。対象と現在位置で規則が決まる（ui-spec §4.1）。</summary>
    /// <param name="displayPts">表示中フレームの PTS（映像 time_base）。</param>
    /// <param name="frameDuration">表示中フレームの duration。I では使わない（O と引数を揃えるため）。</param>
    /// <param name="isKeyRepeat">キーリピートで押されているか。2個目以降の新規作成を止める。</param>
    public EditResult ApplyIn(long displayPts, long frameDuration, bool isKeyRepeat = false)
    {
        _ = frameDuration;
        var startPts = Planner.SnapStartPts(displayPts);
        var target = State.Target;

        // 行1: 対象＝新規。開始だけ設定したクリップを作り、対象にする。
        if (target is null)
        {
            return isKeyRepeat
                ? EditResult.Unchanged(State, EditNotificationCode.KeyRepeatSuppressed)
                : CreateClip(startPts, null, displayPts, null);
        }

        // 行3: 現在位置が対象の終了以降。次のクリップを作り、対象をそちらへ移す。
        if (target.EndPts is { } end && displayPts >= end)
        {
            return isKeyRepeat
                ? EditResult.Unchanged(State, EditNotificationCode.KeyRepeatSuppressed)
                : CreateClip(startPts, null, displayPts, null);
        }

        // 行2/行4: 対象の開始を変更する。
        var updated = target with { StartPts = startPts, RequestedInPts = displayPts };
        return CommitClip(RequiringReview(updated, target), EditNotificationCode.StartChanged);
    }

    /// <summary>O キー。</summary>
    /// <param name="displayPts">表示中フレームの PTS（映像 time_base）。</param>
    /// <param name="frameDuration">表示中フレームの duration。負値は 0 として扱う。</param>
    /// <param name="isKeyRepeat">キーリピートで押されているか。2個目以降の新規作成を止める。</param>
    public EditResult ApplyOut(long displayPts, long frameDuration, bool isKeyRepeat = false)
    {
        var endPts = Planner.SnapEndPts(displayPts, frameDuration);
        var target = State.Target;

        // 行1: 対象＝新規。終了だけ設定したクリップを作り、対象にする。
        if (target is null)
        {
            return isKeyRepeat
                ? EditResult.Unchanged(State, EditNotificationCode.KeyRepeatSuppressed)
                : CreateClip(null, endPts, null, displayPts);
        }

        var isAfterEnd = target.EndPts is { } end && displayPts >= end;
        var isBeforeOrAtStart = target.StartPts is { } start && displayPts <= start;

        // 行4: 現在位置が対象の開始以前。終了にはできない。
        if (!isAfterEnd && isBeforeOrAtStart)
        {
            return EditResult.Unchanged(
                State,
                EditNotificationCode.OutBeforeStartRejected,
                target.Id,
                "開始より前は終了にできません");
        }

        // 行2/行3: 対象の終了を変更（行3 は延長）。
        var updated = target with { EndPts = endPts, RequestedOutPts = displayPts };
        return CommitClip(RequiringReview(updated, target), EditNotificationCode.EndChanged);
    }

    /// <summary>対象を切り替える。履歴には残さない（ui-spec §4.5）。</summary>
    public EditResult SetTarget(Guid? clipId)
    {
        if (clipId is { } id && State.Find(id) is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoTargetChanged, id);
        }

        if (State.TargetClipId == clipId)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoTargetChanged, clipId);
        }

        var next = State with { TargetClipId = clipId };
        _history[_cursor] = next;
        State = next;
        return new EditResult(
            State,
            new EditNotification(clipId is null ? EditNotificationCode.TargetCleared : EditNotificationCode.TargetChanged, clipId),
            true);
    }

    /// <summary>
    /// 開始ハンドルのドラッグ: 要求位置を安全境界へ吸着（床）させて開始を設定する（ui-spec §4.2）。
    /// 終了と同一または逆転になる要求は拒否する。<paramref name="requestedPts"/> は希望位置として履歴に残る。
    /// </summary>
    public EditResult SetStartPts(Guid clipId, long requestedPts)
    {
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        var start = Planner.SnapStartPts(requestedPts);
        if (clip.EndPts is { } end && start >= end)
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeEmptyOrReversed, clipId, "開始が終了以降になります");
        }

        var updated = clip with { StartPts = start, RequestedInPts = requestedPts };
        return CommitClip(RequiringReview(updated, clip), EditNotificationCode.StartChanged);
    }

    /// <summary>
    /// 終了ハンドルのドラッグ: 要求位置を含めるため、それより後ろの安全境界（無ければ映像終端）へ吸着させて
    /// 終了を設定する（ui-spec §4.2）。開始と同一または逆転になる要求は拒否する。
    /// </summary>
    public EditResult SetEndPts(Guid clipId, long requestedPts)
    {
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        // 要求位置そのものを含めるので、1 tick 後ろを下限にして天井を取る。
        var end = Planner.SnapEndPts(requestedPts, 1);
        if (clip.StartPts is { } start && end <= start)
        {
            return EditResult.Unchanged(State, EditNotificationCode.OutBeforeStartRejected, clipId, "終了が開始以前になります");
        }

        var updated = clip with { EndPts = end, RequestedOutPts = requestedPts };
        return CommitClip(RequiringReview(updated, clip), EditNotificationCode.EndChanged);
    }

    /// <summary>クリップ中央のドラッグ: 長さを保ったまま開始位置を安全境界へ吸着させる。</summary>
    public EditResult SetClipPosition(Guid clipId, long requestedStartPts)
    {
        var clip = State.Find(clipId);
        if (clip is not { StartPts: { } start, EndPts: { } end })
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeIncomplete, clipId);
        }

        var duration = end - start;
        var latestStart = Math.Max(Planner.VideoStartPts, Planner.VideoEndPts - duration);
        var requested = Math.Clamp(requestedStartPts, Planner.VideoStartPts, latestStart);
        var newStart = Planner.SnapStartPts(requested);
        if (newStart > latestStart) newStart = Planner.SnapStartPts(latestStart);
        if (newStart < Planner.VideoStartPts) newStart = Planner.VideoStartPts;
        var newEnd = checked(newStart + duration);
        if (newEnd > Planner.VideoEndPts || !Planner.IsOnSafeBoundary(newStart, newEnd))
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeOffBoundary, clipId);
        }

        var updated = clip with
        {
            StartPts = newStart,
            EndPts = newEnd,
            RequestedInPts = requested,
            RequestedOutPts = checked(requested + duration),
        };
        return CommitClip(RequiringReview(updated, clip), EditNotificationCode.ClipMoved);
    }

    /// <summary>
    /// クリップレーンの空き部分のドラッグ: 両端を吸着させた新しいクリップを作り、対象にする（ui-spec §4.2）。
    /// 開始 &gt;= 終了は拒否し、完成範囲が既存クリップと完全に重複する場合も拒否する（§4.5）。
    /// </summary>
    public EditResult AddClip(long requestedStartPts, long requestedEndPts)
    {
        var start = Planner.SnapStartPts(requestedStartPts);
        var end = Planner.SnapEndPts(requestedEndPts, 1);
        if (end <= start)
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeEmptyOrReversed, null, "開始が終了以降になります");
        }

        var clip = new CutRange(Guid.NewGuid(), null, requestedStartPts, requestedEndPts, start, end, Planner.VideoTimeBase);
        if (IsDuplicateOfAnother(clip, clip.Id))
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeFullyDuplicate, null, "完全に重複しています");
        }

        var clips = new List<CutRange>(State.Clips.Count + 1);
        clips.AddRange(State.Clips);
        clips.Add(clip);
        return Record(State with { Clips = clips, TargetClipId = clip.Id }, EditNotificationCode.ClipCreated, clip.Id);
    }

    /// <summary>
    /// 提案から作ったクリップを追加し、対象にする（docs/auto-cut-learning-plan.md §6.1・§6.3）。
    /// </summary>
    /// <param name="startPts">希望開始位置（この位置を含む）。安全境界へ床寄せして吸着する。</param>
    /// <param name="endPts">
    /// 希望終了位置（<b>排他</b>。<see cref="CutRange.EndPts"/> と同じ意味）。希望範囲を含む後ろの安全境界
    /// （無ければ映像終端）へ吸着する。
    /// </param>
    /// <param name="suggestionId">提案ID。<see cref="CutRange.SuggestionId"/> に残し、保存成功時の記録に使う。</param>
    /// <remarks>
    /// 吸着・逆転の拒否・完全重複の拒否は <see cref="AddClip"/> と同じ規則にする（保存計画に入らない範囲を
    /// 作らない）。作ったクリップは <see cref="ClipOrigin.Suggested"/> かつ
    /// <see cref="ReviewState.Pending"/> で、プレビュー再生を最後まで流して承認するまで保存できない（不変条件 I2）。
    /// <para>
    /// 終了は排他なので <see cref="CutPlanner.SnapEndPts"/> には 1 tick 手前を渡す（提案の終端が既に安全境界の
    /// 上なら、その境界がそのまま終了になる）。
    /// </para>
    /// </remarks>
    public EditResult AddSuggestedClip(long startPts, long endPts, Guid suggestionId)
    {
        var start = Planner.SnapStartPts(startPts);
        var end = SnapExclusiveEndPts(endPts);
        if (end <= start)
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeEmptyOrReversed, null, "開始が終了以降になります");
        }

        var clip = new CutRange(Guid.NewGuid(), null, startPts, endPts, start, end, Planner.VideoTimeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = suggestionId,
            Review = ReviewState.Pending,
        };
        if (IsDuplicateOfAnother(clip, clip.Id))
        {
            return EditResult.Unchanged(State, EditNotificationCode.RangeFullyDuplicate, null, "完全に重複しています");
        }

        var clips = new List<CutRange>(State.Clips.Count + 1);
        clips.AddRange(State.Clips);
        clips.Add(clip);
        return Record(State with { Clips = clips, TargetClipId = clip.Id }, EditNotificationCode.ClipCreated, clip.Id);
    }

    /// <summary>
    /// 提案クリップの確認状態を変える（docs/auto-cut-learning-plan.md §6.2）。
    /// </summary>
    /// <remarks>
    /// <para>
    /// 由来（<see cref="CutRange.Origin"/>）は変えない。状態を戻すかどうか（プレビューが最後まで流れて
    /// 承認できるか）は UI 層が判定し、ここは記録するだけ。手動クリップも呼べるが、その場合の
    /// 既定値は <see cref="ReviewState.NotRequired"/>。
    /// </para>
    /// <para>
    /// 境界を動かす編集（<see cref="SetStartPts"/> / <see cref="SetEndPts"/> / <see cref="MoveStartBoundary"/> /
    /// <see cref="MoveEndBoundary"/> / <see cref="SetClipPosition"/> / <see cref="Split"/> /
    /// <see cref="ApplyIn"/> / <see cref="ApplyOut"/>）は、提案クリップの範囲が変わった時点で自動的に
    /// <see cref="ReviewState.Pending"/> へ戻す（＝再プレビューが必要）。
    /// </para>
    /// </remarks>
    public EditResult SetReview(Guid clipId, ReviewState state)
    {
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        if (clip.Review == state)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        var clips = new List<CutRange>(State.Clips.Count);
        foreach (var item in State.Clips)
        {
            clips.Add(item.Id == clipId ? item with { Review = state } : item);
        }

        return Record(State with { Clips = clips }, EditNotificationCode.None, clipId);
    }

    /// <summary>
    /// 現在位置の直近の安全境界で2つに分ける（ui-spec §4.5）。
    /// 分割位置が対象クリップの端と一致する場合は分割しない。
    /// </summary>
    public EditResult Split(long displayPts)
    {
        var target = State.Target;
        if (target is null || target.StartPts is not { } start || target.EndPts is not { } end)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoTargetChanged);
        }

        var cut = Planner.Boundaries.Ceiling(displayPts) ?? Planner.VideoEndPts;
        if (cut <= start || cut >= end)
        {
            return EditResult.Unchanged(State, EditNotificationCode.SplitAtEdgeIgnored, target.Id);
        }

        var requestedOut = target.RequestedOutPts ?? end;
        // 分割は前半・後半の両方の範囲が変わる。提案クリップなら両方とも再確認にする（§6.2）。
        var firstHalf = RequiringReview(target with { EndPts = cut, RequestedOutPts = cut }, target);
        var secondHalf = RequiringReview(
            new CutRange(
                Guid.NewGuid(),
                null,
                cut,
                Math.Min(end, Math.Max(cut, requestedOut)),
                cut,
                end,
                target.VideoTimeBase)
            {
                // 提案由来の分割は後半も提案として扱い、確認を引き継ぐ（提案IDと由来を残す）。
                Origin = target.Origin,
                SuggestionId = target.SuggestionId,
                Review = target.Review,
            },
            target);

        // 分割した後半が既存クリップと完全に一致するなら分割しない（ui-spec §4.5）。
        if (IsDuplicateOfAnother(secondHalf, secondHalf.Id))
        {
            return EditResult.Unchanged(
                State,
                EditNotificationCode.RangeFullyDuplicate,
                target.Id,
                "分割すると既存のクリップと完全に重複します");
        }

        var clips = new List<CutRange>(State.Clips.Count + 1);
        foreach (var clip in State.Clips)
        {
            clips.Add(clip.Id == target.Id ? firstHalf : clip);
        }

        clips.Add(secondHalf);
        return Record(State with { Clips = clips }, EditNotificationCode.ClipSplit, target.Id, secondHalf.Id.ToString("D"));
    }

    /// <summary>名前を変える。null または空白だけなら名前なしに戻す。名前の妥当性検査は UI が行う（ui-spec §6）。</summary>
    public EditResult Rename(Guid clipId, string name)
    {
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        var normalized = string.IsNullOrWhiteSpace(name) ? null : name.Trim();
        if (string.Equals(clip.Name, normalized, StringComparison.Ordinal))
        {
            return EditResult.Unchanged(State, EditNotificationCode.ClipRenamed, clipId);
        }

        var clips = new List<CutRange>(State.Clips.Count);
        foreach (var item in State.Clips)
        {
            clips.Add(item.Id == clipId ? item with { Name = normalized } : item);
        }

        return Record(State with { Clips = clips }, EditNotificationCode.ClipRenamed, clipId, normalized);
    }

    /// <summary>一覧から削除する（範囲の削除。元動画や出力ファイルは消さない）。</summary>
    public EditResult Remove(Guid clipId)
    {
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        var clips = new List<CutRange>(State.Clips.Count - 1);
        foreach (var item in State.Clips)
        {
            if (item.Id != clipId) clips.Add(item);
        }

        var targetClipId = State.TargetClipId == clipId ? null : State.TargetClipId;
        return Record(State with { Clips = clips, TargetClipId = targetClipId }, EditNotificationCode.ClipRemoved, clipId);
    }

    /// <summary>一覧行の ◀▶: 開始境界を1つ動かす。direction は -1（前）/ +1（次）。</summary>
    public EditResult MoveStartBoundary(Guid clipId, int direction)
    {
        var sign = NormalizeDirection(direction);
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        if (clip.StartPts is not { } start)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection, clipId);
        }

        var candidate = sign < 0 ? Planner.PreviousStartCandidate(start) : Planner.NextStartCandidate(start);
        if (candidate is not { } value || (clip.EndPts is { } end && value >= end))
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection, clipId);
        }

        var updated = clip with { StartPts = value, RequestedInPts = value };
        return CommitClip(RequiringReview(updated, clip), EditNotificationCode.BoundaryMoved);
    }

    /// <summary>一覧行の ◀▶: 終了境界を1つ動かす。direction は -1（前）/ +1（次）。</summary>
    public EditResult MoveEndBoundary(Guid clipId, int direction)
    {
        var sign = NormalizeDirection(direction);
        var clip = State.Find(clipId);
        if (clip is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, clipId);
        }

        if (clip.EndPts is not { } end)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection, clipId);
        }

        var candidate = sign < 0 ? Planner.PreviousEndCandidate(end) : Planner.NextEndCandidate(end);
        if (candidate is not { } value || (clip.StartPts is { } start && value <= start))
        {
            return EditResult.Unchanged(State, EditNotificationCode.NoBoundaryInDirection, clipId);
        }

        var updated = clip with { EndPts = value, RequestedOutPts = value };
        return CommitClip(RequiringReview(updated, clip), EditNotificationCode.BoundaryMoved);
    }

    public EditResult Undo()
    {
        if (_cursor <= 0)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NothingToUndo);
        }

        _cursor--;
        return Restore(EditNotificationCode.UndoApplied);
    }

    public EditResult Redo()
    {
        if (_cursor >= _history.Count - 1)
        {
            return EditResult.Unchanged(State, EditNotificationCode.NothingToRedo);
        }

        _cursor++;
        return Restore(EditNotificationCode.RedoApplied);
    }

    /// <summary>セッション復元。履歴は初期化する（ui-spec §11）。</summary>
    public EditResult Load(ClipSet state)
    {
        ArgumentNullException.ThrowIfNull(state);
        _history.Clear();
        _history.Add(state);
        _cursor = 0;
        State = state;
        return new EditResult(State, EditNotification.None, false);
    }

    /// <summary>
    /// 保存直前の検査。未完成・空・逆転・境界上にない・完全重複を検出する（ui-spec §4.5、design §4）。
    /// 問題が無ければ空。除外対象のクリップは保存計画にも含まれない。
    /// </summary>
    public IReadOnlyList<EditNotification> ValidateBeforeExport()
    {
        var issues = new List<EditNotification>();
        var complete = new List<CutRange>();

        foreach (var clip in State.OrderedClips)
        {
            if (clip.StartPts is not { } start || clip.EndPts is not { } end)
            {
                issues.Add(new EditNotification(EditNotificationCode.RangeIncomplete, clip.Id, "未完成（開始または終了が未設定）"));
                continue;
            }

            if (end <= start)
            {
                issues.Add(new EditNotification(EditNotificationCode.RangeEmptyOrReversed, clip.Id, "長さがありません"));
                continue;
            }

            if (!Planner.IsStartBoundary(start) || !Planner.IsEndBoundary(end))
            {
                issues.Add(new EditNotification(EditNotificationCode.RangeOffBoundary, clip.Id, "安全境界の上にありません"));
                continue;
            }

            var duplicate = complete.FirstOrDefault(other => other.IsExactDuplicateOf(clip));
            if (duplicate is not null)
            {
                issues.Add(new EditNotification(
                    EditNotificationCode.RangeFullyDuplicate,
                    clip.Id,
                    $"並び順 {State.OrdinalOf(duplicate.Id)} 番と完全に重複しています"));
                continue;
            }

            complete.Add(clip);
        }

        return issues;
    }

    /// <summary>
    /// 保存対象になるクリップの一覧。安全境界の外・空・逆転・完全重複は含まない。
    /// 容量見積もりと保存計画が同じ対象を使うためのもの。
    /// </summary>
    public IReadOnlyList<CutRange> ExportableClips() => ExportableClipSelector.Select(Planner, State);

    /// <summary>
    /// 保存を妨げるクリップの指摘（安全境界の外・完全重複）。未完成は含めない（除外してよいので）。
    /// 保存ボタンを無効にする理由に使う（ui-spec §4.5・§6）。
    /// </summary>
    public IReadOnlyList<EditNotification> BlockingExportIssues() => ExportableClipSelector.BlockingIssues(Planner, State);

    /// <summary>
    /// 提案クリップのうちまだ確認されていない件数。保存ボタンの無効理由に使う
    /// （docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。
    /// </summary>
    public int PendingReviewCount =>
        State.Clips.Count(clip => clip.IsAwaitingReview);

    /// <summary>確定済み編集の履歴上限（ui-spec §4.5: 100 操作）。</summary>
    public const int UndoLimit = 100;

    /// <summary>排他の終了位置を含む安全境界へ吸着させる（映像終端も候補）。</summary>
    private long SnapExclusiveEndPts(long endPtsExclusive) =>
        endPtsExclusive == long.MinValue
            ? Planner.VideoStartPts
            : Planner.SnapEndPts(endPtsExclusive - 1, 1);

    private static int NormalizeDirection(int direction) => direction switch
    {
        < 0 => -1,
        > 0 => 1,
        _ => throw new ArgumentOutOfRangeException(nameof(direction), direction, "direction must be -1 or +1"),
    };

    private EditResult CreateClip(long? startPts, long? endPts, long? requestedIn, long? requestedOut)
    {
        var clip = new CutRange(Guid.NewGuid(), null, requestedIn, requestedOut, startPts, endPts, Planner.VideoTimeBase);
        var clips = new List<CutRange>(State.Clips.Count + 1);
        clips.AddRange(State.Clips);
        clips.Add(clip);
        return Record(State with { Clips = clips, TargetClipId = clip.Id }, EditNotificationCode.ClipCreated, clip.Id);
    }

    /// <summary>
    /// 提案クリップの実効範囲が変わったら確認状態を <see cref="ReviewState.Pending"/> へ戻す
    /// （docs/auto-cut-learning-plan.md §6.1・§6.2）。
    /// </summary>
    /// <remarks>
    /// <para>
    /// 承認できるのは「その (開始, 終了) に対するプレビュー再生が最後まで流れた」クリップだけなので、範囲が
    /// 変われば確認は無効になる。希望位置（<see cref="CutRange.RequestedInPts"/> /
    /// <see cref="CutRange.RequestedOutPts"/>）だけの変化では戻さない（実際に保存される範囲は変わらないため）。
    /// 手動クリップは確認が要らないので触らない。
    /// </para>
    /// <para>
    /// Undo/Redo はクリップ集合ごと履歴から戻すので、承認済みから未確認へ戻った状態もそのまま復元される
    /// （記録単位で戻るため、この状態遷移に追加の実装は要らない）。
    /// </para>
    /// </remarks>
    /// <param name="updated">差し替え後のクリップ。</param>
    /// <param name="previous">差し替え前のクリップ（実効範囲の比較元）。</param>
    private static CutRange RequiringReview(CutRange updated, CutRange previous) =>
        updated.Origin == ClipOrigin.Suggested
        && (updated.StartPts != previous.StartPts || updated.EndPts != previous.EndPts)
            ? updated with { Review = ReviewState.Pending }
            : updated;

    /// <summary>1つのクリップを差し替える。完全重複になる場合は編集を拒否する（ui-spec §4.5）。</summary>
    private EditResult CommitClip(CutRange updated, EditNotificationCode code)
    {
        var current = State.Find(updated.Id);
        if (current is null)
        {
            return EditResult.Unchanged(State, EditNotificationCode.None, updated.Id);
        }

        if (current == updated)
        {
            return EditResult.Unchanged(State, code, updated.Id);
        }

        if (updated.IsComplete && IsDuplicateOfAnother(updated, updated.Id))
        {
            return EditResult.Unchanged(
                State,
                EditNotificationCode.RangeFullyDuplicate,
                updated.Id,
                "完全に重複しています");
        }

        var clips = new List<CutRange>(State.Clips.Count);
        foreach (var item in State.Clips)
        {
            clips.Add(item.Id == updated.Id ? updated : item);
        }

        return Record(State with { Clips = clips }, code, updated.Id);
    }

    /// <summary>完成した範囲のうち、完全に重複している組の後ろ側の ID。無ければ null。</summary>
    private static Guid? FindFirstDuplicate(IReadOnlyList<CutRange> clips)
    {
        var complete = new List<CutRange>(clips.Count);
        foreach (var clip in clips)
        {
            if (!clip.IsComplete) continue;
            foreach (var other in complete)
            {
                if (other.IsExactDuplicateOf(clip)) return clip.Id;
            }

            complete.Add(clip);
        }

        return null;
    }

    private bool IsDuplicateOfAnother(CutRange clip, Guid excludeId)
    {
        foreach (var other in State.Clips)
        {
            if (other.Id == excludeId) continue;
            if (other.IsExactDuplicateOf(clip)) return true;
        }

        return false;
    }

    /// <summary>
    /// 編集を1操作として履歴へ積む。上限を超えた古い履歴は捨てる。
    /// 不変条件として、完成した範囲が完全に重複する状態は作らない（ui-spec §4.5）。
    /// 個別の経路（I/O・ドラッグ・分割）で検出し損ねても、ここで編集自体を拒否する。
    /// </summary>
    private EditResult Record(ClipSet next, EditNotificationCode code, Guid? clipId = null, string? detail = null)
    {
        // 既に重複を含む状態（Load で復元した場合）は、新しい重複を増やさない限り通す。
        if (FindFirstDuplicate(next.Clips) is { } duplicateId && FindFirstDuplicate(State.Clips) != duplicateId)
        {
            return EditResult.Unchanged(
                State,
                EditNotificationCode.RangeFullyDuplicate,
                duplicateId,
                detail ?? "完全に重複しています");
        }

        next = next with { Revision = checked(State.Revision + 1) };
        if (_cursor < _history.Count - 1)
        {
            _history.RemoveRange(_cursor + 1, _history.Count - _cursor - 1);
        }

        _history.Add(next);
        if (_history.Count > UndoLimit + 1)
        {
            _history.RemoveRange(0, _history.Count - (UndoLimit + 1));
        }

        _cursor = _history.Count - 1;
        State = next;
        return new EditResult(State, new EditNotification(code, clipId, detail), true);
    }

    /// <summary>スナップショットへ戻す。対象の切り替えは履歴に含めないので、残っていれば現在の対象を維持する。</summary>
    private EditResult Restore(EditNotificationCode code)
    {
        var snapshot = _history[_cursor];
        var targetClipId = State.TargetClipId;
        if (targetClipId is { } id && snapshot.Find(id) is null)
        {
            targetClipId = null;
        }

        State = snapshot with { TargetClipId = targetClipId };
        return new EditResult(State, new EditNotification(code), true);
    }
}
