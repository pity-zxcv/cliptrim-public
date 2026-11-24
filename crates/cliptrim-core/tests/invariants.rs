//! 不変条件の proptest。単体試験の固定値だけでは拾えない入力域で、
//! 保存計画が安全境界を外さない・希望範囲を欠かさない等を検査する。

mod common;

use cliptrim_core::{
    ClipListEditor, ClipNaming, ClipSet, CutPlanner, CutRange, ExportPlanBuilder, Timestamp,
    selector,
};
use common::*;
use proptest::prelude::*;

fn display_pts() -> impl Strategy<Value = i64> {
    -100_000i64..3_000_000
}

fn frame_duration() -> impl Strategy<Value = i64> {
    1i64..=64
}

proptest! {
    /// Sin は表示位置以下で最大の安全境界（なければ映像先頭）。
    /// Sout は display+duration 以上で最小の境界か映像終端。
    /// Sin < Sout なら両端は常に安全境界の上にある。
    #[test]
    fn snapは常に安全境界へ落ち希望位置を覆う(
        index in Just(real()),
        display in display_pts(),
        duration in frame_duration(),
    ) {
        let planner = CutPlanner::new(index);
        let start = planner.snap_start_pts(display);
        let end = planner.snap_end_pts(display, duration);

        // 開始は表示位置を超えず、安全境界（または映像先頭）の上にある。
        prop_assert!(start <= display.max(planner.video_start_pts()));
        prop_assert!(planner.is_start_boundary(start));
        // 最大性: display 以下の境界のうち start は最大。次の境界（映像終端を含む）は
        // display より後。display が映像終端を超える場合は start は最後の境界で頭打ち。
        if let Some(next) = planner.next_boundary(start) {
            prop_assert!(next >= display || display > planner.video_end_pts());
        }

        // 終了は display+duration 以上で、安全境界または映像終端の上にある。
        let covered = display.checked_add(duration).unwrap_or(i64::MAX);
        prop_assert!(end >= covered.max(0) || end == planner.video_end_pts());
        prop_assert!(end <= planner.video_end_pts());
        prop_assert!(planner.is_end_boundary(end));

        // 両端が揃えば計画可能な範囲（安全境界の上）になる。
        if start < end {
            prop_assert!(planner.is_on_safe_boundary(start, end));
        }
    }

    /// 吸着結果に含まれるフレームは希望範囲を必ず含む（欠かさない）。
    /// 逆に言うと、吸着で希望位置のフレームが切り捨てられることはない。
    #[test]
    fn 吸着した範囲は希望の表示位置を含む(
        index in Just(small()),
        start_display in 0i64..83_200,
        end_display in 0i64..83_200,
    ) {
        prop_assume!(start_display < end_display);
        let planner = CutPlanner::new(index);
        let start = planner.snap_start_pts(start_display);
        let end = planner.snap_end_pts(end_display, FRAME_DURATION);
        prop_assume!(start < end);

        // 開始希望位置のフレーム（start_display を含むフレーム）は範囲内にある。
        prop_assert!(start <= start_display);
        // 終了希望位置のフレーム（end_display..end_display+64）は範囲内にある。
        // ただし希望位置が映像終端をまたぐ場合は映像終端で頭打ちになる。
        prop_assert!(end >= end_display + FRAME_DURATION || end == planner.video_end_pts());
    }

    /// count_frames は [start, end) に収まる提示フレーム数と一致する。
    #[test]
    fn count_framesは提示範囲内のフレーム数と一致(
        index in Just(small()),
        start in -1000i64..84_000,
        end in -1000i64..84_000,
    ) {
        let planner = CutPlanner::new(index.clone());
        let expected = index
            .video()
            .packets()
            .iter()
            .filter(|p| p.pts >= start && p.pts < end)
            .count() as i32;
        prop_assert_eq!(expected, planner.count_frames(start, end));
    }

    /// 保存計画は安全境界の外にある範囲・完全重複・未確認の提案を含まない。
    /// 計画の区間は実際に保存するパケット列の端点と一致する。
    #[test]
    fn 計画は安全境界外と重複を含まない(
        index in Just(small()),
        ranges in prop::collection::vec(
            (0i64..83_200, 0i64..83_200),
            0..4,
        ),
    ) {
        let time_base = index.video().time_base();
        let clips: Vec<CutRange> = ranges
            .iter()
            .map(|&(s, e)| {
                CutRange::new(
                    uuid::Uuid::new_v4(),
                    None,
                    None,
                    None,
                    Some(s),
                    Some(e),
                    time_base,
                )
            })
            .collect();
        let clip_set = ClipSet::new(clips, None, 1);
        let planner = CutPlanner::new(index.clone());

        let plan = ExportPlanBuilder::build(
            index,
            &clip_set,
            "Replay.mp4",
            r"D:\obs\Clips",
            &[],
            Some(Timestamp::from_utc_ticks(Timestamp::UNIX_EPOCH_TICKS)),
            None,
        );

        // 計画に載るのは selector が保存対象と判定したものだけ。
        let exportable: std::collections::HashSet<_> =
            selector::select(&planner, &clip_set).iter().map(|c| c.id).collect();
        prop_assert_eq!(exportable.len(), plan.clips.len());
        for clip in &plan.clips {
            prop_assert!(exportable.contains(&clip.range_id));
            // 計画の区間は安全境界の上にある。
            prop_assert!(planner.is_start_boundary(clip.video_in_pts));
            prop_assert!(planner.is_end_boundary(clip.video_out_pts_exclusive));
            prop_assert!(clip.video_in_pts < clip.video_out_pts_exclusive);
            // 区間は保存するパケット列の端点と一致する（表示範囲＝保存範囲）。
            prop_assert_eq!(clip.video.first_pts, clip.video_in_pts);
            prop_assert_eq!(clip.video.last_end_pts, clip.video_out_pts_exclusive);
            // 音声の選択は索引の範囲内。
            for audio in &clip.audio {
                prop_assert!(audio.first_ordinal >= 0 && audio.count >= 0);
                prop_assert!(audio.priming_ordinal < audio.first_ordinal);
            }
        }
        // 保存名は計画内で一意。
        let names: std::collections::HashSet<_> =
            plan.clips.iter().map(|c| &c.output_file_name).collect();
        prop_assert_eq!(names.len(), plan.clips.len());
    }

    /// 保存名の一意化は既存名と必ず衝突しない名前を返す。
    #[test]
    fn make_uniqueは必ず既存と衝突しない(
        candidate in "[a-zA-Z0-9_]{1,20}(\\.mp4)?",
        existing in prop::collection::vec("[a-zA-Z0-9_]{1,20}(\\.mp4)?", 0..8),
    ) {
        let result = ClipNaming::make_unique(&candidate, &existing);
        prop_assert!(!result.trim().is_empty());
        prop_assert!(
            !existing
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&result))
        );
    }

    /// 見積もりは sample bytes を下回らない（必要バイトを過少に出さない）。
    #[test]
    fn 見積もりはsampleバイトを下回らない(sample in 0i64..=i64::MAX / 4) {
        use cliptrim_core::CapacityEstimator;
        let estimated = CapacityEstimator::estimate_bytes(sample);
        prop_assert!(estimated >= sample);
        prop_assert!(estimated - sample >= 4 * 1024 * 1024);
    }

    /// I/O 操作だけをランダムに並べても、完成クリップの実効範囲は常に
    /// 安全境界の上にあり空・逆転しない。
    #[test]
    fn 編集結果の完成範囲は常に安全境界の上(
        ops in prop::collection::vec(
            (any::<bool>(), 0i64..83_200, any::<bool>()),
            1..24,
        ),
    ) {
        let mut editor = ClipListEditor::new(CutPlanner::new(small()), None);
        for (is_out, pts, repeat) in ops {
            if is_out {
                editor.apply_out(pts, FRAME_DURATION, repeat);
            } else {
                editor.apply_in(pts, FRAME_DURATION, repeat);
            }
        }
        let planner = editor.planner().clone();
        for clip in &editor.state().clips {
            match (clip.start_pts, clip.end_pts) {
                (Some(s), Some(e)) => {
                    prop_assert!(s < e);
                    prop_assert!(planner.is_on_safe_boundary(s, e));
                    prop_assert!(s >= 0 && e <= planner.video_end_pts());
                }
                (Some(s), None) => prop_assert!(planner.is_start_boundary(s)),
                (None, Some(e)) => prop_assert!(planner.is_end_boundary(e)),
                (None, None) => prop_assert!(false, "両端未設定のクリップは作れない"),
            }
        }
        // Undo があれば1回戻っても不変条件は保つ。
        if editor.can_undo() {
            editor.undo();
            for clip in &editor.state().clips {
                if let (Some(s), Some(e)) = (clip.start_pts, clip.end_pts) {
                    prop_assert!(s < e && planner.is_on_safe_boundary(s, e));
                }
            }
        }
    }
}
