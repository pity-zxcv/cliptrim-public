//! `LearningEvalPathTests` の 1:1 移植。
//! CLI の `learn eval` が使う「保存済みの学習データを読んで学習する」経路を固定する。
//! 学習例と特徴は別々のファイルに保存されるので、SHA-256 で突き合わせ直す。

mod common;

use std::path::PathBuf;

use cliptrim_core::learning::models::{logistic, prior};
use cliptrim_core::learning::{TrainingInput, trainer};
use cliptrim_learn::convert;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{LearningExample, LearningRange};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::FEATURE_SET_VERSION;
use cliptrim_storage::paths::ClipTrimPaths;
use uuid::Uuid;

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, SegmentGrid,
};
use cliptrim_storage::dotnet_time::DateTimeOffset;
use common::helpers::core_recorded_at;

struct Fixture {
    root: PathBuf,
    examples: LearningExampleStore,
    features: FeatureStore,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join("ClipTrim.LearningEval")
            .join(Uuid::new_v4().simple().to_string());
        let paths = ClipTrimPaths::from_root(&root);
        paths.ensure_directories().expect("ensure_directories");
        let examples = LearningExampleStore::new(paths.clone()).expect("examples");
        let features = FeatureStore::new(paths.clone()).expect("features");
        Self {
            root,
            examples,
            features,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 試験用の 1 本。前半 3 セグメントを「残す」にする。
fn recording(index: i32) -> (LearningExample, BaseSignals) {
    const COUNT: usize = 6;
    const AUDIO_FRAMES: usize = 8;
    let grid = SegmentGrid::new(&[16_000, 32_000, 48_000, 64_000, 80_000], 0, 96_000);

    let mut total_bytes = vec![0i64; COUNT];
    let mut key_frame_bytes = vec![0i64; COUNT];
    let mut max_frame_bytes = vec![0i32; COUNT];
    let mut frame_count = vec![0i32; COUNT];
    for segment in 0..COUNT {
        let boost = if segment < 3 { 2.0 } else { 1.0 };
        total_bytes[segment] = (9_000.0 * boost) as i64;
        key_frame_bytes[segment] = (100.0 * boost) as i64;
        max_frame_bytes[segment] = (200.0 * boost) as i32;
        frame_count[segment] = 10;
    }

    let packet_bytes = vec![4_000i64; COUNT];
    let mut frame_start_pts = vec![0i64; AUDIO_FRAMES];
    let mut rms_db = vec![0f32; AUDIO_FRAMES];
    let mut peak = vec![0f32; AUDIO_FRAMES];
    let mut zero_crossing = vec![0f32; AUDIO_FRAMES];
    let mut band_energy = vec![0f32; AUDIO_FRAMES * BaseSignalAudio::BAND_COUNT];
    let mut spectral_flux = vec![0f32; AUDIO_FRAMES];

    for frame in 0..AUDIO_FRAMES {
        frame_start_pts[frame] = frame as i64 * 768;
        let boost = if frame < 5 { 1.0f64 } else { 0.25 };
        rms_db[frame] = (-40.0 + (10.0 * boost)) as f32;
        peak[frame] = (0.2 + (0.6 * boost)) as f32;
        zero_crossing[frame] = (0.05 * boost) as f32;
        for band in 0..BaseSignalAudio::BAND_COUNT {
            band_energy[(frame * BaseSignalAudio::BAND_COUNT) + band] =
                (-60.0 + (20.0 * boost) + band as f64) as f32;
        }

        spectral_flux[frame] = if frame == 0 {
            0.0
        } else {
            (rms_db[frame] - rms_db[frame - 1]).abs() / 20.0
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
    let captured_at = core_recorded_at();
    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: 15_360,
        video_end_pts: 96_000,
        file_name: format!("Replay 2026-11-07 15-13-{index:02}.mp4"),
        directory: r"D:\obs".to_string(),
        width: 2560,
        height: 1440,
        frame_rate_numerator: 240,
        frame_rate_denominator: 1,
        captured_at,
    };

    let signals = BaseSignals {
        grid,
        header,
        video,
        audio: vec![audio],
    };
    let sha = format!("{index:02x}").repeat(32);
    let recorded_at = DateTimeOffset::new(captured_at.utc_ticks(), 9 * 60);
    let example = LearningExample {
        seconds_per_tick: None,
        source_sha256: sha,
        file_name: signals.header.file_name.clone(),
        directory: signals.header.directory.clone(),
        profile_key: r"D:\obs|Replay *".to_string(),
        feature_schema_version: FEATURE_SET_VERSION,
        kept_ranges: vec![LearningRange::new(0, 48_000)],
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: recorded_at,
        updated_at: recorded_at,
    };

    (example, signals)
}

#[test]
fn 保存した学習例と特徴を突き合わせて学習できる() {
    let fixture = Fixture::new();
    const COUNT: i32 = 12;
    for index in 0..COUNT {
        let (example, signals) = recording(index);
        fixture.examples.save(&example).expect("save example");
        fixture
            .features
            .save(&example.source_sha256, &signals)
            .expect("save signals");
    }

    // CLI の learn eval と同じ手順で読み直す。
    let all = fixture.examples.load_all();
    let trainable: Vec<_> = all.iter().filter(|e| e.is_trainable()).cloned().collect();
    let mut paired = Vec::new();
    let mut signals_list = Vec::new();
    let mut missing = 0;
    for example in &trainable {
        match fixture.features.try_load(&example.source_sha256) {
            None => missing += 1,
            Some(stored) => {
                paired.push(example.clone());
                signals_list.push(stored);
            }
        }
    }

    assert_eq!(COUNT as usize, all.len());
    assert_eq!(COUNT as usize, trainable.len());
    assert_eq!(0, missing);
    assert_eq!(COUNT as usize, paired.len());

    // 特徴を読み直してもセグメント数が変わらない（保存形式の往復）。
    let (_, original) = recording(0);
    assert_eq!(signals_list[0].grid.count(), original.grid.count());
    assert_eq!(
        signals_list[0].header.video_time_base_denominator,
        original.header.video_time_base_denominator
    );

    let core_examples = convert::to_core_examples(&paired);
    let result = trainer::train(
        &TrainingInput::from(core_examples, signals_list),
        None,
        cliptrim_core::learning::DateTimeOffset::utc_now(),
        None,
    );
    assert!(result.is_some());

    // 指標が出ていること（0 のままだと比較表が意味を持たない）。
    let result = result.unwrap();
    let metrics = &result.model.metrics;
    assert_eq!(COUNT, metrics.recording_count);
    assert!((0.0..=1.0).contains(&metrics.clip_recall));
    assert!((0.0..=1.0).contains(&metrics.clip_precision));

    // 候補の比較表（層 A / 層 B-1）が出ていること。
    assert!(!result.candidates.is_empty());
    assert!(result.candidates.iter().any(|c| c.selected));
    assert!(
        result
            .candidates
            .iter()
            .all(|c| c.metrics.recording_count == COUNT)
    );
    assert_eq!(1, result.candidates.iter().filter(|c| c.selected).count());
}

#[test]
fn 特徴が欠けた学習例は評価から外れる() {
    let fixture = Fixture::new();
    const COUNT: i32 = 10;
    for index in 0..COUNT {
        let (example, signals) = recording(index);
        fixture.examples.save(&example).expect("save example");
        // 1 本だけ特徴を書かない（M1 の記録が途中で落ちた状態）。
        if index != 3 {
            fixture
                .features
                .save(&example.source_sha256, &signals)
                .expect("save signals");
        }
    }

    let mut paired = 0;
    let mut missing = 0;
    for example in fixture.examples.load_all() {
        if !example.is_trainable() {
            continue;
        }
        if fixture.features.try_load(&example.source_sha256).is_none() {
            missing += 1;
        } else {
            paired += 1;
        }
    }

    assert_eq!(COUNT - 1, paired);
    assert_eq!(1, missing);
}

#[test]
fn 学習から除外した録画は評価に使わない() {
    let fixture = Fixture::new();
    const COUNT: i32 = 10;
    for index in 0..COUNT {
        let (example, signals) = recording(index);
        fixture.examples.save(&example).expect("save example");
        fixture
            .features
            .save(&example.source_sha256, &signals)
            .expect("save signals");
    }

    let excluded = fixture.examples.load_all()[0].source_sha256.clone();
    fixture
        .examples
        .update(&excluded, &|current| {
            current.map(|c| LearningExample {
                excluded_from_training: true,
                updated_at: DateTimeOffset::utc_now(),
                ..c.clone()
            })
        })
        .expect("update");

    let trainable: Vec<_> = fixture
        .examples
        .load_all()
        .into_iter()
        .filter(|e| e.is_trainable())
        .collect();
    assert_eq!(COUNT as usize - 1, trainable.len());
    assert!(!trainable.iter().any(|e| e.source_sha256 == excluded));
}

#[test]
fn 学習例が足りないときの必要本数は層bの下限() {
    // CLI は Trainer.MinimumRecordingsForTraining 本に満たないと「あと N 本」を出して終わる。
    assert_eq!(
        logistic::MINIMUM_EXAMPLES,
        trainer::MINIMUM_RECORDINGS_FOR_TRAINING
    );
    const { assert!(trainer::MINIMUM_RECORDINGS_FOR_TRAINING > prior::MINIMUM_EXAMPLES) };
}
