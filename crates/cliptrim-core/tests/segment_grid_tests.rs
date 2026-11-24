//! 共通契約 `SegmentGrid` の試験（docs/auto-cut-learning-plan.md §1・§4.2）。
//! C# `SegmentGridTests` の移植。学習のラベルはこのクラスの対応付けに乗るので、
//! 端の扱いを固定する。

use cliptrim_core::learning::SegmentGrid;

fn grid() -> SegmentGrid {
    // 映像 0〜1000、境界 200 / 400 / 600。セグメントは [0,200) [200,400) [400,600) [600,1000) の 4 個。
    SegmentGrid::new(&[200, 400, 600], 0, 1000)
}

#[test]
fn 区切りは先頭と終端を含む昇順になる() {
    let grid = grid();

    assert_eq!(&[0, 200, 400, 600, 1000], grid.points());
    assert_eq!(4, grid.count());
    assert!(!grid.is_empty());
}

#[test]
fn 順不同と重複の境界を受け付けても昇順に正規化する() {
    let grid = SegmentGrid::new(&[600, 200, 400, 200], 0, 1000);

    assert_eq!(&[0, 200, 400, 600, 1000], grid.points());
}

#[test]
fn 映像の外の境界は捨てる() {
    // 先頭より前・終端以降の境界を混ぜても、区間長が負にならない。
    let grid = SegmentGrid::new(&[-50, 200, 1000, 1200], 0, 1000);

    assert_eq!(&[0, 200, 1000], grid.points());
    assert_eq!(2, grid.count());
}

#[test]
fn セグメントの開始と終了は隣り合う区切りになる() {
    let grid = grid();

    assert_eq!(0, grid.start_pts(0));
    assert_eq!(200, grid.end_pts_exclusive(0));
    assert_eq!(600, grid.start_pts(3));
    assert_eq!(1000, grid.end_pts_exclusive(3));
    assert_eq!(200, grid.length_ticks(2)); // [400,600)
    assert_eq!(400, grid.length_ticks(3)); // [600,1000)
    assert_eq!(200, grid.length_ticks(0)); // [0,200)

    // 全区間の合計が映像の長さになる。
    let total: i64 = (0..grid.count()).map(|i| grid.length_ticks(i)).sum();
    assert_eq!(1000, total);
}

#[test]
#[should_panic]
fn 範囲外のセグメント番号は例外にする_開始() {
    // C# 側は StartPts(-1) / StartPts(4) で ArgumentOutOfRangeException。
    // Rust では負の番号は型で表せないので、正の範囲外だけ検査する。
    let grid = grid();
    grid.start_pts(4);
}

#[test]
#[should_panic]
fn 範囲外のセグメント番号は例外にする_終了() {
    let grid = grid();
    grid.end_pts_exclusive(4);
}

#[test]
fn 位置からセグメント番号を引ける() {
    // 端点は閉区間として扱う: [start_pts, end_pts_exclusive)。
    let cases: &[(i64, usize)] = &[
        (0, 0),
        (199, 0),
        (200, 1), // 境界そのものは次の区間の先頭
        (399, 1),
        (400, 2),
        (999, 3),
        (1000, 4), // 映像終端は「どの区間にも入らない」
        (-1, 0),
    ];
    for &(pts, expected) in cases {
        assert_eq!(expected, grid().index_containing(pts), "pts={pts}");
    }
}

#[test]
fn 区切りの番号を引ける_区切りの上でなければマイナス1() {
    let cases: &[(i64, i64)] = &[
        (0, 0),
        (200, 1),
        (400, 2),
        (600, 3),
        (1000, 4),
        (250, -1), // 区切りの上ではない
        (1001, -1),
    ];
    for &(pts, expected) in cases {
        assert_eq!(expected, grid().point_index(pts), "pts={pts}");
    }
}

#[test]
fn 保存範囲から残すマスクを作る() {
    let grid = grid();

    // [200,600) を残した → セグメント 1 と 2 が残る。
    let mask = grid.build_keep_mask(&[(200, 600)]);

    assert_eq!(vec![false, true, true, false], mask);
}

#[test]
fn 重なった保存範囲は和集合になる() {
    let grid = grid();

    let mask = grid.build_keep_mask(&[(0, 400), (200, 600)]);

    // [0,400) ∪ [200,600) = [0,600) → セグメント 0,1,2。
    assert_eq!(vec![true, true, true, false], mask);
}

#[test]
fn 逆転した範囲と空の範囲は無視する() {
    let grid = grid();

    let mask = grid.build_keep_mask(&[(600, 200), (400, 400)]);

    assert!(mask.iter().all(|&kept| !kept));
}

#[test]
fn 映像全体を残すと全セグメントが立つ() {
    let mask = grid().build_keep_mask(&[(0, 1000)]);

    assert!(mask.iter().all(|&kept| kept));
}

#[test]
fn マスクから連続区間へ戻せる() {
    let grid = grid();

    let runs = grid.runs_of(&[true, true, false, true]);

    assert_eq!(vec![(0, 400), (600, 1000)], runs);
}

#[test]
fn マスクと範囲の往復で元に戻る() {
    let grid = grid();
    let original = vec![(200, 400), (600, 1000)];

    let runs = grid.runs_of(&grid.build_keep_mask(&original));

    assert_eq!(original, runs);
}

#[test]
#[should_panic]
fn マスクの長さが合わなければ拒否する() {
    let grid = grid();
    grid.runs_of(&[true, false]);
}

#[test]
fn 空の映像はセグメント0個として扱う() {
    let grid = SegmentGrid::new(&[200], 0, 0);

    assert!(grid.is_empty());
    assert_eq!(0, grid.count());
    assert!(grid.runs_of(&[]).is_empty());
    assert!(grid.build_keep_mask(&[(0, 0)]).is_empty());
}
