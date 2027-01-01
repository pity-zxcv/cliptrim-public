//! C# `ExportPlanBuilderTests` の移植。technical-spec §6/§7/§8.1 の保存計画。
//! 実素材の数値（2750フレーム、音声538+priming1）を固定する。

mod common;

use cliptrim_core::{
    ClipSet, CutPlanner, CutRange, EditNotificationCode, ExportPlan, ExportPlanBuilder,
    ExportPlanOptions, PacketIndex, TimeBase, Timestamp, selector,
};
use common::*;

const SOURCE_FILE_NAME: &str = "Replay 2026-11-07 15-13-25.mp4";
const OUTPUT_DIRECTORY: &str = r"D:\obs\Clips";

fn build(
    index: PacketIndex,
    clips: &ClipSet,
    existing_names: &[String],
    options: Option<ExportPlanOptions>,
) -> ExportPlan {
    ExportPlanBuilder::build(
        index,
        clips,
        SOURCE_FILE_NAME,
        OUTPUT_DIRECTORY,
        existing_names,
        Some(Timestamp::from_utc_ticks(621_355_968_000_000_000)), // Unix epoch
        options,
    )
}

fn build_default(index: PacketIndex, clips: &ClipSet) -> ExportPlan {
    build(index, clips, &[], None)
}

fn single_clip(start_pts: i64, end_pts: i64, name: Option<&str>, revision: i32) -> ClipSet {
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        name.map(str::to_string),
        None,
        None,
        Some(start_pts),
        Some(end_pts),
        video_time_base(),
    );
    ClipSet::new(vec![clip.clone()], Some(clip.id), revision)
}

fn clip_set(start_pts: i64, end_pts: i64) -> ClipSet {
    single_clip(start_pts, end_pts, None, 7)
}

#[test]
fn 実素材の10_20から20_10秒は連続2750パケットの映像選択になる() {
    let plan = build_default(real(), &clip_set(144000, 320000));

    assert_eq!(1, plan.clips.len());
    let clip = &plan.clips[0];
    assert_eq!(2250, clip.video.first_ordinal);
    assert_eq!(2750, clip.video.count);
    assert_eq!(144000, clip.video.first_pts);
    assert_eq!(320000, clip.video.last_end_pts);
    assert_eq!(0, clip.video.stream_index);
    assert_eq!(2750, clip.video_frame_count);
    assert_eq!(144000, clip.video_in_pts);
    assert_eq!(320000, clip.video_out_pts_exclusive);
}

#[test]
fn 同じidの未確認や境界外クリップを保存計画に含めない() {
    let id = uuid::Uuid::new_v4();
    let manual = CutRange::new(
        id,
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        video_time_base(),
    );
    let mut pending = manual.clone();
    pending.origin = cliptrim_core::ClipOrigin::Suggested;
    pending.suggestion_id = Some(uuid::Uuid::new_v4());
    pending.review = cliptrim_core::ReviewState::Pending;
    let clips = ClipSet::new(vec![pending, manual], Some(id), 1);
    assert_eq!(1, selector::select(&CutPlanner::new(small()), &clips).len());
    let plan = build_default(small(), &clips);
    assert_eq!(1, plan.clips.len());
    assert_eq!(id, plan.clips[0].range_id);
    assert_eq!(16000, plan.clips[0].video_in_pts);
    assert_eq!(32000, plan.clips[0].video_out_pts_exclusive);
}

#[test]
fn 実素材の音声は重なり538パケットを保持し既定で直前access_unitも物理保存する() {
    let plan = build_default(real(), &clip_set(144000, 320000));

    assert_eq!(1, plan.clips[0].audio.len());
    let audio = &plan.clips[0].audio[0];
    assert_eq!(1, audio.stream_index);
    assert_eq!(439, audio.first_ordinal);
    assert_eq!(538, audio.count);
    assert_eq!(449536, audio.first_pts);
    assert_eq!(1000448, audio.last_end_pts);
    // 物理保存する列は priming + FirstOrdinal..+Count-1。先行サンプルは編集情報で非提示にする。
    assert_eq!(438, audio.priming_ordinal);
    assert_eq!(448512, audio.priming_pts);
    assert!(!audio.priming_is_presented);
}

#[test]
fn primingを無効にした場合は直前access_unitを物理保存しない() {
    let plan = build(
        real(),
        &clip_set(144000, 320000),
        &[],
        Some(ExportPlanOptions {
            include_audio_priming: false,
        }),
    );

    let audio = &plan.clips[0].audio[0];
    assert_eq!(439, audio.first_ordinal);
    assert_eq!(538, audio.count);
    assert_eq!(-1, audio.priming_ordinal);
    assert_eq!(0, audio.priming_pts);
    assert!(!audio.priming_is_presented);
}

#[test]
fn 先頭から始まるクリップにはprimingが無い() {
    let plan = build(
        real(),
        &clip_set(0, 16000),
        &[],
        Some(ExportPlanOptions {
            include_audio_priming: true,
        }),
    );

    let audio = &plan.clips[0].audio[0];
    assert_eq!(0, audio.first_ordinal);
    assert_eq!(-1, audio.priming_ordinal);
    assert_eq!(0, audio.priming_pts);
}

#[test]
fn 見積もりは選択パケットの実バイトと管理余裕から出る() {
    let plan = build(
        real(),
        &clip_set(144000, 320000),
        &[],
        Some(ExportPlanOptions {
            include_audio_priming: false,
        }),
    );

    assert_eq!(1, plan.clips.len());
    let clip = &plan.clips[0];
    let expected_sample = (2750_i64 * 55_000) + (538_i64 * 420); // priming は含めない
    assert_eq!(expected_sample, clip.sample_bytes);
    assert_eq!(expected_sample + (4 * 1024 * 1024), clip.estimated_bytes);
    assert_eq!(expected_sample, plan.total_sample_bytes());
    assert_eq!(clip.estimated_bytes, plan.total_estimated_bytes());
}

#[test]
fn primingを物理保存する場合だけ見積もりに加算する() {
    let plan = build(
        real(),
        &clip_set(144000, 320000),
        &[],
        Some(ExportPlanOptions {
            include_audio_priming: true,
        }),
    );

    let expected_sample = (2750_i64 * 55_000) + ((538_i64 + 1) * 420);
    assert_eq!(expected_sample, plan.clips[0].sample_bytes);
}

#[test]
fn 計画は索引とrevisionと出力先と作成時刻を固定する() {
    let clips = clip_set(144000, 320000);
    // 2026-11-10T19:00:00+09:00 = 2026-11-10T10:00:00Z
    let created_at = Timestamp::from_utc_ticks(639_299_016_000_000_000);

    let index = real();
    let index_version = index.version();
    let plan = ExportPlanBuilder::build(
        index,
        &clips,
        SOURCE_FILE_NAME,
        OUTPUT_DIRECTORY,
        &[],
        Some(created_at),
        None,
    );

    assert_eq!(movie_time_base(), plan.movie_time_base);
    assert_eq!(index_version, plan.index_version);
    assert_eq!(clips.revision, plan.edit_revision);
    assert_eq!(OUTPUT_DIRECTORY, plan.output_directory);
    assert_eq!(created_at, plan.created_at);
    assert!(plan.source.same_content_as(&source()));
    assert!(uuid::Uuid::parse_str(&plan.plan_id).is_ok());
}

#[test]
fn 同じ入力からは同じplan_idになり内容が変われば別になる() {
    let created_at = Timestamp::from_utc_ticks(621_355_968_000_000_000);
    let clips = clip_set(144000, 320000);

    let first = ExportPlanBuilder::build(
        real(),
        &clips,
        SOURCE_FILE_NAME,
        OUTPUT_DIRECTORY,
        &[],
        Some(created_at),
        None,
    );
    let second = ExportPlanBuilder::build(
        real(),
        &clips,
        SOURCE_FILE_NAME,
        OUTPUT_DIRECTORY,
        &[],
        Some(created_at),
        None,
    );
    let changed = ExportPlanBuilder::build(
        real(),
        &single_clip(144000, 320000, None, 8),
        SOURCE_FILE_NAME,
        OUTPUT_DIRECTORY,
        &[],
        Some(created_at),
        None,
    );

    assert_eq!(first.plan_id, second.plan_id);
    assert_ne!(first.plan_id, changed.plan_id);
}

#[test]
fn 保存名は元の名前と並び順の番号から作る() {
    let plan = build_default(real(), &clip_set(144000, 320000));

    assert_eq!(
        "Replay 2026-11-07 15-13-25_clip01.mp4",
        plan.clips[0].output_file_name
    );
    assert_eq!("clip01", plan.clips[0].display_name);
}

#[test]
fn 名前付きクリップは名前を保存名と表示名に使う() {
    let plan = build_default(real(), &single_clip(144000, 320000, Some("シーンA"), 7));

    assert_eq!(
        "Replay 2026-11-07 15-13-25_シーンA.mp4",
        plan.clips[0].output_file_name
    );
    assert_eq!("シーンA", plan.clips[0].display_name);
}

#[test]
fn 既存名と衝突する場合は連番を付ける() {
    let plan = build(
        real(),
        &clip_set(144000, 320000),
        &["Replay 2026-11-07 15-13-25_clip01.mp4".to_string()],
        None,
    );

    assert_eq!(
        "Replay 2026-11-07 15-13-25_clip01_2.mp4",
        plan.clips[0].output_file_name
    );
}

#[test]
fn 同じ計画の中で保存名が重ならない() {
    let time_base = video_time_base();
    let first = CutRange::new(
        uuid::Uuid::new_v4(),
        Some("同じ名前".to_string()),
        None,
        None,
        Some(0),
        Some(16000),
        time_base,
    );
    let second = CutRange::new(
        uuid::Uuid::new_v4(),
        Some("同じ名前".to_string()),
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let clips = ClipSet::new(vec![first, second], None, 1);

    let plan = build_default(small(), &clips);

    assert_eq!(2, plan.clips.len());
    assert_ne!(
        plan.clips[0].output_file_name,
        plan.clips[1].output_file_name
    );
    assert_eq!(
        "Replay 2026-11-07 15-13-25_同じ名前.mp4",
        plan.clips[0].output_file_name
    );
    assert_eq!(
        "Replay 2026-11-07 15-13-25_同じ名前_2.mp4",
        plan.clips[1].output_file_name
    );
}

#[test]
fn 並び順で番号を振り直す() {
    let time_base = video_time_base();
    let late = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(48000),
        Some(64000),
        time_base,
    );
    let early = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(0),
        Some(16000),
        time_base,
    );
    let early_id = early.id;
    let late_id = late.id;
    let clips = ClipSet::new(vec![late, early], None, 1);

    let plan = build_default(small(), &clips);

    assert_eq!(2, plan.clips.len());
    assert_eq!(early_id, plan.clips[0].range_id);
    assert_eq!(1, plan.clips[0].ordinal_in_list);
    assert_eq!(
        "Replay 2026-11-07 15-13-25_clip01.mp4",
        plan.clips[0].output_file_name
    );
    assert_eq!(late_id, plan.clips[1].range_id);
    assert_eq!(2, plan.clips[1].ordinal_in_list);
    assert_eq!(
        "Replay 2026-11-07 15-13-25_clip02.mp4",
        plan.clips[1].output_file_name
    );
}

#[test]
fn 未完成と空のクリップは計画に含めない() {
    let time_base = video_time_base();
    let complete = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(0),
        Some(16000),
        time_base,
    );
    let incomplete = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        None,
        time_base,
    );
    let empty = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(64000),
        Some(64000),
        time_base,
    );
    let complete_id = complete.id;
    let clips = ClipSet::new(vec![complete, incomplete, empty], None, 3);

    let plan = build_default(small(), &clips);

    assert_eq!(1, plan.clips.len());
    assert_eq!(complete_id, plan.clips[0].range_id);
    assert_eq!(1, plan.clips[0].ordinal_in_list);
}

#[test]
fn 安全境界の外にあるクリップは計画に含めない() {
    let time_base = video_time_base();
    // Small の境界は 0,16000,32000,48000,64000,80000。
    let off_boundary = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(1000),
        Some(17000),
        time_base,
    );
    let on_boundary = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let on_boundary_id = on_boundary.id;
    let clips = ClipSet::new(vec![off_boundary, on_boundary], None, 2);

    let plan = build_default(small(), &clips);

    assert_eq!(1, plan.clips.len());
    assert_eq!(on_boundary_id, plan.clips[0].range_id);
}

#[test]
fn 終了が映像終端のクリップは計画に含める() {
    let index = small();
    let time_base = index.video().time_base();
    // 映像終端（83200）は境界集合に無いが終端として保存できる。
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(80000),
        Some(83200),
        time_base,
    );
    let clips = ClipSet::new(vec![clip], None, 1);

    let plan = build_default(index, &clips);

    assert_eq!(1, plan.clips.len());
}

#[test]
fn 計画の区間は実際に保存するパケット列の端点になる() {
    let index = small();
    let time_base = index.video().time_base();
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let clips = ClipSet::new(vec![clip], None, 1);

    let plan = build_default(index, &clips);

    assert_eq!(1, plan.clips.len());
    let planned = &plan.clips[0];
    // 宣言した境界と、保存する連続パケット列の端点は一致する（表示範囲＝保存範囲）。
    assert_eq!(planned.video.first_pts, planned.video_in_pts);
    assert_eq!(planned.video.last_end_pts, planned.video_out_pts_exclusive);
    assert_eq!(16000, planned.video_in_pts);
    assert_eq!(32000, planned.video_out_pts_exclusive);
}

#[test]
fn 完全に重複したクリップは計画に含めない() {
    let time_base = video_time_base();
    let first = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let duplicate = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let first_id = first.id;
    let clips = ClipSet::new(vec![first, duplicate], None, 2);

    let plan = build_default(small(), &clips);

    assert_eq!(1, plan.clips.len());
    assert_eq!(first_id, plan.clips[0].range_id);
}

#[test]
fn 保存対象になるクリップだけを列挙する() {
    let index = small();
    let planner = CutPlanner::new(index.clone());
    let time_base = index.video().time_base();
    let good = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let off_boundary = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(1000),
        Some(32000),
        time_base,
    );
    let incomplete = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        None,
        time_base,
    );
    let empty = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(48000),
        Some(48000),
        time_base,
    );
    let duplicate = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let good_id = good.id;
    let clips = ClipSet::new(
        vec![good, off_boundary, incomplete, empty, duplicate],
        None,
        5,
    );

    let exportable = selector::select(&planner, &clips);

    assert_eq!(1, exportable.len());
    assert_eq!(good_id, exportable[0].id);
}

#[test]
fn 保存を妨げるクリップを指摘する() {
    let index = small();
    let planner = CutPlanner::new(index.clone());
    let time_base = index.video().time_base();
    let good = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let off_boundary = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(1000),
        Some(32000),
        time_base,
    );
    let incomplete = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(32000),
        None,
        time_base,
    );
    let duplicate = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );
    let off_boundary_id = off_boundary.id;
    let incomplete_id = incomplete.id;
    let duplicate_id = duplicate.id;
    let clips = ClipSet::new(vec![good, off_boundary, incomplete, duplicate], None, 4);

    let issues = selector::blocking_issues(&planner, &clips);

    assert_eq!(2, issues.len());
    assert!(
        issues
            .iter()
            .any(|i| i.code == EditNotificationCode::RangeOffBoundary
                && i.clip_id == Some(off_boundary_id))
    );
    assert!(
        issues
            .iter()
            .any(|i| i.code == EditNotificationCode::RangeFullyDuplicate
                && i.clip_id == Some(duplicate_id))
    );
    // 未完成は「除外してよい」ので保存を妨げない。
    assert!(!issues.iter().any(|i| i.clip_id == Some(incomplete_id)));
}

#[test]
fn 複数の音声トラックをすべて保持する() {
    let index = small_with(1_000, 2, 400);
    let time_base = index.video().time_base();
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );

    let plan = build_default(index, &ClipSet::new(vec![clip], None, 1));

    let audio = &plan.clips[0].audio;
    assert_eq!(2, audio.len());
    assert_eq!(
        vec![1, 2],
        audio.iter().map(|a| a.stream_index).collect::<Vec<_>>()
    );
    assert_eq!(48, audio[0].first_ordinal);
    assert_eq!(47, audio[0].priming_ordinal);
    assert_eq!(47, audio[1].priming_ordinal);
    assert_eq!(audio[0].first_ordinal, audio[1].first_ordinal);
}

#[test]
fn 音声区間と重なる完全なアクセスユニットを保持する() {
    let index = small();
    let time_base = index.video().time_base();
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(16000),
        Some(32000),
        time_base,
    );

    let plan = build_default(index, &ClipSet::new(vec![clip], None, 1));

    assert_eq!(1, plan.clips[0].audio.len());
    let audio = &plan.clips[0].audio[0];
    // 映像 16000..32000 tick は音声 50000..100000 サンプル。50000 に重なる unit 48 から、
    // 100000 より前に始まる unit 97 まで。
    assert_eq!(48, audio.first_ordinal);
    assert_eq!(50, audio.count);
    assert_eq!(49152, audio.first_pts);
    assert_eq!(100352, audio.last_end_pts);
    assert_eq!(47, audio.priming_ordinal);
    assert_eq!(48128, audio.priming_pts);
}

#[test]
fn 分子が1でないtime_baseでも音声区間を正しく選ぶ() {
    // 映像 1001/30000（分子!=1）・音声 1/48000。交差乗算で分子を落とすと音声が壊れる。
    let video_tb = TimeBase::new(1001, 30000).unwrap();
    let audio_tb = TimeBase::new(1, 48000).unwrap();
    let index = with_time_bases(video_tb, audio_tb, 300, 1, 200);
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(30),
        Some(60),
        video_tb,
    );

    let plan = build_default(index.clone(), &ClipSet::new(vec![clip], None, 1));

    // 期待値は秒で独立に計算する（映像 30..60 tick = 1.001..2.002 秒）。
    let start_seconds = 30.0 * 1001.0 / 30000.0;
    let end_seconds = 60.0 * 1001.0 / 30000.0;
    let audio_track = index.audio_tracks().next().unwrap();
    let mut expected_first: i32 = -1;
    let mut expected_last: i32 = -1;
    for (i, packet) in audio_track.packets().iter().enumerate() {
        let seconds = packet.pts as f64 / 48000.0;
        let end = (packet.pts + packet.duration) as f64 / 48000.0;
        if expected_first < 0 && end > start_seconds {
            expected_first = i as i32;
        }
        if seconds < end_seconds {
            expected_last = i as i32;
        }
    }

    assert!(expected_first >= 0 && expected_last >= expected_first);
    assert_eq!(1, plan.clips[0].audio.len());
    let audio = &plan.clips[0].audio[0];
    assert_eq!(expected_first, audio.first_ordinal);
    assert_eq!(expected_last - expected_first + 1, audio.count);
    assert_eq!(expected_first - 1, audio.priming_ordinal);

    // 固定値でも締める（交差乗算の分子を落とすと first=0 / count=1 になる）。
    assert_eq!(46, audio.first_ordinal);
    assert_eq!(48, audio.count);
}

#[test]
fn 分子が1でないtime_baseでも映像の選択は変わらない() {
    let video_tb = TimeBase::new(1001, 30000).unwrap();
    let index = with_time_bases(video_tb, TimeBase::new(1, 48000).unwrap(), 300, 1, 200);
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(30),
        Some(60),
        video_tb,
    );

    let plan = build_default(index, &ClipSet::new(vec![clip], None, 1));

    let selection = &plan.clips[0].video;
    assert_eq!(30, selection.first_ordinal);
    assert_eq!(30, selection.count);
    assert_eq!(30, selection.first_pts);
    assert_eq!(60, selection.last_end_pts);
}
