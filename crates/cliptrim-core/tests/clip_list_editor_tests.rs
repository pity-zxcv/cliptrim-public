//! C# `ClipListEditorTests` の移植。ui-spec §4.1 の I/O の表4行、§4.3 の◀▶、
//! §4.5 の分割・削除・名前変更・未完成・重複・Undo100。

mod common;

use cliptrim_core::{
    ClipListEditor, ClipSet, CutPlanner, CutRange, EditNotificationCode, UNDO_LIMIT,
};
use common::*;

const DURATION: i64 = FRAME_DURATION;

fn create_editor() -> ClipListEditor {
    ClipListEditor::new(CutPlanner::new(small()), None)
}

/// I と O で完成クリップを1つ作った状態。[SnapStart(in), SnapEnd(out)) になる。
fn editor_with_complete_clip(in_display_pts: i64, out_display_pts: i64) -> ClipListEditor {
    let mut editor = create_editor();
    assert!(editor.apply_in(in_display_pts, DURATION, false).changed);
    assert!(editor.apply_out(out_display_pts, DURATION, false).changed);
    editor
}

fn clip_id(editor: &ClipListEditor, index: usize) -> uuid::Uuid {
    editor.state().clips[index].id
}

fn find(editor: &ClipListEditor, id: uuid::Uuid) -> &CutRange {
    editor.state().find(id).unwrap()
}

// ---- ui-spec §4.1 の表4行 ----

#[test]
fn 行1_対象が新規ならiで開始だけのクリップを作り対象にする() {
    let mut editor = create_editor();

    let result = editor.apply_in(33000, DURATION, false);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipCreated, result.notification.code);
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(Some(32000), clip.start_pts);
    assert_eq!(None, clip.end_pts);
    assert_eq!(Some(33000), clip.requested_in_pts);
    assert_eq!(Some(clip.id), editor.state().target_clip_id);
    assert!(!clip.is_complete());
}

#[test]
fn 行1_対象が新規ならoで終了だけのクリップを作り対象にする() {
    let mut editor = create_editor();

    let result = editor.apply_out(33000, DURATION, false);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipCreated, result.notification.code);
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(None, clip.start_pts);
    assert_eq!(Some(48000), clip.end_pts);
    assert_eq!(Some(33000), clip.requested_out_pts);
    assert_eq!(Some(clip.id), editor.state().target_clip_id);
}

#[test]
fn 行2_終了より前ならiは対象の開始を変更する() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.apply_in(17000, DURATION, false); // 終了64000より前

    assert!(result.changed);
    assert_eq!(EditNotificationCode::StartChanged, result.notification.code);
    let clip = find(&editor, id);
    assert_eq!(Some(16000), clip.start_pts);
    assert_eq!(Some(64000), clip.end_pts);
    assert_eq!(Some(17000), clip.requested_in_pts);
    assert_eq!(Some(17000 - 16000), clip.start_padding_ticks()); // 希望より前へ伸びた余白
}

#[test]
fn 行2_終了より前で開始より後ならoは対象の終了を変更する() {
    let mut editor = create_editor();
    editor.apply_in(33000, DURATION, false); // [32000, 未設定)
    editor.apply_out(80000, DURATION, false); // [32000, 83200) 映像終端まで
    let id = clip_id(&editor, 0);
    assert_eq!(Some(83200), find(&editor, id).end_pts);

    let result = editor.apply_out(50000, DURATION, false); // 終了83200より前・開始より後

    assert!(result.changed);
    assert_eq!(EditNotificationCode::EndChanged, result.notification.code);
    assert_eq!(Some(64000), find(&editor, id).end_pts);
}

#[test]
fn 行3_終了以降でiを押すと新しいクリップを作り対象を移す() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let first = editor.state().clips[0].clone();

    let result = editor.apply_in(64000, DURATION, false); // 終了ちょうど

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipCreated, result.notification.code);
    assert_eq!(2, editor.state().clips.len());
    let created = editor
        .state()
        .clips
        .iter()
        .find(|c| c.id != first.id)
        .unwrap();
    assert_eq!(Some(64000), created.start_pts);
    assert_eq!(None, created.end_pts);
    assert_eq!(Some(created.id), editor.state().target_clip_id);
    assert_eq!(Some(64000), find(&editor, first.id).end_pts); // 元のクリップは変わらない
}

#[test]
fn 行3_終了以降でoを押すと対象の終了を延長する() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.apply_out(70000, DURATION, false);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::EndChanged, result.notification.code);
    assert_eq!(Some(80000), find(&editor, id).end_pts);
    assert_eq!(1, editor.state().clips.len());
}

#[test]
fn 行4_開始以前ならiは開始を変更する() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.apply_in(10000, DURATION, false);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::StartChanged, result.notification.code);
    assert_eq!(Some(0), find(&editor, id).start_pts);
    assert_eq!(Some(64000), find(&editor, id).end_pts);
}

#[test]
fn 行4_開始以前ならoは変更せず通知する() {
    for display_pts in [10000i64, 32000] {
        // 開始より前 / 開始ちょうど
        let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
        let id = clip_id(&editor, 0);

        let result = editor.apply_out(display_pts, DURATION, false);

        assert!(!result.changed);
        assert_eq!(
            EditNotificationCode::OutBeforeStartRejected,
            result.notification.code
        );
        assert_eq!(Some(64000), find(&editor, id).end_pts);
        assert_eq!(1, editor.state().clips.len());
    }
}

// ---- 吸着の境界条件 ----

#[test]
fn クリップ中央のドラッグは長さを保って開始位置を動かす() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);

    let result = editor.set_clip_position(id, 49000);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipMoved, result.notification.code);
    let clip = find(&editor, id);
    assert_eq!(Some(48000), clip.start_pts);
    assert_eq!(Some(80000), clip.end_pts);
    assert_eq!(32000, clip.end_pts.unwrap() - clip.start_pts.unwrap());
}

#[test]
fn クリップ移動は映像終端を越えない() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);

    let result = editor.set_clip_position(id, i64::MAX);

    assert!(result.changed);
    let clip = find(&editor, id);
    assert!(clip.start_pts.unwrap() >= 0);
    assert!(clip.end_pts.unwrap() <= editor.planner().video_end_pts());
    assert_eq!(32000, clip.end_pts.unwrap() - clip.start_pts.unwrap());
}

#[test]
fn ちょうど安全境界の位置でiを押すとその境界のままになる() {
    let mut editor = create_editor();

    editor.apply_in(16000, DURATION, false);

    assert_eq!(Some(16000), editor.state().clips[0].start_pts);
    assert_eq!(Some(16000), editor.state().clips[0].requested_in_pts);
}

#[test]
fn 終了が境界ちょうどに一致する場合はその境界を使う() {
    let mut editor = create_editor();
    editor.apply_in(0, DURATION, false);

    editor.apply_out(15936, DURATION, false); // 15936 + 64 = 16000

    assert_eq!(Some(16000), editor.state().clips[0].end_pts);
}

#[test]
fn 最終フレームの終了は映像終端になる() {
    let mut editor = create_editor();
    editor.apply_in(0, DURATION, false);

    editor.apply_out(83136, DURATION, false); // 最終フレーム 83200-64

    let clip = &editor.state().clips[0];
    assert_eq!(Some(83200), clip.end_pts);
    assert_eq!(Some(editor.planner().video_end_pts()), clip.end_pts);
}

// ---- キーリピート ----

#[test]
fn キーリピートでは新しいクリップを作らない() {
    let mut editor = create_editor();

    let first = editor.apply_in(33000, DURATION, true);

    assert!(!first.changed);
    assert_eq!(
        EditNotificationCode::KeyRepeatSuppressed,
        first.notification.code
    );
    assert!(editor.state().clips.is_empty());
}

#[test]
fn 行3でiを押し続けても新規クリップは1個だけ() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)

    assert!(editor.apply_in(70000, DURATION, false).changed);
    assert_eq!(2, editor.state().clips.len());

    let repeated = editor.apply_in(70000, DURATION, true);
    assert!(!repeated.changed);
    assert_eq!(2, editor.state().clips.len());

    assert!(!editor.apply_in(70000, DURATION, true).changed);
    assert_eq!(2, editor.state().clips.len());
}

#[test]
fn 行1でoを押し続けても新規クリップは1個だけ() {
    let mut editor = create_editor();

    assert!(editor.apply_out(33000, DURATION, false).changed);
    assert_eq!(1, editor.state().clips.len());

    assert!(!editor.apply_out(33000, DURATION, true).changed);
    assert_eq!(1, editor.state().clips.len());
}

// ---- 重複 ----

#[test]
fn 完全重複になる確定は拒否する() {
    let mut editor = editor_with_complete_clip(33000, 63000); // A[32000, 64000)
    let first = editor.state().clips[0].clone();
    editor.set_target(None);

    editor.apply_in(33000, DURATION, false); // B[32000, 未設定)
    let duplicate = editor.apply_out(63936, DURATION, false); // B → [32000, 64000)

    assert!(!duplicate.changed);
    assert_eq!(
        EditNotificationCode::RangeFullyDuplicate,
        duplicate.notification.code
    );
    assert_eq!(2, editor.state().clips.len());
    let second = editor
        .state()
        .clips
        .iter()
        .find(|c| c.id != first.id)
        .unwrap();
    assert_eq!(None, second.end_pts);
    assert_eq!(Some(64000), find(&editor, first.id).end_pts);
}

#[test]
fn 部分重複は許可し重なりとして残る() {
    let mut editor = editor_with_complete_clip(33000, 63000); // A[32000, 64000)
    editor.set_target(None);

    editor.apply_in(17000, DURATION, false); // B[16000, 未設定)
    let result = editor.apply_out(47000, DURATION, false); // B → [16000, 48000)

    assert!(result.changed);
    assert_eq!(2, editor.state().clips.len());
    let clips = &editor.state().clips;
    assert!(clips[0].overlaps(&clips[1]));
}

// ---- 分割 ----

#[test]
fn 分割は現在位置の直近の境界で2つに分ける() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.split(47000); // 直近の境界は 48000

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipSplit, result.notification.code);
    assert_eq!(2, editor.state().clips.len());
    let mut halves: Vec<_> = editor.state().clips.clone();
    halves.sort_by_key(|c| c.start_pts.unwrap());
    assert_eq!(Some(32000), halves[0].start_pts);
    assert_eq!(Some(48000), halves[0].end_pts);
    assert_eq!(Some(48000), halves[1].start_pts);
    assert_eq!(Some(64000), halves[1].end_pts);
    assert_eq!(Some(id), editor.state().target_clip_id); // 対象は前半のまま
}

#[test]
fn 端と一致する分割は行わない() {
    for display_pts in [32000i64, 31000, 63000, 70000] {
        // 開始と一致 / 開始より前（境界0が対象外）/ 終了と一致 / 終了より後
        let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)

        let result = editor.split(display_pts);

        assert!(!result.changed, "displayPts={display_pts}");
        assert_eq!(
            EditNotificationCode::SplitAtEdgeIgnored,
            result.notification.code
        );
        assert_eq!(1, editor.state().clips.len());
    }
}

#[test]
fn 分割した後半が既存と完全重複になる場合は分割しない() {
    let mut editor = create_editor();
    let time_base = editor.planner().video_time_base();
    let wide = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        Some(80000),
        time_base,
    ); // 分割対象
    let existing = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(64000),
        Some(80000),
        time_base,
    );
    let wide_id = wide.id;
    editor.load(ClipSet::new(vec![wide, existing], Some(wide_id), 1));

    let result = editor.split(64000); // 後半が [64000, 80000) で既存と同一になる

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::RangeFullyDuplicate,
        result.notification.code
    );
    assert_eq!(2, editor.state().clips.len());
    assert_eq!(Some(32000), find(&editor, wide_id).start_pts);
    assert_eq!(Some(80000), find(&editor, wide_id).end_pts);
}

#[test]
fn 対象が無いときの分割は何もしない() {
    let mut editor = create_editor();

    let result = editor.split(33000);

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::NoTargetChanged,
        result.notification.code
    );
}

// ---- 名前変更・削除 ----

#[test]
fn 名前を変更できる() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);

    let result = editor.rename(id, Some("  シーンA  "));

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipRenamed, result.notification.code);
    assert_eq!(Some("シーンA".to_string()), find(&editor, id).name);
    assert_eq!("シーンA", find(&editor, id).display_name());
}

#[test]
fn 空の名前は名前なしに戻す() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);
    editor.rename(id, Some("シーンA"));

    editor.rename(id, Some("   "));

    assert_eq!(None, find(&editor, id).name);
}

#[test]
fn 削除は一覧から消し対象を新規に戻す() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);

    let result = editor.remove(id);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipRemoved, result.notification.code);
    assert!(editor.state().clips.is_empty());
    assert_eq!(None, editor.state().target_clip_id);
}

// ---- 一覧行の◀▶ ----

#[test]
fn 開始の前後移動は1境界ずつで希望位置も追従する() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let back = editor.move_start_boundary(id, -1);
    assert!(back.changed);
    assert_eq!(EditNotificationCode::BoundaryMoved, back.notification.code);
    assert_eq!(Some(16000), find(&editor, id).start_pts);
    assert_eq!(Some(16000), find(&editor, id).requested_in_pts);
    assert_eq!(Some(0), find(&editor, id).start_padding_ticks());

    let forward = editor.move_start_boundary(id, 1);
    assert_eq!(Some(32000), find(&editor, id).start_pts);
    assert_eq!(Some(32000), find(&editor, id).requested_in_pts);
    assert_eq!(Some(0), find(&editor, id).start_padding_ticks());
    let _ = forward;
}

#[test]
fn 終了の前後移動は映像終端まで動ける() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let first = editor.move_end_boundary(id, 1);
    assert!(first.changed);
    assert_eq!(Some(80000), find(&editor, id).end_pts);

    let to_video_end = editor.move_end_boundary(id, 1);
    assert!(to_video_end.changed);
    assert_eq!(Some(83200), find(&editor, id).end_pts);
    assert_eq!(Some(83200), find(&editor, id).requested_out_pts);

    let blocked = editor.move_end_boundary(id, 1);
    assert!(!blocked.changed);
    assert_eq!(
        EditNotificationCode::NoBoundaryInDirection,
        blocked.notification.code
    );
    assert_eq!(Some(83200), find(&editor, id).end_pts);
}

#[test]
fn 開始を終了より後ろへは動かせない() {
    let mut editor = create_editor();
    editor.apply_in(49000, DURATION, false); // [48000, 未設定)
    editor.apply_out(63000, DURATION, false); // [48000, 64000)
    let id = clip_id(&editor, 0);

    let blocked = editor.move_start_boundary(id, 1);

    assert!(!blocked.changed);
    assert_eq!(
        EditNotificationCode::NoBoundaryInDirection,
        blocked.notification.code
    );
    assert_eq!(Some(48000), find(&editor, id).start_pts);
}

// ---- マウスのドラッグ（ui-spec §4.2） ----

#[test]
fn 開始ハンドルのドラッグは床へ吸着し希望位置を残す() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.set_start_pts(id, 17000);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::StartChanged, result.notification.code);
    assert_eq!(Some(16000), find(&editor, id).start_pts);
    assert_eq!(Some(17000), find(&editor, id).requested_in_pts);
    assert_eq!(Some(1000), find(&editor, id).start_padding_ticks());
}

#[test]
fn 開始ハンドルを終了以降へは動かせない() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.set_start_pts(id, 70000);

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::RangeEmptyOrReversed,
        result.notification.code
    );
    assert_eq!(Some(32000), find(&editor, id).start_pts);
}

#[test]
fn 終了ハンドルは要求位置ちょうどの境界を終了にしない() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.set_end_pts(id, 64000); // 64000 のフレームを残す

    assert!(result.changed);
    assert_eq!(EditNotificationCode::EndChanged, result.notification.code);
    assert_eq!(Some(80000), find(&editor, id).end_pts);
    assert_eq!(Some(64000), find(&editor, id).requested_out_pts);
}

#[test]
fn 終了ハンドルを開始以前へは動かせない() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let result = editor.set_end_pts(id, 10000);

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::OutBeforeStartRejected,
        result.notification.code
    );
    assert_eq!(Some(64000), find(&editor, id).end_pts);
}

#[test]
fn 空き部分のドラッグで両端を吸着したクリップを作る() {
    let mut editor = create_editor();

    let result = editor.add_clip(17000, 47000);

    assert!(result.changed);
    assert_eq!(EditNotificationCode::ClipCreated, result.notification.code);
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(Some(16000), clip.start_pts);
    assert_eq!(Some(48000), clip.end_pts);
    assert_eq!(Some(17000), clip.requested_in_pts);
    assert_eq!(Some(47000), clip.requested_out_pts);
    assert_eq!(Some(clip.id), editor.state().target_clip_id);
}

#[test]
fn 逆転した範囲のドラッグは拒否する() {
    let mut editor = create_editor();

    let result = editor.add_clip(47000, 17000);

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::RangeEmptyOrReversed,
        result.notification.code
    );
    assert!(editor.state().clips.is_empty());
}

#[test]
fn 完全重複するドラッグは拒否するが部分重複は許可する() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)

    let duplicate = editor.add_clip(33000, 63936); // [32000, 64000) と同一
    assert!(!duplicate.changed);
    assert_eq!(
        EditNotificationCode::RangeFullyDuplicate,
        duplicate.notification.code
    );
    assert_eq!(1, editor.state().clips.len());

    let overlapping = editor.add_clip(47000, 78000); // [32000, 80000) は部分重複
    assert!(overlapping.changed);
    assert_eq!(2, editor.state().clips.len());
}

// ---- 対象の切り替え ----

#[test]
fn 対象の切り替えは履歴を作らない() {
    let mut editor = editor_with_complete_clip(33000, 63000); // [32000, 64000)
    let id = clip_id(&editor, 0);

    let cleared = editor.set_target(None);
    assert!(cleared.changed);
    assert_eq!(
        EditNotificationCode::TargetCleared,
        cleared.notification.code
    );

    // 直前の編集だけを取り消し、対象は現在の「新規」を維持する
    let undo = editor.undo();
    assert!(undo.changed);
    assert_eq!(None, editor.state().target_clip_id); // 対象の切り替えは戻さない
    assert_eq!(None, find(&editor, id).end_pts); // O の確定だけが取り消される
}

#[test]
fn 同じ対象への切り替えは変更なし() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);

    let result = editor.set_target(Some(id));

    assert!(!result.changed);
    assert_eq!(
        EditNotificationCode::NoTargetChanged,
        result.notification.code
    );
}

#[test]
fn 存在しない対象は受け付けない() {
    let mut editor = create_editor();

    let result = editor.set_target(Some(uuid::Uuid::new_v4()));

    assert!(!result.changed);
    assert_eq!(None, editor.state().target_clip_id);
}

// ---- Undo / Redo ----

#[test]
fn undoとredoが往復する() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);
    editor.rename(id, Some("A"));

    let undo = editor.undo();
    assert!(undo.changed);
    assert_eq!(EditNotificationCode::UndoApplied, undo.notification.code);
    assert_eq!(None, find(&editor, id).name);

    let redo = editor.redo();
    assert!(redo.changed);
    assert_eq!(EditNotificationCode::RedoApplied, redo.notification.code);
    assert_eq!(Some("A".to_string()), find(&editor, id).name);
}

#[test]
fn undoは100操作まで遡りそれ以上は戻せない() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);
    for i in 1..=150 {
        assert!(editor.rename(id, Some(&format!("n{i}"))).changed);
    }

    for _ in 0..UNDO_LIMIT {
        assert!(editor.undo().changed);
    }

    assert!(!editor.can_undo());
    assert_eq!(Some("n50".to_string()), find(&editor, id).name);
    assert_eq!(
        EditNotificationCode::NothingToUndo,
        editor.undo().notification.code
    );
}

#[test]
fn 新しい編集はredoを取り消す() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);
    editor.rename(id, Some("A"));
    editor.rename(id, Some("B"));
    editor.undo();

    editor.rename(id, Some("C"));

    assert!(!editor.can_redo());
    assert_eq!(
        EditNotificationCode::NothingToRedo,
        editor.redo().notification.code
    );
    assert_eq!(Some("C".to_string()), find(&editor, id).name);
}

#[test]
fn 履歴が無いときのundoとredoは何もしない() {
    let mut editor = create_editor();

    assert!(!editor.can_undo());
    assert!(!editor.can_redo());
    assert_eq!(
        EditNotificationCode::NothingToUndo,
        editor.undo().notification.code
    );
    assert_eq!(
        EditNotificationCode::NothingToRedo,
        editor.redo().notification.code
    );
}

#[test]
fn loadは状態を入れ替え履歴を初期化する() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    let id = clip_id(&editor, 0);
    editor.rename(id, Some("A"));

    let clip = CutRange::new(
        id,
        None,
        None,
        None,
        Some(16000),
        Some(48000),
        editor.planner().video_time_base(),
    );
    let loaded = editor.load(ClipSet::new(vec![clip.clone()], Some(clip.id), 42));

    assert!(!loaded.changed);
    assert!(!editor.can_undo());
    assert!(!editor.can_redo());
    assert_eq!(42, editor.state().revision);
    assert_eq!(1, editor.state().clips.len());
    assert_eq!(Some(clip.id), editor.state().target_clip_id);
}

// ---- 保存前検査 ----

#[test]
fn 保存前検査は問題が無ければ空() {
    let editor = editor_with_complete_clip(33000, 63000);

    assert!(editor.validate_before_export().is_empty());
}

#[test]
fn 未完成クリップを検出する() {
    let mut editor = create_editor();
    editor.apply_in(33000, DURATION, false);

    let issues = editor.validate_before_export();

    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::RangeIncomplete, issues[0].code);
    assert_eq!(Some(editor.state().clips[0].id), issues[0].clip_id);
}

#[test]
fn 復元した状態に重複があっても他の編集は妨げない() {
    let mut editor = create_editor();
    let time_base = editor.planner().video_time_base();
    let first = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        Some(64000),
        time_base,
    );
    let second = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        Some(64000),
        time_base,
    );
    let second_id = second.id;
    editor.load(ClipSet::new(vec![first, second], None, 1));
    assert_eq!(1, editor.validate_before_export().len()); // 復元時点で完全重複として報告される

    // 重複を増やさない編集（削除）は通る
    assert!(editor.remove(second_id).changed);
    assert!(editor.validate_before_export().is_empty());
}

#[test]
fn 空と逆転を検出する() {
    let mut editor = create_editor();
    let time_base = editor.planner().video_time_base();
    let reversed = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(64000),
        Some(32000),
        time_base,
    );
    let zero = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        Some(32000),
        time_base,
    );
    editor.load(ClipSet::new(vec![reversed, zero], None, 0));

    let issues = editor.validate_before_export();

    assert_eq!(2, issues.len());
    assert!(
        issues
            .iter()
            .all(|i| i.code == EditNotificationCode::RangeEmptyOrReversed)
    );
}

#[test]
fn 安全境界の上に無い範囲を検出する() {
    let mut editor = create_editor();
    let time_base = editor.planner().video_time_base();
    let off_boundary = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(33000),
        Some(47000),
        time_base,
    );
    editor.load(ClipSet::new(vec![off_boundary], None, 0));

    let issues = editor.validate_before_export();

    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::RangeOffBoundary, issues[0].code);
}

#[test]
fn 完全重複を検出する() {
    let mut editor = create_editor();
    let time_base = editor.planner().video_time_base();
    let first = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        Some(64000),
        time_base,
    );
    let second = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        Some(64000),
        time_base,
    );
    let second_id = second.id;
    editor.load(ClipSet::new(vec![first, second], None, 0));

    let issues = editor.validate_before_export();

    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::RangeFullyDuplicate, issues[0].code);
    assert_eq!(Some(second_id), issues[0].clip_id);
}

#[test]
fn 未完成と完成が混ざっても完成分だけ検査を通す() {
    let mut editor = editor_with_complete_clip(33000, 63000);
    editor.set_target(None);
    editor.apply_in(70000, DURATION, false); // 未完成の2件目

    let issues = editor.validate_before_export();

    assert_eq!(1, issues.len());
    assert_eq!(EditNotificationCode::RangeIncomplete, issues[0].code);
}

#[test]
fn ui報告の再現_iからoで作る途中の完全重複は拒否される() {
    let mut editor = ClipListEditor::new(CutPlanner::new(real()), None);

    // 1. 既存クリップ 64000-160000 を同じ I→O 経路で作る（5.0秒開始・10.0秒＋1フレーム終了）
    assert!(editor.apply_in(76800, FRAME_DURATION, false).changed);
    assert!(editor.apply_out(153664, FRAME_DURATION, false).changed);
    assert_eq!(1, editor.state().clips.len());
    let existing = editor.state().clips[0].clone();
    assert_eq!(Some(64000), existing.start_pts);
    assert_eq!(Some(160000), existing.end_pts);

    // 2. 対象を「新しいクリップ」へ戻して同じ範囲を作ろうとする
    assert_eq!(
        EditNotificationCode::TargetCleared,
        editor.set_target(None).notification.code
    );
    assert!(editor.apply_in(76800, FRAME_DURATION, false).changed);
    assert_eq!(2, editor.state().clips.len());

    let duplicate = editor.apply_out(153664, FRAME_DURATION, false);

    // 3. 完成した時点で既存と完全同値なので作らない（ui-spec §4.5）
    assert!(!duplicate.changed);
    assert_eq!(
        EditNotificationCode::RangeFullyDuplicate,
        duplicate.notification.code
    );
    assert_eq!(2, editor.state().clips.len());
    assert_eq!(1, editor.state().complete_clips().len());
    let created = editor
        .state()
        .clips
        .iter()
        .find(|c| c.id != existing.id)
        .unwrap();
    assert_eq!(None, created.end_pts);
}

#[test]
fn 吸着すると非空になる空や逆転の追加要求は拒否する() {
    let mut editor = create_editor();

    let empty = editor.add_clip(47000, 47000);
    assert!(!empty.changed);
    assert_eq!(
        EditNotificationCode::RangeEmptyOrReversed,
        empty.notification.code
    );
    assert!(editor.state().clips.is_empty());

    let reversed = editor.add_clip(47000, 41000);
    assert!(!reversed.changed);
    assert_eq!(
        EditNotificationCode::RangeEmptyOrReversed,
        reversed.notification.code
    );
    assert!(editor.state().clips.is_empty());

    let suggestion = editor.add_suggested_clip(47000, 47000, uuid::Uuid::new_v4());
    assert!(!suggestion.changed);
    assert_eq!(
        EditNotificationCode::RangeEmptyOrReversed,
        suggestion.notification.code
    );
    assert!(editor.state().clips.is_empty());
}

#[test]
fn 実素材の希望10_20から20_10秒をiとoで作ると9_375から20_833333秒の2750フレームになる() {
    let mut editor = ClipListEditor::new(CutPlanner::new(real()), None);

    let started = editor.apply_in(REQUESTED_IN_PTS, FRAME_DURATION, false); // 10.20s
    let ended = editor.apply_out(REQUESTED_OUT_PTS, FRAME_DURATION, false); // 20.10s

    assert!(started.changed);
    assert!(ended.changed);
    assert_eq!(1, editor.state().clips.len());
    let clip = &editor.state().clips[0];
    assert_eq!(Some(EXPECTED_START_PTS), clip.start_pts);
    assert_eq!(Some(EXPECTED_END_PTS), clip.end_pts);
    assert!(clip.is_complete());
    assert_eq!(
        EXPECTED_FRAME_COUNT,
        editor
            .planner()
            .count_frames(clip.start_pts.unwrap(), clip.end_pts.unwrap())
    );
    let start = clip.start_pts.unwrap();
    let end = clip.end_pts.unwrap();
    assert!((clip.video_time_base.to_seconds(start) - 9.375).abs() < 1e-12);
    assert!((clip.video_time_base.to_seconds(end) - 20.833333333).abs() < 1e-9);
    // 希望より前後へ伸びた余白（10.20 - 9.375 = 0.825s、20.833333 - 20.10 = 0.733333s）
    assert_eq!(Some(12672), clip.start_padding_ticks());
    assert_eq!(Some(11264), clip.end_padding_ticks());
    assert!(editor.validate_before_export().is_empty());
}
