//! `learn` 系の結合試験で共有する学習データの種まき道具。
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, SegmentGrid,
};
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{LearningExample, LearningRange};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::FEATURE_SET_VERSION;
use cliptrim_storage::paths::ClipTrimPaths;

/// `dir` 直下の学習領域に学習例と特徴を `count` 本ずつ書く。
pub fn seed_data(dir: &Path, count: i32) {
    let paths = ClipTrimPaths::from_root(dir);
    paths.ensure_directories().expect("ensure directories");
    let examples = LearningExampleStore::new(paths.clone()).expect("examples");
    let features = FeatureStore::new(paths).expect("features");
    for i in 0..count {
        let sha = hex_sha(i);
        examples.save(&example(&sha, i)).expect("save example");
        features.save(&sha, &signals(i)).expect("save signals");
    }
}

/// 試験用の 64 桁 hex SHA。
pub fn hex_sha(index: i32) -> String {
    format!("{index:02x}").repeat(32)
}

pub fn recorded_at() -> DateTimeOffset {
    let core = cliptrim_core::learning::DateTimeOffset::from_local(2026, 11, 7, 15, 15, 43, 9 * 60);
    DateTimeOffset::new(core.utc_ticks(), 9 * 60)
}

/// `LearningLoopTests` と同じ素材（6 セグメント・音声 12 フレーム、前半が盛り上がり）。
pub fn signals(seed: i32) -> BaseSignals {
    const COUNT: usize = 6;
    const AUDIO_FRAMES: usize = 12;
    let grid = SegmentGrid::new(&[16_000, 32_000, 48_000, 64_000, 80_000], 0, 96_000);

    let loud = if seed % 2 == 0 { 1.0 } else { 0.3 };

    let mut total_bytes = vec![0i64; COUNT];
    let mut key_frame_bytes = vec![0i64; COUNT];
    let mut max_frame_bytes = vec![0i32; COUNT];
    let mut frame_count = vec![0i32; COUNT];
    for (i, item) in total_bytes.iter_mut().enumerate() {
        let boost = if i < 3 { 2.0 } else { 1.0 };
        *item = (9_000.0 * boost * loud) as i64;
        key_frame_bytes[i] = (100.0 * boost) as i64;
        max_frame_bytes[i] = (200.0 * boost) as i32;
        frame_count[i] = 10;
    }

    let packet_bytes: Vec<i64> = (0..COUNT).map(|_| (4_000.0 * loud) as i64).collect();
    let mut frame_start_pts = vec![0i64; AUDIO_FRAMES];
    let mut rms_db = vec![0f32; AUDIO_FRAMES];
    let mut peak = vec![0f32; AUDIO_FRAMES];
    let mut zero_crossing = vec![0f32; AUDIO_FRAMES];
    let mut band_energy = vec![0f32; AUDIO_FRAMES * BaseSignalAudio::BAND_COUNT];
    let mut spectral_flux = vec![0f32; AUDIO_FRAMES];

    for f in 0..AUDIO_FRAMES {
        frame_start_pts[f] = f as i64 * 768;
        let boost = if f < 7 { 1.0f64 } else { 0.25 };
        rms_db[f] = (-40.0 + (10.0 * boost)) as f32;
        peak[f] = (0.2 + (0.6 * boost)) as f32;
        zero_crossing[f] = (0.05 * boost) as f32;
        for band in 0..BaseSignalAudio::BAND_COUNT {
            band_energy[(f * BaseSignalAudio::BAND_COUNT) + band] =
                (-60.0 + (20.0 * boost) + band as f64) as f32;
        }
        spectral_flux[f] = if f == 0 {
            0.0
        } else {
            (rms_db[f] - rms_db[f - 1]).abs() / 20.0
        };
    }

    let audio = BaseSignalAudio {
        segment_count: COUNT,
        packet_bytes,
        frame_start_pts,
        frame_length_pts: 768,
        rms_db,
        peak,
        zero_crossing_rate: zero_crossing,
        band_energy_db: band_energy,
        spectral_flux,
    };
    let video = BaseSignalVideo {
        segment_count: COUNT,
        total_bytes,
        key_frame_bytes,
        max_frame_bytes,
        frame_count,
    };
    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: 15_360,
        video_end_pts: 96_000,
        file_name: "Replay 2026-11-07 15-13-25.mp4".to_string(),
        directory: r"D:\obs".to_string(),
        width: 2560,
        height: 1440,
        frame_rate_numerator: 240,
        frame_rate_denominator: 1,
        captured_at: cliptrim_core::learning::DateTimeOffset::from_local(
            2026,
            11,
            7,
            15,
            15,
            43,
            9 * 60,
        ),
    };
    BaseSignals {
        grid,
        header,
        video,
        audio: vec![audio],
    }
}

pub fn example(sha: &str, seed: i32) -> LearningExample {
    let recorded_at = recorded_at();
    LearningExample {
        seconds_per_tick: None,
        source_sha256: sha.to_string(),
        file_name: "Replay 2026-11-07 15-13-25.mp4".to_string(),
        directory: r"D:\obs".to_string(),
        profile_key: r"D:\obs|Replay *-*-* *-*-*".to_string(),
        feature_schema_version: FEATURE_SET_VERSION,
        kept_ranges: vec![LearningRange::new(
            200_000,
            400_000 + (seed as i64 * 10_000),
        )],
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: recorded_at,
        updated_at: recorded_at.add_ms(seed as i64 * 60_000),
    }
}

/// `cliptrim learn <sub> --data-dir <dir> <extra...>` の引数列。
pub fn learn_args(sub: &str, dir: &Path, extra: &[&str]) -> Vec<String> {
    let mut list = vec![
        "learn".to_string(),
        sub.to_string(),
        "--data-dir".to_string(),
        dir.to_string_lossy().into_owned(),
    ];
    list.extend(extra.iter().map(|s| s.to_string()));
    list
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("ClipTrim.LearnDiff")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}
