using ClipTrim.Core;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// docs/auto-cut-learning-plan.md §6.1 の Core 側の保存ゲート（不変条件 I2）。
/// 提案クリップは未確認のままでは保存対象にならず、境界を動かすと未確認へ戻る。
/// </summary>
public sealed class SuggestionReviewGateTests
{
    private const long Duration = TestMedia.FrameDuration;

    // ---- 未確認のゲート ----

    [Fact]
    public void 提案クリップを追加すると由来と提案IDと未確認を持つ()
    {
        var editor = CreateEditor();
        var suggestionId = Guid.NewGuid();

        var result = editor.AddSuggestedClip(17000, 32000, suggestionId);

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipCreated, result.Notification.Code);
        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(clip.Id, editor.State.TargetClipId);
        Assert.Equal(ClipOrigin.Suggested, clip.Origin);
        Assert.Equal(suggestionId, clip.SuggestionId);
        Assert.Equal(ReviewState.Pending, clip.Review);
        Assert.True(clip.IsAwaitingReview);
        Assert.Equal(16000, clip.StartPts);
        Assert.Equal(32000, clip.EndPts);
    }

    [Fact]
    public void 未確認の提案クリップが1件でもあれば保存を止める()
    {
        var editor = EditorWithApprovedSuggestion();
        editor.SetTarget(null);   // 対象が完成済みのままだと I/O ではなく対象の変更になる

        var result = editor.AddSuggestedClip(48000, 64000, Guid.NewGuid());
        Assert.True(result.Changed);

        var issues = editor.BlockingExportIssues();

        var issue = Assert.Single(issues);
        Assert.Equal(EditNotificationCode.SuggestionNotReviewed, issue.Code);
        Assert.Equal(result.Notification.ClipId, issue.ClipId);
        Assert.False(string.IsNullOrWhiteSpace(issue.Detail));
    }

    [Fact]
    public void 未確認の提案クリップは保存対象に含まれない()
    {
        var editor = CreateEditor();
        editor.AddSuggestedClip(17000, 32000, Guid.NewGuid());

        Assert.Empty(editor.ExportableClips());
        Assert.Empty(ExportableClipSelector.Select(editor.Planner, editor.State));
    }

    [Fact]
    public void 承認すると保存できるようになる()
    {
        var editor = CreateEditor();
        var added = editor.AddSuggestedClip(17000, 32000, Guid.NewGuid());

        var approved = editor.SetReview(added.Notification.ClipId!.Value, ReviewState.Approved);

        Assert.True(approved.Changed);
        Assert.Empty(editor.BlockingExportIssues());
        var clip = Assert.Single(editor.ExportableClips());
        Assert.Equal(ReviewState.Approved, clip.Review);
        Assert.Equal(ClipOrigin.Suggested, clip.Origin);
    }

    [Fact]
    public void 同じ確認状態を設定しても履歴を増やさない()
    {
        var editor = CreateEditor();
        var added = editor.AddSuggestedClip(17000, 32000, Guid.NewGuid());
        var id = added.Notification.ClipId!.Value;
        Assert.True(editor.SetReview(id, ReviewState.Approved).Changed);

        var unchanged = editor.SetReview(id, ReviewState.Approved);

        Assert.False(unchanged.Changed);
        Assert.Equal(ReviewState.Approved, editor.State.Find(id)!.Review);
    }

    [Fact]
    public void 存在しないクリップの確認状態は変えない()
    {
        var editor = EditorWithApprovedSuggestion();

        var result = editor.SetReview(Guid.NewGuid(), ReviewState.Pending);

        Assert.False(result.Changed);
        Assert.Empty(editor.BlockingExportIssues());
    }

    [Fact]
    public void 手動クリップは確認不要のまま保存できる()
    {
        var editor = EditorWithCompleteClip();
        var clip = Assert.Single(editor.State.Clips);

        Assert.Equal(ClipOrigin.Manual, clip.Origin);
        Assert.Equal(ReviewState.NotRequired, clip.Review);
        Assert.False(clip.IsAwaitingReview);
        Assert.Empty(editor.BlockingExportIssues());
        Assert.Single(editor.ExportableClips());
    }

    [Fact]
    public void 未完成の提案クリップは未完成として扱い確認の指摘を出さない()
    {
        var editor = CreateEditor();
        editor.Load(new ClipSet(
            new[] { new CutRange(Guid.NewGuid(), null, null, null, 16000, null, editor.Planner.VideoTimeBase)
            {
                Origin = ClipOrigin.Suggested,
                SuggestionId = Guid.NewGuid(),
                Review = ReviewState.Pending,
            } },
            null,
            1));

        // 未完成は「除外してよい」ものとして扱う（保存前検査の既存規則）。
        Assert.Empty(editor.BlockingExportIssues());
        Assert.Single(editor.ValidateBeforeExport());
        Assert.Empty(editor.ExportableClips());
    }

    [Fact]
    public void 提案クリップと手動クリップが混ざっても未確認の分だけで保存を止める()
    {
        var editor = EditorWithCompleteClip();                       // 手動 16000..32000
        editor.SetTarget(null);
        Assert.True(editor.AddSuggestedClip(48000, 64000, Guid.NewGuid()).Changed);

        Assert.Single(editor.ExportableClips());                     // 手動の1件だけが対象
        var issue = Assert.Single(editor.BlockingExportIssues());
        Assert.Equal(EditNotificationCode.SuggestionNotReviewed, issue.Code);
    }

    [Fact]
    public void 未確認の提案クリップは重複判定の先勝ちを奪わない()
    {
        // 承認済み（手動）と同じ範囲を持つ未確認の提案があっても、保存できる側は外さない。
        var index = TestMedia.Small();
        var planner = new CutPlanner(index);
        var timeBase = index.Video.TimeBase;
        var manual = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var pending = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = Guid.NewGuid(),
            Review = ReviewState.Pending,
        };

        // 並び順は「開始が同じなら終了の小さい順」なので、どちらが先でも保存対象は手動の1件。
        var clips = new ClipSet(new[] { pending, manual }, null, 1);

        var selected = Assert.Single(ExportableClipSelector.Select(planner, clips));
        Assert.Equal(manual.Id, selected.Id);
        var issue = Assert.Single(ExportableClipSelector.BlockingIssues(planner, clips));
        Assert.Equal(EditNotificationCode.SuggestionNotReviewed, issue.Code);
        Assert.Equal(pending.Id, issue.ClipId);
    }

    // ---- 境界が変わったら未確認へ戻る ----

    [Fact]
    public void 開始を変えると未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();
        var id = ApprovedId(editor);

        var result = editor.SetStartPts(id, 8000);

        Assert.True(result.Changed);
        Assert.Equal(0, editor.State.Find(id)!.StartPts);   // 希望 8000 は手前の安全境界 0 へ吸着する

        Assert.Equal(ReviewState.Pending, editor.State.Find(id)!.Review);
        Assert.Equal(ClipOrigin.Suggested, editor.State.Find(id)!.Origin);
        Assert.Single(editor.BlockingExportIssues());
    }

    [Fact]
    public void 終了を変えると未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();

        var result = editor.SetEndPts(ApprovedId(editor), 47000);

        Assert.True(result.Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(ApprovedId(editor))!.Review);
    }

    [Fact]
    public void 開始ハンドルを1つ動かすと未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();

        var result = editor.MoveStartBoundary(ApprovedId(editor), -1);

        Assert.True(result.Changed);
        Assert.Equal(0, editor.State.Find(ApprovedId(editor))!.StartPts);
        Assert.Equal(ReviewState.Pending, editor.State.Find(ApprovedId(editor))!.Review);
    }

    [Fact]
    public void 終了ハンドルを1つ動かすと未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();

        var result = editor.MoveEndBoundary(ApprovedId(editor), 1);

        Assert.True(result.Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(ApprovedId(editor))!.Review);
    }

    [Fact]
    public void クリップを移動すると未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();

        var result = editor.SetClipPosition(ApprovedId(editor), 32000);

        Assert.True(result.Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(ApprovedId(editor))!.Review);
    }

    [Fact]
    public void Iで開始を変えると未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();   // 追加したクリップがそのまま対象になっている

        var result = editor.ApplyIn(15000, Duration);

        Assert.True(result.Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(ApprovedId(editor))!.Review);
    }

    [Fact]
    public void Oで終了を変えると未確認へ戻る()
    {
        var editor = EditorWithApprovedSuggestion();

        var result = editor.ApplyOut(46000, Duration);

        Assert.True(result.Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(ApprovedId(editor))!.Review);
    }

    [Fact]
    public void 分割すると前半と後半の両方が未確認へ戻る()
    {
        var editor = EditorWithApprovedRange(48000);
        var id = ApprovedId(editor);

        var result = editor.Split(30000);   // 直近の安全境界 32000 で分割する

        Assert.True(result.Changed);
        Assert.Equal(EditNotificationCode.ClipSplit, result.Notification.Code);
        Assert.Equal(2, editor.State.Clips.Count);
        Assert.All(editor.State.Clips, clip =>
        {
            Assert.Equal(ReviewState.Pending, clip.Review);
            Assert.Equal(ClipOrigin.Suggested, clip.Origin);
        });
        Assert.Equal(2, editor.BlockingExportIssues().Count);
    }

    [Fact]
    public void 範囲が変わらない操作では確認済みのまま()
    {
        var editor = EditorWithApprovedSuggestion();
        var id = ApprovedId(editor);

        // 名前の変更と対象の切り替えは保存される範囲を変えない。
        Assert.True(editor.Rename(id, "提案A").Changed);
        Assert.True(editor.SetTarget(null).Changed);
        Assert.True(editor.Rename(id, "提案B").Changed);

        Assert.Equal(ReviewState.Approved, editor.State.Find(id)!.Review);
        Assert.Empty(editor.BlockingExportIssues());
    }

    [Fact]
    public void 手動クリップは境界を動かしても確認状態が変わらない()
    {
        var editor = EditorWithCompleteClip();
        var id = editor.State.Clips[0].Id;

        Assert.True(editor.SetStartPts(id, 8000).Changed);
        Assert.True(editor.SetEndPts(id, 48000).Changed);
        Assert.True(editor.MoveStartBoundary(id, 1).Changed);
        Assert.True(editor.MoveEndBoundary(id, -1).Changed);

        var clip = editor.State.Find(id)!;
        Assert.Equal(ClipOrigin.Manual, clip.Origin);
        Assert.Equal(ReviewState.NotRequired, clip.Review);
        Assert.False(clip.IsAwaitingReview);
        Assert.Empty(editor.BlockingExportIssues());
    }

    // ---- 履歴（Undo/Redo） ----

    [Fact]
    public void Undoで承認済みに戻る()
    {
        var editor = EditorWithApprovedSuggestion();
        var id = ApprovedId(editor);
        Assert.True(editor.SetEndPts(id, 47000).Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(id)!.Review);

        var undo = editor.Undo();

        Assert.True(undo.Changed);
        Assert.Equal(EditNotificationCode.UndoApplied, undo.Notification.Code);
        Assert.Equal(ReviewState.Approved, editor.State.Find(id)!.Review);
        Assert.Equal(32000, editor.State.Find(id)!.EndPts);
        Assert.Empty(editor.BlockingExportIssues());

        var redo = editor.Redo();

        Assert.True(redo.Changed);
        Assert.Equal(ReviewState.Pending, editor.State.Find(id)!.Review);
        Assert.Equal(48000, editor.State.Find(id)!.EndPts);
    }

    [Fact]
    public void Undoで分割前の確認済みクリップに戻る()
    {
        var editor = EditorWithApprovedRange(48000);
        var id = ApprovedId(editor);
        Assert.True(editor.Split(30000).Changed);
        Assert.Equal(2, editor.State.Clips.Count);

        Assert.True(editor.Undo().Changed);

        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(id, clip.Id);
        Assert.Equal(ReviewState.Approved, clip.Review);
        Assert.Empty(editor.BlockingExportIssues());
    }

    [Fact]
    public void Undoで承認操作そのものを取り消せる()
    {
        var editor = CreateEditor();
        var added = editor.AddSuggestedClip(17000, 32000, Guid.NewGuid());
        var id = added.Notification.ClipId!.Value;
        Assert.True(editor.SetReview(id, ReviewState.Approved).Changed);
        Assert.Empty(editor.BlockingExportIssues());

        Assert.True(editor.Undo().Changed);

        Assert.Equal(ReviewState.Pending, editor.State.Find(id)!.Review);
        Assert.Single(editor.BlockingExportIssues());
    }

    // ---- AddSuggestedClip の規則（AddClip と同じ） ----

    [Fact]
    public void 提案クリップも安全境界へ吸着する()
    {
        var editor = CreateEditor();

        var result = editor.AddSuggestedClip(17000, 31000, Guid.NewGuid());

        Assert.True(result.Changed);
        var clip = Assert.Single(editor.State.Clips);
        Assert.Equal(16000, clip.StartPts);
        Assert.Equal(32000, clip.EndPts);
        Assert.Equal(17000, clip.RequestedInPts);
        Assert.Equal(31000, clip.RequestedOutPts);
    }

    [Theory]
    [InlineData(32000, 32000)]
    [InlineData(32000, 16000)]
    public void 提案クリップの空と逆転は拒否する(long startPts, long endPts)
    {
        var editor = CreateEditor();

        var result = editor.AddSuggestedClip(startPts, endPts, Guid.NewGuid());

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.RangeEmptyOrReversed, result.Notification.Code);
        Assert.Empty(editor.State.Clips);
    }

    [Fact]
    public void 完全に重複する提案クリップは拒否する()
    {
        var editor = EditorWithCompleteClip();                      // 手動 16000..32000
        editor.SetTarget(null);

        var result = editor.AddSuggestedClip(16000, 32000, Guid.NewGuid());

        Assert.False(result.Changed);
        Assert.Equal(EditNotificationCode.RangeFullyDuplicate, result.Notification.Code);
        Assert.Single(editor.State.Clips);
        Assert.Equal(ClipOrigin.Manual, editor.State.Clips[0].Origin);
    }

    // ---- 保存計画まで止まる ----

    [Fact]
    public void 未確認の提案クリップは保存計画に入らない()
    {
        var index = TestMedia.Small();
        var planner = new CutPlanner(index);
        var pending = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, index.Video.TimeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = Guid.NewGuid(),
            Review = ReviewState.Pending,
        };
        var clips = new ClipSet(new[] { pending }, pending.Id, 3);

        var plan = ExportPlanBuilder.Build(
            index,
            clips,
            "Replay.mp4",
            @"D:obsClips",
            Array.Empty<string>(),
            DateTimeOffset.UnixEpoch);

        Assert.Empty(plan.Clips);
        Assert.Equal(EditNotificationCode.SuggestionNotReviewed, Assert.Single(ExportableClipSelector.BlockingIssues(planner, clips)).Code);
    }

    [Fact]
    public void 承認済みの提案クリップは保存計画に入る()
    {
        var index = TestMedia.Small();
        var approved = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, index.Video.TimeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = Guid.NewGuid(),
            Review = ReviewState.Approved,
        };
        var clips = new ClipSet(new[] { approved }, approved.Id, 3);

        var plan = ExportPlanBuilder.Build(
            index,
            clips,
            "Replay.mp4",
            @"D:obsClips",
            Array.Empty<string>(),
            DateTimeOffset.UnixEpoch);

        var planned = Assert.Single(plan.Clips);
        Assert.Equal(approved.Id, planned.RangeId);
        Assert.Equal(16000, planned.VideoInPts);
        Assert.Equal(32000, planned.VideoOutPtsExclusive);
    }

    [Fact]
    public void 未確認の提案クリップが1件でもあれば他の完成クリップも計画に入れない()
    {
        var index = TestMedia.Small();
        var timeBase = index.Video.TimeBase;
        var manual = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var pending = new CutRange(Guid.NewGuid(), null, null, null, 48000, 64000, timeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = Guid.NewGuid(),
            Review = ReviewState.Pending,
        };
        var clips = new ClipSet(new[] { manual, pending }, null, 2);

        // 計画に載るのは承認済み（＝この場合は手動）の分だけ。保存そのものは UI が
        // BlockingExportIssues（非空）で止めるので、未確認が残ったまま「一部だけ保存」は起きない。
        var plan = ExportPlanBuilder.Build(
            index,
            clips,
            "Replay.mp4",
            @"D:obsClips",
            Array.Empty<string>(),
            DateTimeOffset.UnixEpoch);

        var planned = Assert.Single(plan.Clips);
        Assert.Equal(manual.Id, planned.RangeId);
        Assert.Single(ExportableClipSelector.BlockingIssues(new CutPlanner(index), clips));
    }

    // ---- Snapshot の往復と互換 ----

    [Fact]
    public void 提案クリップはスナップショットを往復しても由来と確認状態を保つ()
    {
        var suggestionId = Guid.NewGuid();
        var clip = new CutRange(Guid.NewGuid(), "提案1", 17000, 31000, 16000, 32000, TestMedia.VideoTimeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = suggestionId,
            Review = ReviewState.Pending,
        };

        var restored = ClipRangeSnapshot.From(clip).ToCutRange(TestMedia.VideoTimeBase);

        Assert.Equal(clip.Id, restored.Id);
        Assert.Equal(ClipOrigin.Suggested, restored.Origin);
        Assert.Equal(suggestionId, restored.SuggestionId);
        Assert.Equal(ReviewState.Pending, restored.Review);
        Assert.Equal(16000, restored.StartPts);
        Assert.Equal(32000, restored.EndPts);
    }

    [Theory]
    [InlineData(ReviewState.NotRequired)]
    [InlineData(ReviewState.Pending)]
    [InlineData(ReviewState.Approved)]
    public void 確認状態をすべて往復できる(ReviewState review)
    {
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, TestMedia.VideoTimeBase)
        {
            Origin = ClipOrigin.Suggested,
            SuggestionId = Guid.NewGuid(),
            Review = review,
        };

        var snapshot = ClipRangeSnapshot.From(clip);

        // 確認不要（既定値）は書き出さない。それ以外は列挙名で保存する。
        Assert.Equal(review == ReviewState.NotRequired ? null : review.ToString(), snapshot.Review);
        Assert.Equal(review, snapshot.ToCutRange(TestMedia.VideoTimeBase).Review);
    }

    [Fact]
    public void 旧セッションの範囲は手動で確認不要として読む()
    {
        // 由来と確認状態を持たない旧形式（schemaVersion 1）の JSON。
        var snapshot = System.Text.Json.JsonSerializer.Deserialize<ClipRangeSnapshot>(
            "{\"Id\":\"6f9619ff-8b86-d011-b42d-00cf4fc964ff\",\"Name\":null,\"RequestedInPts\":\"17000\",\"RequestedOutPts\":\"31000\",\"StartPts\":\"16000\",\"EndPts\":\"32000\"}",
            new System.Text.Json.JsonSerializerOptions { PropertyNameCaseInsensitive = false });

        Assert.NotNull(snapshot);
        Assert.Null(snapshot!.Origin);
        Assert.Null(snapshot.SuggestionId);
        Assert.Null(snapshot.Review);

        var clip = snapshot.ToCutRange(TestMedia.VideoTimeBase);

        Assert.Equal(ClipOrigin.Manual, clip.Origin);
        Assert.Null(clip.SuggestionId);
        Assert.Equal(ReviewState.NotRequired, clip.Review);
        Assert.Equal(16000, clip.StartPts);
        Assert.Equal(32000, clip.EndPts);
        Assert.False(clip.IsAwaitingReview);
    }

    [Fact]
    public void 手動クリップのスナップショットは由来と確認状態を書き出さない()
    {
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, TestMedia.VideoTimeBase);

        var snapshot = ClipRangeSnapshot.From(clip);

        Assert.Null(snapshot.Origin);
        Assert.Null(snapshot.SuggestionId);
        Assert.Null(snapshot.Review);
    }

    [Theory]
    [InlineData("Future", null, null)]
    [InlineData(null, "not-a-guid", "Future")]
    [InlineData("999", "999", "999")]
    [InlineData("", "", "")]
    public void 未知の由来と確認状態は既定値へフォールバックする(string? origin, string? suggestionId, string? review)
    {
        var snapshot = new ClipRangeSnapshot("6f9619ff-8b86-d011-b42d-00cf4fc964ff", null, null, null, "16000", "32000")
        {
            Origin = origin,
            SuggestionId = suggestionId,
            Review = review,
        };

        var clip = snapshot.ToCutRange(TestMedia.VideoTimeBase);

        Assert.Equal(ClipOrigin.Manual, clip.Origin);
        Assert.Null(clip.SuggestionId);
        Assert.Equal(ReviewState.NotRequired, clip.Review);
    }

    [Fact]
    public void 由来と確認状態の表記は列挙名で固定する()
    {
        // 保存形式を固定する（数値にすると並び替えで意味が変わる）。
        Assert.Equal("Suggested", ClipRangeSnapshot.FormatOrigin(ClipOrigin.Suggested));
        Assert.Null(ClipRangeSnapshot.FormatOrigin(ClipOrigin.Manual));
        Assert.Equal("Pending", ClipRangeSnapshot.FormatReview(ReviewState.Pending));
        Assert.Equal("Approved", ClipRangeSnapshot.FormatReview(ReviewState.Approved));
        Assert.Null(ClipRangeSnapshot.FormatReview(ReviewState.NotRequired));
        Assert.Equal(ClipOrigin.Suggested, ClipRangeSnapshot.ParseOrigin("Suggested"));
        Assert.Equal(ClipOrigin.Suggested, ClipRangeSnapshot.ParseOrigin("suggested"));
        Assert.Equal(ReviewState.Approved, ClipRangeSnapshot.ParseReview("Approved"));
        Assert.Equal(ReviewState.Pending, ClipRangeSnapshot.ParseReview("pending"));
    }

    // ---- ヘルパー ----

    private static ClipListEditor CreateEditor()
    {
        var index = TestMedia.Small();
        return new ClipListEditor(index, new CutPlanner(index));
    }

    /// <summary>I と O で手動の完成クリップを1つ作った状態（16000..32000）。</summary>
    private static ClipListEditor EditorWithCompleteClip()
    {
        var editor = CreateEditor();
        Assert.True(editor.ApplyIn(17000, Duration).Changed);
        Assert.True(editor.ApplyOut(31000, Duration).Changed);
        return editor;
    }

    /// <summary>承認済みの提案クリップ1件だけを持つ状態（16000..32000 / Approved）。</summary>
    private static ClipListEditor EditorWithApprovedSuggestion() => EditorWithApprovedRange(32000);

    /// <summary>承認済みの提案クリップ1件だけを持つ状態（16000..<paramref name="endPts"/> / Approved）。</summary>
    private static ClipListEditor EditorWithApprovedRange(long endPts)
    {
        var editor = CreateEditor();
        var added = editor.AddSuggestedClip(17000, endPts, Guid.NewGuid());
        Assert.True(added.Changed);
        var id = added.Notification.ClipId!.Value;
        Assert.True(editor.SetReview(id, ReviewState.Approved).Changed);
        Assert.Empty(editor.BlockingExportIssues());
        return editor;
    }

    private static Guid ApprovedId(ClipListEditor editor) => Assert.Single(editor.State.Clips).Id;
}
