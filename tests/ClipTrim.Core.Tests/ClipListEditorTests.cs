using ClipTrim.Core;
using Xunit;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.Core.Tests;

/// <summary>ui-spec §4.1 の I/O の表4行、§4.3 の◀▶、§4.5 の分割・削除・名前変更・未完成・重複・Undo100。</summary>
public sealed class ClipListEditorTests
{
    private const long Duration = TestMedia.FrameDuration;

    // ---- ui-spec §4.1 の表4行 ----

    [Fact]
    public void 行1_対象が新規ならIで開始だけのクリップを作り対象にする()
    {
        var editor = CreateEditor();

        var result = editor.ApplyIn(33000, Duration);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipCreated, result.Notification.Code);
        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(32000, clip.StartPts);
        Assert.Null(clip.EndPts);
        Assert.Equal(33000, clip.RequestedInPts);
        Assert.Equal(clip.Id, editor.State.TargetClipId);
        Assert.False(clip.IsComplete);
    }

    [Fact]
    public void 行1_対象が新規ならOで終了だけのクリップを作り対象にする()
    {
        var editor = CreateEditor();

        var result = editor.ApplyOut(33000, Duration);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipCreated, result.Notification.Code);
        var clip = Assert.Single(editor.State.Clips);
        Assert.Null(clip.StartPts);
        Assert.Equal(48000, clip.EndPts);
        Assert.Equal(33000, clip.RequestedOutPts);
        Assert.Equal(clip.Id, editor.State.TargetClipId);
    }

    [Fact]
    public void 行2_終了より前ならIは対象の開始を変更する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.ApplyIn(17000, Duration);        // 終了64000より前

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.StartChanged, result.Notification.Code);
        var clip = editor.State.Find(id)!;
        Assert.Equal(16000, clip.StartPts);
        Assert.Equal(64000, clip.EndPts);
        Assert.Equal(17000, clip.RequestedInPts);
        Assert.Equal(17000 - 16000, clip.StartPaddingTicks);   // 希望より前へ伸びた余白
    }

    [Fact]
    public void 行2_終了より前で開始より後ならOは対象の終了を変更する()
    {
        var editor = CreateEditor();
        editor.ApplyIn(33000, Duration);                     // [32000, 未設定)
        editor.ApplyOut(80000, Duration);                    // [32000, 83200) 映像終端まで
        var id = editor.State.Clips[0].Id;
        Assert.Equal(83200, editor.State.Find(id)!.EndPts);

        var result = editor.ApplyOut(50000, Duration);       // 終了83200より前・開始より後

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.EndChanged, result.Notification.Code);
        Assert.Equal(64000, editor.State.Find(id)!.EndPts);
    }

    [Fact]
    public void 行3_終了以降でIを押すと新しいクリップを作り対象を移す()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var first = editor.State.Clips[0];

        var result = editor.ApplyIn(64000, Duration);        // 終了ちょうど

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipCreated, result.Notification.Code);
        Assert.Equal(2, editor.State.Clips.Count);
        var created = editor.State.Clips.Single(c => c.Id != first.Id);
        Assert.Equal(64000, created.StartPts);
        Assert.Null(created.EndPts);
        Assert.Equal(created.Id, editor.State.TargetClipId);
        Assert.Equal(64000, editor.State.Find(first.Id)!.EndPts);   // 元のクリップは変わらない
    }

    [Fact]
    public void 行3_終了以降でOを押すと対象の終了を延長する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.ApplyOut(70000, Duration);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.EndChanged, result.Notification.Code);
        Assert.Equal(80000, editor.State.Find(id)!.EndPts);
        Assert.Single(editor.State.Clips);
    }

    [Fact]
    public void 行4_開始以前ならIは開始を変更する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.ApplyIn(10000, Duration);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.StartChanged, result.Notification.Code);
        Assert.Equal(0, editor.State.Find(id)!.StartPts);
        Assert.Equal(64000, editor.State.Find(id)!.EndPts);
    }

    [Theory]
    [InlineData(10000)]   // 開始より前
    [InlineData(32000)]   // 開始ちょうど
    public void 行4_開始以前ならOは変更せず通知する(long displayPts)
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.ApplyOut(displayPts, Duration);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.OutBeforeStartRejected, result.Notification.Code);
        Assert.Equal(64000, editor.State.Find(id)!.EndPts);
        Assert.Single(editor.State.Clips);
    }

    // ---- 吸着の境界条件 ----

    [Fact]
    public void クリップ中央のドラッグは長さを保って開始位置を動かす()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;

        var result = editor.SetClipPosition(id, 49000);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipMoved, result.Notification.Code);
        var clip = editor.State.Find(id)!;
        Assert.Equal(48000, clip.StartPts);
        Assert.Equal(80000, clip.EndPts);
        Assert.Equal(32000, clip.EndPts - clip.StartPts);
    }

    [Fact]
    public void クリップ移動は映像終端を越えない()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;

        var result = editor.SetClipPosition(id, long.MaxValue);

        Assert.True(result.Changed);
        var clip = editor.State.Find(id)!;
        Assert.True(clip.StartPts >= 0);
        Assert.True(clip.EndPts <= editor.Planner.VideoEndPts);
        Assert.Equal(32000, clip.EndPts - clip.StartPts);
    }

    [Fact]
    public void ちょうど安全境界の位置でIを押すとその境界のままになる()
    {
        var editor = CreateEditor();

        editor.ApplyIn(16000, Duration);

        Assert.Equal(16000, Assert.Single(editor.State.Clips).StartPts);
        Assert.Equal(16000, Assert.Single(editor.State.Clips).RequestedInPts);
    }

    [Fact]
    public void 終了が境界ちょうどに一致する場合はその境界を使う()
    {
        var editor = CreateEditor();
        editor.ApplyIn(0, Duration);

        editor.ApplyOut(15936, Duration);   // 15936 + 64 = 16000

        Assert.Equal(16000, Assert.Single(editor.State.Clips).EndPts);
    }

    [Fact]
    public void 最終フレームの終了は映像終端になる()
    {
        var editor = CreateEditor();
        editor.ApplyIn(0, Duration);

        editor.ApplyOut(83136, Duration);   // 最終フレーム 83200-64

        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(83200, clip.EndPts);
        Assert.Equal(editor.Planner.VideoEndPts, clip.EndPts);
    }

    // ---- キーリピート ----

    [Fact]
    public void キーリピートでは新しいクリップを作らない()
    {
        var editor = CreateEditor();

        var first = editor.ApplyIn(33000, Duration, isKeyRepeat: true);

        Assert.False(first.Changed);
        Assert.Equal(EditNotificationCode.KeyRepeatSuppressed, first.Notification.Code);
        Assert.Empty(editor.State.Clips);
    }

    [Fact]
    public void 行3でIを押し続けても新規クリップは1個だけ()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)

        Assert.True(editor.ApplyIn(70000, Duration).Changed);
        Assert.Equal(2, editor.State.Clips.Count);

        var repeated = editor.ApplyIn(70000, Duration, isKeyRepeat: true);
        Assert.False(repeated.Changed);
        Assert.Equal(2, editor.State.Clips.Count);

        Assert.False(editor.ApplyIn(70000, Duration, isKeyRepeat: true).Changed);
        Assert.Equal(2, editor.State.Clips.Count);
    }

    [Fact]
    public void 行1でOを押し続けても新規クリップは1個だけ()
    {
        var editor = CreateEditor();

        Assert.True(editor.ApplyOut(33000, Duration).Changed);
        Assert.Single(editor.State.Clips);

        Assert.False(editor.ApplyOut(33000, Duration, isKeyRepeat: true).Changed);
        Assert.Single(editor.State.Clips);
    }

    // ---- 重複 ----

    [Fact]
    public void 完全重複になる確定は拒否する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // A[32000, 64000)
        var first = editor.State.Clips[0];
        editor.SetTarget(null);

        editor.ApplyIn(33000, Duration);                     // B[32000, 未設定)
        var duplicate = editor.ApplyOut(63936, Duration);    // B → [32000, 64000)

        Assert.False(duplicate.Changed);
        Assert.Equal(EditNotificationCode.RangeFullyDuplicate, duplicate.Notification.Code);
        Assert.Equal(2, editor.State.Clips.Count);
        var second = editor.State.Clips.Single(c => c.Id != first.Id);
        Assert.Null(second.EndPts);
        Assert.Equal(64000, editor.State.Find(first.Id)!.EndPts);
    }

    [Fact]
    public void 部分重複は許可し重なりとして残る()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // A[32000, 64000)
        editor.SetTarget(null);

        editor.ApplyIn(17000, Duration);                     // B[16000, 未設定)
        var result = editor.ApplyOut(47000, Duration);       // B → [16000, 48000)

        Assert.True(result.Changed);
        Assert.Equal(2, editor.State.Clips.Count);
        var clips = editor.State.Clips;
        Assert.True(clips[0].Overlaps(clips[1]));
    }

    // ---- 分割 ----

    [Fact]
    public void 分割は現在位置の直近の境界で2つに分ける()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.Split(47000);                    // 直近の境界は 48000

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipSplit, result.Notification.Code);
        Assert.Equal(2, editor.State.Clips.Count);
        var halves = editor.State.Clips.OrderBy(c => c.StartPts!.Value).ToList();
        Assert.Equal(32000, halves[0].StartPts);
        Assert.Equal(48000, halves[0].EndPts);
        Assert.Equal(48000, halves[1].StartPts);
        Assert.Equal(64000, halves[1].EndPts);
        Assert.Equal(id, editor.State.TargetClipId);          // 対象は前半のまま
    }

    [Theory]
    [InlineData(32000)]   // 開始と一致
    [InlineData(31000)]   // 開始より前（境界0が対象外）
    [InlineData(63000)]   // 終了と一致
    [InlineData(70000)]   // 終了より後
    public void 端と一致する分割は行わない(long displayPts)
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)

        var result = editor.Split(displayPts);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.SplitAtEdgeIgnored, result.Notification.Code);
        Assert.Single(editor.State.Clips);
    }

    [Fact]
    public void 分割した後半が既存と完全重複になる場合は分割しない()
    {
        var editor = CreateEditor();
        var timeBase = editor.Planner.VideoTimeBase;
        var wide = new CutRange(Guid.NewGuid(), null, null, null, 32000, 80000, timeBase);   // 分割対象
        var existing = new CutRange(Guid.NewGuid(), null, null, null, 64000, 80000, timeBase);
        editor.Load(new ClipSet(new[] { wide, existing }, wide.Id, 1));

        var result = editor.Split(64000);   // 後半が [64000, 80000) で既存と同一になる

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.RangeFullyDuplicate, result.Notification.Code);
        Assert.Equal(2, editor.State.Clips.Count);
        Assert.Equal(32000, editor.State.Find(wide.Id)!.StartPts);
        Assert.Equal(80000, editor.State.Find(wide.Id)!.EndPts);
    }

    [Fact]
    public void 対象が無いときの分割は何もしない()
    {
        var editor = CreateEditor();

        var result = editor.Split(33000);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.NoTargetChanged, result.Notification.Code);
    }

    // ---- 名前変更・削除 ----

    [Fact]
    public void 名前を変更できる()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;

        var result = editor.Rename(id, "  シーンA  ");

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipRenamed, result.Notification.Code);
        Assert.Equal("シーンA", editor.State.Find(id)!.Name);
        Assert.Equal("シーンA", editor.State.Find(id)!.DisplayName);
    }

    [Fact]
    public void 空の名前は名前なしに戻す()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;
        editor.Rename(id, "シーンA");

        editor.Rename(id, "   ");

        Assert.Null(editor.State.Find(id)!.Name);
    }

    [Fact]
    public void 削除は一覧から消し対象を新規に戻す()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;

        var result = editor.Remove(id);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipRemoved, result.Notification.Code);
        Assert.Empty(editor.State.Clips);
        Assert.Null(editor.State.TargetClipId);
    }

    // ---- 一覧行の◀▶ ----

    [Fact]
    public void 開始の前後移動は1境界ずつで希望位置も追従する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var back = editor.MoveStartBoundary(id, -1);
        Assert.True(back.Changed);
        Assert.Equal(EditNotificationCode.BoundaryMoved, back.Notification.Code);
        Assert.Equal(16000, editor.State.Find(id)!.StartPts);
        Assert.Equal(16000, editor.State.Find(id)!.RequestedInPts);
        Assert.Equal(0, editor.State.Find(id)!.StartPaddingTicks);

        var forward = editor.MoveStartBoundary(id, +1);
        Assert.Equal(32000, editor.State.Find(id)!.StartPts);
        Assert.Equal(32000, editor.State.Find(id)!.RequestedInPts);
        Assert.Equal(0, editor.State.Find(id)!.StartPaddingTicks);
    }

    [Fact]
    public void 終了の前後移動は映像終端まで動ける()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var first = editor.MoveEndBoundary(id, +1);
        Assert.True(first.Changed);
        Assert.Equal(80000, editor.State.Find(id)!.EndPts);

        var toVideoEnd = editor.MoveEndBoundary(id, +1);
        Assert.True(toVideoEnd.Changed);
        Assert.Equal(83200, editor.State.Find(id)!.EndPts);
        Assert.Equal(83200, editor.State.Find(id)!.RequestedOutPts);

        var blocked = editor.MoveEndBoundary(id, +1);
        Assert.False(blocked.Changed);
        Assert.Equal(EditNotificationCode.NoBoundaryInDirection, blocked.Notification.Code);
        Assert.Equal(83200, editor.State.Find(id)!.EndPts);
    }

    [Fact]
    public void 開始を終了より後ろへは動かせない()
    {
        var editor = CreateEditor();
        editor.ApplyIn(49000, Duration);    // [48000, 未設定)
        editor.ApplyOut(63000, Duration);   // [48000, 64000)
        var id = editor.State.Clips[0].Id;

        var blocked = editor.MoveStartBoundary(id, +1);

        Assert.False(blocked.Changed);
        Assert.Equal(EditNotificationCode.NoBoundaryInDirection, blocked.Notification.Code);
        Assert.Equal(48000, editor.State.Find(id)!.StartPts);
    }

    // ---- マウスのドラッグ（ui-spec §4.2） ----

    [Fact]
    public void 開始ハンドルのドラッグは床へ吸着し希望位置を残す()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.SetStartPts(id, 17000);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.StartChanged, result.Notification.Code);
        Assert.Equal(16000, editor.State.Find(id)!.StartPts);
        Assert.Equal(17000, editor.State.Find(id)!.RequestedInPts);
        Assert.Equal(1000, editor.State.Find(id)!.StartPaddingTicks);
    }

    [Fact]
    public void 開始ハンドルを終了以降へは動かせない()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.SetStartPts(id, 70000);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.RangeEmptyOrReversed, result.Notification.Code);
        Assert.Equal(32000, editor.State.Find(id)!.StartPts);
    }

    [Fact]
    public void 終了ハンドルは要求位置ちょうどの境界を終了にしない()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.SetEndPts(id, 64000);            // 64000 のフレームを残す

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.EndChanged, result.Notification.Code);
        Assert.Equal(80000, editor.State.Find(id)!.EndPts);
        Assert.Equal(64000, editor.State.Find(id)!.RequestedOutPts);
    }

    [Fact]
    public void 終了ハンドルを開始以前へは動かせない()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var result = editor.SetEndPts(id, 10000);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.OutBeforeStartRejected, result.Notification.Code);
        Assert.Equal(64000, editor.State.Find(id)!.EndPts);
    }

    [Fact]
    public void 空き部分のドラッグで両端を吸着したクリップを作る()
    {
        var editor = CreateEditor();

        var result = editor.AddClip(17000, 47000);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipCreated, result.Notification.Code);
        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(16000, clip.StartPts);
        Assert.Equal(48000, clip.EndPts);
        Assert.Equal(17000, clip.RequestedInPts);
        Assert.Equal(47000, clip.RequestedOutPts);
        Assert.Equal(clip.Id, editor.State.TargetClipId);
    }

    [Fact]
    public void 逆転した範囲のドラッグは拒否する()
    {
        var editor = CreateEditor();

        var result = editor.AddClip(47000, 17000);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.RangeEmptyOrReversed, result.Notification.Code);
        Assert.Empty(editor.State.Clips);
    }

    [Fact]
    public void 完全重複するドラッグは拒否するが部分重複は許可する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)

        var duplicate = editor.AddClip(33000, 63936);        // [32000, 64000) と同一
        Assert.False(duplicate.Changed);
        Assert.Equal(EditNotificationCode.RangeFullyDuplicate, duplicate.Notification.Code);
        Assert.Single(editor.State.Clips);

        var overlapping = editor.AddClip(47000, 78000);      // [32000, 80000) は部分重複
        Assert.True(overlapping.Changed);
        Assert.Equal(2, editor.State.Clips.Count);
    }

    // ---- 対象の切り替え ----

    [Fact]
    public void 対象の切り替えは履歴を作らない()
    {
        var editor = EditorWithCompleteClip(33000, 63000);   // [32000, 64000)
        var id = editor.State.Clips[0].Id;

        var cleared = editor.SetTarget(null);
        Assert.True(cleared.Changed);
        Assert.Equal(EditNotificationCode.TargetCleared, cleared.Notification.Code);

        // 直前の編集だけを取り消し、対象は現在の「新規」を維持する
        var undo = editor.Undo();
        Assert.True(undo.Changed);
        Assert.Null(editor.State.TargetClipId);          // 対象の切り替えは戻さない
        Assert.Null(editor.State.Find(id)!.EndPts);      // O の確定だけが取り消される
    }

    [Fact]
    public void 同じ対象への切り替えは変更なし()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;

        var result = editor.SetTarget(id);

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.NoTargetChanged, result.Notification.Code);
    }

    [Fact]
    public void 存在しない対象は受け付けない()
    {
        var editor = CreateEditor();

        var result = editor.SetTarget(Guid.NewGuid());

        Assert.False(result.Changed);
        Assert.Null(editor.State.TargetClipId);
    }

    // ---- Undo / Redo ----

    [Fact]
    public void UndoとRedoが往復する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;
        editor.Rename(id, "A");

        var undo = editor.Undo();
        Assert.True(undo.Changed);
        Assert.Equal(EditNotificationCode.UndoApplied, undo.Notification.Code);
        Assert.Null(editor.State.Find(id)!.Name);

        var redo = editor.Redo();
        Assert.True(redo.Changed);
        Assert.Equal(EditNotificationCode.RedoApplied, redo.Notification.Code);
        Assert.Equal("A", editor.State.Find(id)!.Name);
    }

    [Fact]
    public void Undoは100操作まで遡りそれ以上は戻せない()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;
        for (var i = 1; i <= 150; i++)
        {
            Assert.True(editor.Rename(id, "n" + i).Changed);
        }

        for (var i = 0; i < ClipListEditor.UndoLimit; i++)
        {
            Assert.True(editor.Undo().Changed);
        }

        Assert.False(editor.CanUndo);
        Assert.Equal("n50", editor.State.Find(id)!.Name);
        Assert.Equal(EditNotificationCode.NothingToUndo, editor.Undo().Notification.Code);
    }

    [Fact]
    public void 新しい編集はRedoを取り消す()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;
        editor.Rename(id, "A");
        editor.Rename(id, "B");
        editor.Undo();

        editor.Rename(id, "C");

        Assert.False(editor.CanRedo);
        Assert.Equal(EditNotificationCode.NothingToRedo, editor.Redo().Notification.Code);
        Assert.Equal("C", editor.State.Find(id)!.Name);
    }

    [Fact]
    public void 履歴が無いときのUndoとRedoは何もしない()
    {
        var editor = CreateEditor();

        Assert.False(editor.CanUndo);
        Assert.False(editor.CanRedo);
        Assert.Equal(EditNotificationCode.NothingToUndo, editor.Undo().Notification.Code);
        Assert.Equal(EditNotificationCode.NothingToRedo, editor.Redo().Notification.Code);
    }

    [Fact]
    public void Loadは状態を入れ替え履歴を初期化する()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        var id = editor.State.Clips[0].Id;
        editor.Rename(id, "A");

        var clip = new CutRange(id, null, null, null, 16000, 48000, editor.Planner.VideoTimeBase);
        var loaded = editor.Load(new ClipSet(new[] { clip }, clip.Id, 42));

        Assert.False(loaded.Changed);
        Assert.False(editor.CanUndo);
        Assert.False(editor.CanRedo);
        Assert.Equal(42, editor.State.Revision);
        Assert.Single(editor.State.Clips);
        Assert.Equal(clip.Id, editor.State.TargetClipId);
    }

    // ---- 保存前検査 ----

    [Fact]
    public void 保存前検査は問題が無ければ空()
    {
        var editor = EditorWithCompleteClip(33000, 63000);

        Assert.Empty(editor.ValidateBeforeExport());
    }

    [Fact]
    public void 未完成クリップを検出する()
    {
        var editor = CreateEditor();
        editor.ApplyIn(33000, Duration);

        var issues = editor.ValidateBeforeExport();

        Assert.Single(issues);
        Assert.Equal(EditNotificationCode.RangeIncomplete, issues[0].Code);
        Assert.Equal(editor.State.Clips[0].Id, issues[0].ClipId);
    }

    [Fact]
    public void 復元した状態に重複があっても他の編集は妨げない()
    {
        var editor = CreateEditor();
        var timeBase = editor.Planner.VideoTimeBase;
        var first = new CutRange(Guid.NewGuid(), null, null, null, 32000, 64000, timeBase);
        var second = new CutRange(Guid.NewGuid(), null, null, null, 32000, 64000, timeBase);
        editor.Load(new ClipSet(new[] { first, second }, null, 1));
        Assert.Single(editor.ValidateBeforeExport());   // 復元時点で完全重複として報告される

        // 重複を増やさない編集（削除）は通る
        Assert.True(editor.Remove(second.Id).Changed);
        Assert.Empty(editor.ValidateBeforeExport());
    }

    [Fact]
    public void 空と逆転を検出する()
    {
        var editor = CreateEditor();
        var timeBase = editor.Planner.VideoTimeBase;
        var reversed = new CutRange(Guid.NewGuid(), null, null, null, 64000, 32000, timeBase);
        var zero = new CutRange(Guid.NewGuid(), null, null, null, 32000, 32000, timeBase);
        editor.Load(new ClipSet(new[] { reversed, zero }, null, 0));

        var issues = editor.ValidateBeforeExport();

        Assert.Equal(2, issues.Count);
        Assert.All(issues, issue => Assert.Equal(EditNotificationCode.RangeEmptyOrReversed, issue.Code));
    }

    [Fact]
    public void 安全境界の上に無い範囲を検出する()
    {
        var editor = CreateEditor();
        var timeBase = editor.Planner.VideoTimeBase;
        var offBoundary = new CutRange(Guid.NewGuid(), null, null, null, 33000, 47000, timeBase);
        editor.Load(new ClipSet(new[] { offBoundary }, null, 0));

        var issues = editor.ValidateBeforeExport();

        Assert.Single(issues);
        Assert.Equal(EditNotificationCode.RangeOffBoundary, issues[0].Code);
    }

    [Fact]
    public void 完全重複を検出する()
    {
        var editor = CreateEditor();
        var timeBase = editor.Planner.VideoTimeBase;
        var first = new CutRange(Guid.NewGuid(), null, null, null, 32000, 64000, timeBase);
        var second = new CutRange(Guid.NewGuid(), null, null, null, 32000, 64000, timeBase);
        editor.Load(new ClipSet(new[] { first, second }, null, 0));

        var issues = editor.ValidateBeforeExport();

        Assert.Single(issues);
        Assert.Equal(EditNotificationCode.RangeFullyDuplicate, issues[0].Code);
        Assert.Equal(second.Id, issues[0].ClipId);
    }

    [Fact]
    public void 未完成と完成が混ざっても完成分だけ検査を通す()
    {
        var editor = EditorWithCompleteClip(33000, 63000);
        editor.SetTarget(null);
        editor.ApplyIn(70000, Duration);   // 未完成の2件目

        var issues = editor.ValidateBeforeExport();

        Assert.Single(issues);
        Assert.Equal(EditNotificationCode.RangeIncomplete, issues[0].Code);
    }

    [Fact]
    public void UI報告の再現_IからOで作る途中の完全重複は拒否される()
    {
        var index = TestMedia.Real;
        var editor = new ClipListEditor(index, new CutPlanner(index));

        // 1. 既存クリップ 64000-160000 を同じ I→O 経路で作る（5.0秒開始・10.0秒＋1フレーム終了）
        Assert.True(editor.ApplyIn(76800, TestMedia.FrameDuration).Changed);
        Assert.True(editor.ApplyOut(153664, TestMedia.FrameDuration).Changed);
        var existing = Assert.Single(editor.State.Clips);
        Assert.Equal(64000, existing.StartPts);
        Assert.Equal(160000, existing.EndPts);

        // 2. 対象を「新しいクリップ」へ戻して同じ範囲を作ろうとする
        Assert.Equal(EditNotificationCode.TargetCleared, editor.SetTarget(null).Notification.Code);
        Assert.True(editor.ApplyIn(76800, TestMedia.FrameDuration).Changed);
        Assert.Equal(2, editor.State.Clips.Count);

        var duplicate = editor.ApplyOut(153664, TestMedia.FrameDuration);

        // 3. 完成した時点で既存と完全同値なので作らない（ui-spec §4.5）
        Assert.False(duplicate.Changed);
        Assert.Equal(EditNotificationCode.RangeFullyDuplicate, duplicate.Notification.Code);
        Assert.Equal(2, editor.State.Clips.Count);
        Assert.Single(editor.State.CompleteClips);
        var created = editor.State.Clips.Single(c => c.Id != existing.Id);
        Assert.Null(created.EndPts);
    }

    [Fact]
    public void 実素材の希望10_20から20_10秒をIとOで作ると9_375から20_833333秒の2750フレームになる()
    {
        var index = TestMedia.Real;
        var editor = new ClipListEditor(index, new CutPlanner(index));

        var started = editor.ApplyIn(TestMedia.RequestedInPts, TestMedia.FrameDuration);   // 10.20s
        var ended = editor.ApplyOut(TestMedia.RequestedOutPts, TestMedia.FrameDuration);   // 20.10s

        Assert.True(started.Changed);
        Assert.True(ended.Changed);
        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(TestMedia.ExpectedStartPts, clip.StartPts);
        Assert.Equal(TestMedia.ExpectedEndPts, clip.EndPts);
        Assert.True(clip.IsComplete);
        Assert.Equal(TestMedia.ExpectedFrameCount, editor.Planner.CountFrames(clip.StartPts!.Value, clip.EndPts!.Value));
        Assert.Equal(9.375, clip.VideoTimeBase.ToSeconds(clip.StartPts!.Value), 12);
        Assert.Equal(20.833333333, clip.VideoTimeBase.ToSeconds(clip.EndPts!.Value), 9);
        // 希望より前後へ伸びた余白（10.20 - 9.375 = 0.825s、20.833333 - 20.10 = 0.733333s）
        Assert.Equal(12672, clip.StartPaddingTicks);
        Assert.Equal(11264, clip.EndPaddingTicks);
        Assert.Empty(editor.ValidateBeforeExport());
    }

    private static ClipListEditor CreateEditor()
    {
        var index = TestMedia.Small();
        return new ClipListEditor(index, new CutPlanner(index));
    }

    /// <summary>I と O で完成クリップを1つ作った状態。[SnapStart(in), SnapEnd(out)) になる。</summary>
    private static ClipListEditor EditorWithCompleteClip(long inDisplayPts, long outDisplayPts)
    {
        var editor = CreateEditor();
        Assert.True(editor.ApplyIn(inDisplayPts, Duration).Changed);
        Assert.True(editor.ApplyOut(outDisplayPts, Duration).Changed);
        return editor;
    }
}
