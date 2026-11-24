//! C# `CapacityEstimatorTests` の移植。technical-spec §8.3 の容量見積もり式。

mod common;

use cliptrim_core::{CapacityEstimator, CutRange, WORKING_MINIMUM};
use common::*;

#[test]
fn 見積もりはsampleバイトに管理余裕4mibを足す() {
    let index = small_with(1_000, 1, 400);

    let audio_tracks: Vec<_> = index.audio_tracks().collect();
    let estimate = CapacityEstimator::estimate_clip(
        uuid::Uuid::new_v4(),
        index.video(),
        0,
        16000,
        &audio_tracks,
    );

    // 映像 250 パケット x 1,000 = 250,000
    // 音声 [0,50000) は 49 パケット x 400 = 19,600（先頭なので priming なし）
    assert_eq!(269_600, estimate.sample_bytes);
    assert_eq!(269_600 + (4 * 1024 * 1024), estimate.estimated_bytes);
}

#[test]
fn 途中の区間はprimingパケット分もsampleバイトに含める() {
    let index = small_with(1_000, 1, 400);

    let audio_tracks: Vec<_> = index.audio_tracks().collect();
    let estimate = CapacityEstimator::estimate_clip(
        uuid::Uuid::new_v4(),
        index.video(),
        16000,
        32000,
        &audio_tracks,
    );

    // 映像 250 パケット = 250,000
    // 音声 [50000,100000) = unit 48..97 の 50 + priming 1 = 51 パケット x 400 = 20,400
    assert_eq!(270_400, estimate.sample_bytes);
    assert_eq!(270_400 + (4 * 1024 * 1024), estimate.estimated_bytes);
}

#[test]
fn 複数の音声トラックを合算する() {
    let index = small_with(1_000, 2, 400);

    let audio_tracks: Vec<_> = index.audio_tracks().collect();
    let estimate = CapacityEstimator::estimate_clip(
        uuid::Uuid::new_v4(),
        index.video(),
        0,
        16000,
        &audio_tracks,
    );

    assert_eq!(250_000 + (2 * 19_600), estimate.sample_bytes);
}

#[test]
fn 管理余裕は2パーセントが4mibを超えると2パーセントになる() {
    let sample_bytes: i64 = 300 * 1024 * 1024; // 314,572,800

    assert_eq!(
        sample_bytes + 6_291_456,
        CapacityEstimator::estimate_bytes(sample_bytes)
    );
}

#[test]
fn 管理余裕はsampleバイトが小さくても4mibを下回らない() {
    assert_eq!(4 * 1024 * 1024, CapacityEstimator::estimate_bytes(0));
    assert_eq!(
        1_000 + (4 * 1024 * 1024),
        CapacityEstimator::estimate_bytes(1_000)
    );
}

#[test]
#[should_panic]
fn 負のsampleバイトを拒否する() {
    CapacityEstimator::estimate_bytes(-1);
}

#[test]
fn 全体の必要容量は合計に半端ない作業余裕を足す() {
    let index = small();
    let time_base = index.video().time_base();
    let clips = [
        CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(0),
            Some(16000),
            time_base,
        ),
        CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(16000),
            Some(32000),
            time_base,
        ),
    ];

    let estimate = CapacityEstimator::estimate_project(&index, clips.iter());

    assert_eq!(2, estimate.clips.len());
    assert_eq!(
        estimate.clips.iter().map(|c| c.sample_bytes).sum::<i64>(),
        estimate.total_sample_bytes
    );
    assert_eq!(
        estimate
            .clips
            .iter()
            .map(|c| c.estimated_bytes)
            .sum::<i64>(),
        estimate.total_estimated_bytes
    );
    assert_eq!(
        estimate.total_estimated_bytes + WORKING_MINIMUM,
        estimate.required_free_bytes
    );
}

#[test]
fn 合計が大きいときは作業余裕が5パーセントになる() {
    let index = create(vec![0], 250, 100_000_000, 1, 1);
    let time_base = index.video().time_base();
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(0),
        Some(16000),
        time_base,
    );

    let estimate = CapacityEstimator::estimate_project(&index, [clip].iter());

    let sample_bytes: i64 = (250 * 100_000_000) + 49; // 25,000,000,049
    let estimated_bytes: i64 = sample_bytes + 500_000_001; // ceil(2%)
    let working: i64 = 1_275_000_003; // ceil(5% of estimated)
    assert_eq!(sample_bytes, estimate.total_sample_bytes);
    assert_eq!(estimated_bytes, estimate.total_estimated_bytes);
    assert_eq!(estimated_bytes + working, estimate.required_free_bytes);
}

#[test]
fn 未完成と空のクリップは見積もりに数えない() {
    let index = small();
    let time_base = index.video().time_base();
    let clips = [
        CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(0),
            None,
            time_base,
        ),
        CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(32000),
            Some(32000),
            time_base,
        ),
        CutRange::new(
            uuid::Uuid::new_v4(),
            None,
            None,
            None,
            Some(0),
            Some(16000),
            time_base,
        ),
    ];

    let estimate = CapacityEstimator::estimate_project(&index, clips.iter());

    assert_eq!(1, estimate.clips.len());
}

#[test]
fn 元動画を削除した場合の純増減は同一ボリュームなら出力から元を引く() {
    assert_eq!(
        -1_728_388_311,
        CapacityEstimator::net_change_after_source_deletion(2_378_388_311, 650_000_000, true)
    );
    assert_eq!(
        650_000_000,
        CapacityEstimator::net_change_after_source_deletion(2_378_388_311, 650_000_000, false)
    );
    assert_eq!(
        0,
        CapacityEstimator::net_change_after_source_deletion(1, 1, true)
    );
}
