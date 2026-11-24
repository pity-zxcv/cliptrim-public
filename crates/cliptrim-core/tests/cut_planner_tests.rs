//! C# `CutPlannerTests` の移植。technical-spec §6 の Sin/Sout と ui-spec §4.1 の吸着。

mod common;

use cliptrim_core::{CutPlanner, CutRange};
use common::*;

fn real_planner() -> CutPlanner {
    CutPlanner::new(real())
}

fn video_seconds(ticks: i64) -> f64 {
    video_time_base().to_seconds(ticks)
}

#[test]
fn 実素材の希望10_20秒は直前の安全境界9_375秒へ吸着する() {
    let planner = real_planner();

    assert_eq!(156672, REQUESTED_IN_PTS);
    let snapped = planner.snap_start_pts(REQUESTED_IN_PTS);

    assert_eq!(EXPECTED_START_PTS, snapped);
    assert!((video_seconds(snapped) - 9.375).abs() < 1e-9);
}

#[test]
fn 実素材の希望20_10秒は直後の安全境界20_833333秒へ吸着する() {
    let planner = real_planner();

    let snapped = planner.snap_end_pts(REQUESTED_OUT_PTS, FRAME_DURATION);

    assert_eq!(EXPECTED_END_PTS, snapped);
    assert!((video_seconds(snapped) - 20.833333333).abs() < 1e-9);
}

#[test]
fn 実素材の10_20から20_10秒は2750フレームになる() {
    let planner = real_planner();

    let start = planner.snap_start_pts(REQUESTED_IN_PTS);
    let end = planner.snap_end_pts(REQUESTED_OUT_PTS, FRAME_DURATION);

    assert_eq!(EXPECTED_FRAME_COUNT, planner.count_frames(start, end));
    // 2750 / 240 秒 = 11.458333...
    assert!((video_seconds(end - start) - 11.458333333).abs() < 1e-9);
}

#[test]
fn 開始は表示位置以下の最大の安全境界へ吸着する() {
    let planner = real_planner();
    for (display_pts, expected) in [
        (0i64, 0i64),
        (64, 0),
        (144000, 144000),
        (144001, 144000),
        (159936, 144000),
        (160000, 160000),
        (2736000, 2736000),
        (2750400, 2736000),
    ] {
        assert_eq!(
            expected,
            planner.snap_start_pts(display_pts),
            "displayPts={display_pts}"
        );
    }
}

#[test]
fn 終了は表示位置プラスduration以上の最小の境界か映像終端へ吸着する() {
    let planner = real_planner();
    for (display_pts, expected) in [
        (0i64, 16000i64), // 0 + 64 以上で最も近い境界
        (144000, 160000), // 境界ちょうどから開始しても、そのフレームを含むため次
        (159936, 160000), // ちょうど境界に一致するのでそのまま
        (159935, 160000),
        (308736, 320000),
        (2750400, 2750464), // 最後のフレームは映像終端で終わる
        (2750464, 2750464), // 映像終端より後は映像終端で頭打ち
    ] {
        assert_eq!(
            expected,
            planner.snap_end_pts(display_pts, FRAME_DURATION),
            "displayPts={display_pts}"
        );
    }
}

#[test]
fn 終了の負のdurationは0として扱う() {
    let planner = real_planner();
    assert_eq!(160000, planner.snap_end_pts(159000, -64));
    assert_eq!(160000, planner.snap_end_pts(159000, 0));
}

#[test]
fn 負の表示位置でも壊れない() {
    let planner = real_planner();
    assert_eq!(0, planner.snap_start_pts(-1000));
    assert_eq!(0, planner.snap_end_pts(-1000, FRAME_DURATION));
    assert_eq!(None, planner.previous_boundary(-1000));
    assert_eq!(Some(0), planner.next_boundary(-1000));
}

#[test]
fn 前の境界は現在位置より厳密に前を返す() {
    let planner = real_planner();

    assert_eq!(Some(128000), planner.previous_boundary(144000));
    assert_eq!(Some(144000), planner.previous_boundary(150000));
    assert_eq!(None, planner.previous_boundary(0));
}

#[test]
fn 次の境界は現在位置より厳密に後を返し終端も候補になる() {
    let planner = real_planner();

    assert_eq!(Some(160000), planner.next_boundary(144000));
    assert_eq!(Some(160000), planner.next_boundary(144001));
    assert_eq!(
        Some(planner.video_end_pts()),
        planner.next_boundary(2736000)
    );
    assert_eq!(None, planner.next_boundary(planner.video_end_pts()));
}

#[test]
fn 境界が1つも無くても壊れない() {
    let planner = CutPlanner::new(without_boundaries());

    assert_eq!(0, planner.snap_start_pts(0));
    assert_eq!(0, planner.snap_start_pts(1000));
    assert_eq!(
        planner.video_end_pts(),
        planner.snap_end_pts(1000, FRAME_DURATION)
    );
    assert_eq!(None, planner.previous_boundary(1000));
    assert_eq!(Some(planner.video_end_pts()), planner.next_boundary(1000));
    assert_eq!(1300, planner.count_frames(0, planner.video_end_pts()));
}

#[test]
fn 境界が1つだけでも壊れない() {
    let index = create(vec![0], 1300, 1_000, 1, 400);
    let planner = CutPlanner::new(index);

    assert_eq!(0, planner.snap_start_pts(0));
    assert_eq!(0, planner.snap_start_pts(50000));
    assert_eq!(
        planner.video_end_pts(),
        planner.snap_end_pts(0, FRAME_DURATION)
    );
    assert_eq!(None, planner.previous_boundary(0));
    assert_eq!(Some(planner.video_end_pts()), planner.next_boundary(0));
}

#[test]
fn フレーム数は空と逆転で0になる() {
    let planner = real_planner();

    assert_eq!(0, planner.count_frames(16000, 16000));
    assert_eq!(0, planner.count_frames(32000, 16000));
    assert_eq!(
        0,
        planner.count_frames(planner.video_end_pts(), planner.video_end_pts() + 64)
    );
    assert_eq!(250, planner.count_frames(144000, 160000));
}

#[test]
#[should_panic]
fn 加算がoverflowする入力を検出する() {
    let planner = real_planner();
    planner.snap_end_pts(i64::MAX, 64);
}

#[test]
fn normalizeは実効値を境界へ揃え未設定はそのまま残す() {
    let planner = real_planner();
    let incomplete = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        None,
        None,
        planner.video_time_base(),
    );

    let normalized_incomplete = planner.normalize(&incomplete);
    assert_eq!(None, normalized_incomplete.start_pts);
    assert_eq!(None, normalized_incomplete.end_pts);

    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        Some("a".to_string()),
        Some(156672),
        Some(308736),
        Some(150000),
        Some(300000),
        planner.video_time_base(),
    );
    let normalized = planner.normalize(&clip);
    assert_eq!(Some(144000), normalized.start_pts);
    assert_eq!(Some(304000), normalized.end_pts); // 300000 は境界ではないので直後の 19*16000
    assert_eq!(Some(156672), normalized.requested_in_pts);

    let at_end = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(144000),
        Some(999999999),
        planner.video_time_base(),
    );
    assert_eq!(
        Some(planner.video_end_pts()),
        planner.normalize(&at_end).end_pts
    );
}

#[test]
fn 開始の移動候補は動画先頭も含む() {
    let planner = real_planner();

    assert_eq!(Some(128000), planner.previous_start_candidate(144000));
    assert_eq!(Some(160000), planner.next_start_candidate(144000));

    let no_boundary_at_zero = CutPlanner::new(create(vec![16000, 32000], 1300, 1_000, 1, 400));
    assert_eq!(Some(0), no_boundary_at_zero.previous_start_candidate(16000));
    assert_eq!(None, no_boundary_at_zero.previous_start_candidate(0));
}

#[test]
fn 終了の移動候補は映像終端も含む() {
    let planner = real_planner();

    assert_eq!(Some(144000), planner.previous_end_candidate(160000));
    assert_eq!(
        Some(planner.video_end_pts()),
        planner.next_end_candidate(2736000)
    );
    assert_eq!(None, planner.next_end_candidate(planner.video_end_pts()));

    let small = CutPlanner::new(common::small());
    assert_eq!(Some(83200), small.next_end_candidate(80000)); // 最後の境界の次は映像終端
    assert_eq!(Some(80000), small.previous_end_candidate(83200)); // 映像終端の1つ前は最後の境界
    assert_eq!(None, small.previous_end_candidate(0));
}
