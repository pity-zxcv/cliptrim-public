//! C# `SuggestionReviewGateTests` の移植。docs/auto-cut-learning-plan.md §6.1 の
//! Core 側の保存ゲート（不変条件 I2）。提案クリップは未確認のままでは保存対象に
//! ならず、境界を動かすと未確認へ戻る。

mod common;

use cliptrim_core::{
    ClipListEditor, ClipOrigin, ClipRangeSnapshot, ClipSet, CutPlanner, CutRange,
    EditNotificationCode, ExportPlanBuilder, ReviewState, Timestamp, selector,
};
use common::*;

const DURATION: i64 = FRAME_DURATION;

fn create_editor() -> ClipListEditor {
    ClipListEditor::new(CutPlanner::new(small()), None)
}

/// I と O で手動の完成クリップを1つ作った状態（16000..32000）。
fn editor_with_complete_clip() -> ClipListEditor {
    let mut editor = create_editor();
    assert!(editor.apply_in(17000, DURATION, false).changed);
    assert!(editor.apply_out(31000, DURATION, false).changed);
    editor
}

/// 承認済みの提案クリップ1件だけを持つ状態（16000..end_pts / Approved）。
fn editor_with_approved_range(end_pts: i64) -> ClipListEditor {
    let mut editor = create_editor();
    let added = editor.add_suggested_clip(17000, end_pts, uuid::Uuid::new_v4());
    assert!(added.changed);
    let id = added.notification.clip_id.unwrap();
    assert!(editor.set_review(id, ReviewState::Approved).changed);
    assert!(editor.blocking_export_issues().is_empty());
    editor
}

fn editor_with_approved_suggestion() -> ClipListEditor {
    editor_with_approved_range(32000)
}

fn approved_id(editor: &ClipListEditor) -> uuid::Uuid {
    assert_eq!(1, editor.state().clips.len());
    editor.state().clips[0].id
}

// ---- 未確認のゲート ----

#[test]
fn 提案クリップを追加すると由来と提案idと未確認を持つ() {
    let mut editor = create_editor();
    let suggestion_id = uuid::Uuid::new_v4();

    let result = editor.add_suggested_clip(17000, 32000, suggestion_id);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipCreated, result.notification.code);
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(Some(clip.id), editor.state().target_clip_id);
    assert_eq!(ClipOrigin::Suggested, clip.origin);
    assert_eq!(Some(suggestion_id), clip.suggestion_id);
    assert_eq!(ReviewState::Pending, clip.review);
    assert!(clip.is_awaiting_review());
    assert_eq!(Some(16000), clip.start_pts);
    assert_eq!(Some(32000), clip.end_pts);
}

#[test]
fn 未確認の提案クリップが1件でもあれば保存を止める() {
    let mut editor = editor_with_approved_suggestion();
    editor.set_target(None); // 対象が完成済みのままだと I/O ではなく対象の変更になる

    let result = editor.add_suggested_clip(48000, 64000, uuid::Uuid::new_v4());
    assert!(result.changed);

    let issues = editor.blocking_export_issues();

    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::SuggestionNotReviewed, issues[0].code);
    assert_eq!(result.notification.clip_id, issues[0].clip_id);
    assert!(
        issues[0]
            .detail
            .as_deref()
            .is_some_and(|d| !d.trim().is_empty())
    );
}

#[test]
fn 未確認の提案クリップは保存対象に含まれない() {
    let mut editor = create_editor();
    editor.add_suggested_clip(17000, 32000, uuid::Uuid::new_v4());

    assert!(editor.exportable_clips().is_empty());
    assert!(selector::select(editor.planner(), editor.state()).is_empty());
}

#[test]
fn 承認すると保存できるようになる() {
    let mut editor = create_editor();
    let added = editor.add_suggested_clip(17000, 32000, uuid::Uuid::new_v4());

    let approved = editor.set_review(added.notification.clip_id.unwrap(), ReviewState::Approved);

    assert!(approved.changed);
    assert!(editor.blocking_export_issues().is_empty());
    let clips = editor.exportable_clips();
    assert_eq!(1, clips.len());
    assert_eq!(ReviewState::Approved, clips[0].review);
    assert_eq!(ClipOrigin::Suggested, clips[0].origin);
}

#[test]
fn 同じ確認状態を設定しても履歴を増やさない() {
    let mut editor = create_editor();
    let added = editor.add_suggested_clip(17000, 32000, uuid::Uuid::new_v4());
    let id = added.notification.clip_id.unwrap();
    assert!(editor.set_review(id, ReviewState::Approved).changed);

    let unchanged = editor.set_review(id, ReviewState::Approved);

    assert!(!unchanged.changed);
    assert_eq!(
        ReviewState::Approved,
        editor.state().find(id).unwrap().review
    );
}

#[test]
fn 存在しないクリップの確認状態は変えない() {
    let mut editor = editor_with_approved_suggestion();

    let result = editor.set_review(uuid::Uuid::new_v4(), ReviewState::Pending);

    assert!(!result.changed);
    assert!(editor.blocking_export_issues().is_empty());
}

#[test]
fn 手動クリップは確認不要のまま保存できる() {
    let editor = editor_with_complete_clip();
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];

    assert_eq!(ClipOrigin::Manual, clip.origin);
    assert_eq!(ReviewState::NotRequired, clip.review);
    assert!(!clip.is_awaiting_review());
    assert!(editor.blocking_export_issues().is_empty());
    assert_eq!(1, editor.exportable_clips().len());
}

#[test]
fn 未完成の提案クリップは未完成として扱い確認の指摘を出さない() {
    let mut editor = create_editor();
    let mut clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        None,
        editor.planner().video_time_base(),
    );
    clip.origin = ClipOrigin::Suggested;
    clip.suggestion_id = Some(uuid::Uuid::new_v4());
    clip.review = ReviewState::Pending;
    editor.load(ClipSet::new(vec![clip], None, 1));

    // 未完成は「除外してよい」ものとして扱う（保存前検査の既存規則）。
    assert!(editor.blocking_export_issues().is_empty());
    assert_eq!(1, editor.validate_before_export().len());
    assert!(editor.exportable_clips().is_empty());
}

#[test]
fn 提案クリップと手動クリップが混ざっても未確認の分だけで保存を止める() {
    let mut editor = editor_with_complete_clip(); // 手動 16000..32000
    editor.set_target(None);
    assert!(
        editor
            .add_suggested_clip(48000, 64000, uuid::Uuid::new_v4())
            .changed
    );

    assert_eq!(1, editor.exportable_clips().len()); // 手動の1件だけが対象
    let issues = editor.blocking_export_issues();
    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::SuggestionNotReviewed, issues[0].code);
}

#[test]
fn 未確認の提案クリップは重複判定の先勝ちを奪わない() {
    // 承認済み（手動）と同じ範囲を持つ未確認の提案があっても、保存できる側は外さない。
    let index = small();
    let planner = CutPlanner::new(index.clone());
    let time_base = index.video().time_base();
    let manual = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let mut pending = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    pending.origin = ClipOrigin::Suggested;
    pending.suggestion_id = Some(uuid::Uuid::new_v4());
    pending.review = ReviewState::Pending;
    let manual_id = manual.id;
    let pending_id = pending.id;

    // 並び順は「開始が同じなら終了の小さい順」なので、どちらが先でも保存対象は手動の1件。
    let clips = ClipSet::new(vec![pending, manual], None, 1);

    let selected = selector::select(&planner, &clips);
    assert_eq!(1, selected.len());
    assert_eq!(manual_id, selected[0].id);
    let issues = selector::blocking_issues(&planner, &clips);
    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::SuggestionNotReviewed, issues[0].code);
    assert_eq!(Some(pending_id), issues[0].clip_id);
}

// ---- 境界が変わったら未確認へ戻る ----

#[test]
fn 提案クリップの確認状態が欠落や未知値でも保存させない() {
    let planner = CutPlanner::new(small());
    for review in [None, Some("NotRequired"), Some("Future")] {
        let clip = CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(16000),
            Some(32000),
            video_time_base(),
        );
        let mut snapshot = ClipRangeSnapshot::from_cut_range(&clip);
        snapshot.origin = Some("Suggested".to_string());
        snapshot.review = review.map(str::to_string);
        let restored = snapshot.to_cut_range(video_time_base());
        assert_eq!(ClipOrigin::Suggested, restored.origin);
        assert!(
            restored.is_awaiting_review(),
            "review={review:?} must stay awaiting review"
        );
        let clips = ClipSet::new(vec![restored], None, 1);
        assert!(selector::select(&planner, &clips).is_empty());
        let issues = selector::blocking_issues(&planner, &clips);
        assert_eq!(1, issues.len(), "review={review:?}");
        assert_eq!(EditNotificationCode::SuggestionNotReviewed, issues[0].code);
        let editor = ClipListEditor::new(planner.clone(), Some(clips));
        assert!(editor.exportable_clips().is_empty());
        assert!(
            editor
                .blocking_export_issues()
                .iter()
                .any(|issue| { issue.code == EditNotificationCode::SuggestionNotReviewed })
        );
        assert!(
            editor
                .validate_before_export()
                .iter()
                .any(|issue| { issue.code == EditNotificationCode::SuggestionNotReviewed })
        );
    }
}

#[test]
fn 開始を変えると未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion();
    let id = approved_id(&editor);

    let result = editor.set_start_pts(id, 8000);

    assert!(result.changed);
    assert_eq!(Some(0), editor.state().find(id).unwrap().start_pts); // 希望 8000 は手前の安全境界 0 へ吸着する

    assert_eq!(
        ReviewState::Pending,
        editor.state().find(id).unwrap().review
    );
    assert_eq!(
        ClipOrigin::Suggested,
        editor.state().find(id).unwrap().origin
    );
    assert_eq!(1, editor.blocking_export_issues().len());
}

#[test]
fn 終了を変えると未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion();

    let result = editor.set_end_pts(approved_id(&editor), 47000);

    assert!(result.changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(approved_id(&editor)).unwrap().review
    );
}

#[test]
fn 開始ハンドルを1つ動かすと未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion();

    let result = editor.move_start_boundary(approved_id(&editor), -1);

    assert!(result.changed);
    assert_eq!(
        Some(0),
        editor.state().find(approved_id(&editor)).unwrap().start_pts
    );
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(approved_id(&editor)).unwrap().review
    );
}

#[test]
fn 終了ハンドルを1つ動かすと未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion();

    let result = editor.move_end_boundary(approved_id(&editor), 1);

    assert!(result.changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(approved_id(&editor)).unwrap().review
    );
}

#[test]
fn クリップを移動すると未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion();

    let result = editor.set_clip_position(approved_id(&editor), 32000);

    assert!(result.changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(approved_id(&editor)).unwrap().review
    );
}

#[test]
fn iで開始を変えると未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion(); // 追加したクリップがそのまま対象になっている

    let result = editor.apply_in(15000, DURATION, false);

    assert!(result.changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(approved_id(&editor)).unwrap().review
    );
}

#[test]
fn oで終了を変えると未確認へ戻る() {
    let mut editor = editor_with_approved_suggestion();

    let result = editor.apply_out(46000, DURATION, false);

    assert!(result.changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(approved_id(&editor)).unwrap().review
    );
}

#[test]
fn 分割すると前半と後半の両方が未確認へ戻る() {
    let mut editor = editor_with_approved_range(48000);
    let _id = approved_id(&editor);

    let result = editor.split(30000); // 直近の安全境界 32000 で分割する

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipSplit, result.notification.code);
    assert_eq!(2, editor.state().clips.len());
    for clip in &editor.state().clips {
        assert_eq!(ReviewState::Pending, clip.review);
        assert_eq!(ClipOrigin::Suggested, clip.origin);
    }
    assert_eq!(2, editor.blocking_export_issues().len());
}

#[test]
fn 範囲が変わらない操作では確認済みのまま() {
    let mut editor = editor_with_approved_suggestion();
    let id = approved_id(&editor);

    // 名前の変更と対象の切り替えは保存される範囲を変えない。
    assert!(editor.rename(id, Some("提案A")).changed);
    assert!(editor.set_target(None).changed);
    assert!(editor.rename(id, Some("提案B")).changed);

    assert_eq!(
        ReviewState::Approved,
        editor.state().find(id).unwrap().review
    );
    assert!(editor.blocking_export_issues().is_empty());
}

#[test]
fn 手動クリップは境界を動かしても確認状態が変わらない() {
    let mut editor = editor_with_complete_clip();
    let id = editor.state().clips[0].id;

    assert!(editor.set_start_pts(id, 8000).changed);
    assert!(editor.set_end_pts(id, 48000).changed);
    assert!(editor.move_start_boundary(id, 1).changed);
    assert!(editor.move_end_boundary(id, -1).changed);

    let clip = editor.state().find(id).unwrap();
    assert_eq!(ClipOrigin::Manual, clip.origin);
    assert_eq!(ReviewState::NotRequired, clip.review);
    assert!(!clip.is_awaiting_review());
    assert!(editor.blocking_export_issues().is_empty());
}

// ---- 履歴（Undo/Redo） ----

#[test]
fn undoで承認済みに戻る() {
    let mut editor = editor_with_approved_suggestion();
    let id = approved_id(&editor);
    assert!(editor.set_end_pts(id, 47000).changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(id).unwrap().review
    );

    let undo = editor.undo();

    assert!(undo.changed);
    assert_eq!(EditNotificationCode::UndoApplied, undo.notification.code);
    assert_eq!(
        ReviewState::Approved,
        editor.state().find(id).unwrap().review
    );
    assert_eq!(Some(32000), editor.state().find(id).unwrap().end_pts);
    assert!(editor.blocking_export_issues().is_empty());

    let redo = editor.redo();

    assert!(redo.changed);
    assert_eq!(
        ReviewState::Pending,
        editor.state().find(id).unwrap().review
    );
    assert_eq!(Some(48000), editor.state().find(id).unwrap().end_pts);
}

#[test]
fn undoで分割前の確認済みクリップに戻る() {
    let mut editor = editor_with_approved_range(48000);
    let id = approved_id(&editor);
    assert!(editor.split(30000).changed);
    assert_eq!(2, editor.state().clips.len());

    assert!(editor.undo().changed);

    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(id, clip.id);
    assert_eq!(ReviewState::Approved, clip.review);
    assert!(editor.blocking_export_issues().is_empty());
}

#[test]
fn undoで承認操作そのものを取り消せる() {
    let mut editor = create_editor();
    let added = editor.add_suggested_clip(17000, 32000, uuid::Uuid::new_v4());
    let id = added.notification.clip_id.unwrap();
    assert!(editor.set_review(id, ReviewState::Approved).changed);
    assert!(editor.blocking_export_issues().is_empty());

    assert!(editor.undo().changed);

    assert_eq!(
        ReviewState::Pending,
        editor.state().find(id).unwrap().review
    );
    assert_eq!(1, editor.blocking_export_issues().len());
}

// ---- AddSuggestedClip の規則（AddClip と同じ） ----

#[test]
fn 提案クリップも安全境界へ吸着する() {
    let mut editor = create_editor();

    let result = editor.add_suggested_clip(17000, 31000, uuid::Uuid::new_v4());

    assert!(result.changed);
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(Some(16000), clip.start_pts);
    assert_eq!(Some(32000), clip.end_pts);
    assert_eq!(Some(17000), clip.requested_in_pts);
    assert_eq!(Some(31000), clip.requested_out_pts);
}

#[test]
fn 提案クリップの空と逆転は拒否する() {
    for (start_pts, end_pts) in [(32000i64, 32000i64), (32000, 16000)] {
        let mut editor = create_editor();

        let result = editor.add_suggested_clip(start_pts, end_pts, uuid::Uuid::new_v4());

        assert!(!result.changed);
        assert_eq!(
            EditNotificationCode::RangeEmptyOrReversed,
            result.notification.code
        );
        assert!(editor.state().clips.is_empty());
    }
}

#[test]
fn 完全に重複する提案クリップは拒否する() {
    let mut editor = editor_with_complete_clip(); // 手動 16000..32000
    editor.set_target(None);

    let result = editor.add_suggested_clip(16000, 32000, uuid::Uuid::new_v4());

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::RangeFullyDuplicate,
        result.notification.code
    );
    assert_eq!(1, editor.state().clips.len());
    assert_eq!(ClipOrigin::Manual, editor.state().clips[0].origin);
}

// ---- 保存計画まで止まる ----

#[test]
fn 未確認の提案クリップは保存計画に入らない() {
    let index = small();
    let planner = CutPlanner::new(index.clone());
    let mut pending = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        index.video().time_base(),
    );
    pending.origin = ClipOrigin::Suggested;
    pending.suggestion_id = Some(uuid::Uuid::new_v4());
    pending.review = ReviewState::Pending;
    let pending_id = pending.id;
    let clips = ClipSet::new(vec![pending], Some(pending_id), 3);

    let plan = ExportPlanBuilder::build(
        index,
        &clips,
        "Replay.mp4",
        r"D:\obs\Clips",
        &[],
        Some(Timestamp::from_utc_ticks(Timestamp::UNIX_EPOCH_TICKS)),
        None,
    );

    assert!(plan.clips.is_empty());
    let issues = selector::blocking_issues(&planner, &clips);
    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::SuggestionNotReviewed, issues[0].code);
}

#[test]
fn 承認済みの提案クリップは保存計画に入る() {
    let index = small();
    let mut approved = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        index.video().time_base(),
    );
    approved.origin = ClipOrigin::Suggested;
    approved.suggestion_id = Some(uuid::Uuid::new_v4());
    approved.review = ReviewState::Approved;
    let approved_id = approved.id;
    let clips = ClipSet::new(vec![approved], Some(approved_id), 3);

    let plan = ExportPlanBuilder::build(
        index,
        &clips,
        "Replay.mp4",
        r"D:\obs\Clips",
        &[],
        Some(Timestamp::from_utc_ticks(Timestamp::UNIX_EPOCH_TICKS)),
        None,
    );

    assert_eq!(1, plan.clips.len());
    assert_eq!(approved_id, plan.clips[0].range_id);
    assert_eq!(16000, plan.clips[0].video_in_pts);
    assert_eq!(32000, plan.clips[0].video_out_pts_exclusive);
}

#[test]
fn 未確認の提案クリップが1件でもあれば他の完成クリップも計画に入れない() {
    let index = small();
    let time_base = index.video().time_base();
    let manual = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let mut pending = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(48000),
        Some(64000),
        time_base,
    );
    pending.origin = ClipOrigin::Suggested;
    pending.suggestion_id = Some(uuid::Uuid::new_v4());
    pending.review = ReviewState::Pending;
    let manual_id = manual.id;
    let clips = ClipSet::new(vec![manual, pending], None, 2);

    // 計画に載るのは承認済み（＝この場合は手動）の分だけ。保存そのものは UI が
    // BlockingExportIssues（非空）で止めるので、未確認が残ったまま「一部だけ保存」は起きない。
    let plan = ExportPlanBuilder::build(
        index.clone(),
        &clips,
        "Replay.mp4",
        r"D:\obs\Clips",
        &[],
        Some(Timestamp::from_utc_ticks(Timestamp::UNIX_EPOCH_TICKS)),
        None,
    );

    assert_eq!(1, plan.clips.len());
    assert_eq!(manual_id, plan.clips[0].range_id);
    let issues = selector::blocking_issues(&CutPlanner::new(index), &clips);
    assert_eq!(1, issues.len());
}

// ---- Snapshot の往復と互換 ----

#[test]
fn 提案クリップはスナップショットを往復しても由来と確認状態を保つ() {
    let suggestion_id = uuid::Uuid::new_v4();
    let mut clip = CutRange::new(
        uuid::Uuid::new_v4(),
        Some("提案1".to_string()),
        Some(17000),
        Some(31000),
        Some(16000),
        Some(32000),
        video_time_base(),
    );
    clip.origin = ClipOrigin::Suggested;
    clip.suggestion_id = Some(suggestion_id);
    clip.review = ReviewState::Pending;

    let restored = ClipRangeSnapshot::from_cut_range(&clip).to_cut_range(video_time_base());

    assert_eq!(clip.id, restored.id);
    assert_eq!(ClipOrigin::Suggested, restored.origin);
    assert_eq!(Some(suggestion_id), restored.suggestion_id);
    assert_eq!(ReviewState::Pending, restored.review);
    assert_eq!(Some(16000), restored.start_pts);
    assert_eq!(Some(32000), restored.end_pts);
}

#[test]
fn 確認状態をすべて往復できる() {
    for review in [
        ReviewState::NotRequired,
        ReviewState::Pending,
        ReviewState::Approved,
    ] {
        let mut clip = CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(16000),
            Some(32000),
            video_time_base(),
        );
        clip.origin = ClipOrigin::Suggested;
        clip.suggestion_id = Some(uuid::Uuid::new_v4());
        clip.review = review;

        let snapshot = ClipRangeSnapshot::from_cut_range(&clip);

        // 確認不要（既定値）は書き出さない。それ以外は列挙名で保存する。
        let expected = match review {
            ReviewState::NotRequired => None,
            ReviewState::Pending => Some("Pending".to_string()),
            ReviewState::Approved => Some("Approved".to_string()),
        };
        assert_eq!(expected, snapshot.review);
        assert_eq!(review, snapshot.to_cut_range(video_time_base()).review);
    }
}

#[test]
fn 旧セッションの範囲は手動で確認不要として読む() {
    // 由来と確認状態を持たない旧形式（schemaVersion 1）の JSON。
    let snapshot: ClipRangeSnapshot = serde_json::from_str(
        "{\"Id\":\"6f9619ff-8b86-d011-b42d-00cf4fc964ff\",\"Name\":null,\"RequestedInPts\":\"17000\",\"RequestedOutPts\":\"31000\",\"StartPts\":\"16000\",\"EndPts\":\"32000\"}",
    )
    .unwrap();

    assert_eq!(None, snapshot.origin);
    assert_eq!(None, snapshot.suggestion_id);
    assert_eq!(None, snapshot.review);

    let clip = snapshot.to_cut_range(video_time_base());

    assert_eq!(ClipOrigin::Manual, clip.origin);
    assert_eq!(None, clip.suggestion_id);
    assert_eq!(ReviewState::NotRequired, clip.review);
    assert_eq!(Some(16000), clip.start_pts);
    assert_eq!(Some(32000), clip.end_pts);
    assert!(!clip.is_awaiting_review());
}

#[test]
fn 手動クリップのスナップショットは由来と確認状態を書き出さない() {
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        video_time_base(),
    );

    let snapshot = ClipRangeSnapshot::from_cut_range(&clip);

    assert_eq!(None, snapshot.origin);
    assert_eq!(None, snapshot.suggestion_id);
    assert_eq!(None, snapshot.review);
}

#[test]
fn 未知の由来と確認状態は既定値へフォールバックする() {
    for (origin, suggestion_id, review) in [
        (Some("Future"), None, None),
        (None, Some("not-a-guid"), Some("Future")),
        (Some("999"), Some("999"), Some("999")),
        (Some(""), Some(""), Some("")),
    ] {
        let snapshot = ClipRangeSnapshot {
            id: "6f9619ff-8b86-d011-b42d-00cf4fc964ff".to_string(),
            name: None,
            requested_in_pts: None,
            requested_out_pts: None,
            start_pts: Some("16000".to_string()),
            end_pts: Some("32000".to_string()),
            origin: origin.map(str::to_string),
            suggestion_id: suggestion_id.map(str::to_string),
            review: review.map(str::to_string),
        };

        let clip = snapshot.to_cut_range(video_time_base());

        assert_eq!(ClipOrigin::Manual, clip.origin);
        assert_eq!(None, clip.suggestion_id);
        assert_eq!(ReviewState::NotRequired, clip.review);
    }
}

#[test]
fn 由来と確認状態の表記は列挙名で固定する() {
    // 保存形式を固定する（数値にすると並び替えで意味が変わる）。
    assert_eq!(
        Some("Suggested".to_string()),
        ClipRangeSnapshot::format_origin(ClipOrigin::Suggested)
    );
    assert_eq!(None, ClipRangeSnapshot::format_origin(ClipOrigin::Manual));
    assert_eq!(
        Some("Pending".to_string()),
        ClipRangeSnapshot::format_review(ReviewState::Pending)
    );
    assert_eq!(
        Some("Approved".to_string()),
        ClipRangeSnapshot::format_review(ReviewState::Approved)
    );
    assert_eq!(
        None,
        ClipRangeSnapshot::format_review(ReviewState::NotRequired)
    );
    assert_eq!(
        ClipOrigin::Suggested,
        ClipRangeSnapshot::parse_origin(Some("Suggested"))
    );
    assert_eq!(
        ClipOrigin::Suggested,
        ClipRangeSnapshot::parse_origin(Some("suggested"))
    );
    assert_eq!(
        ReviewState::Approved,
        ClipRangeSnapshot::parse_review(Some("Approved"))
    );
    assert_eq!(
        ReviewState::Pending,
        ClipRangeSnapshot::parse_review(Some("pending"))
    );
}
