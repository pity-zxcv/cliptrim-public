//! 録画ごとの信号の水準が違っても特徴量が壊れないことの回帰試験
//! （docs/implementation-notes.md §0r）。C# `CrossRecordingFeatureTests` の移植。
//!
//! 合成データで学習した層 B-1（ロジスティック回帰）を実素材に当てると提案が
//! 0 件になった。原因は、キーフレーム比・最大フレーム比・無音率・帯域比・
//! 音声レートが生の値のまま特徴量に入り、文脈の窓にも生信号が流れていたこと。
//!
//! ここでは (1) 水準が違う同じ形の録画で特徴量が一致すること、
//! (2) 合成で学習したモデルが実素材のような水準の録画にも提案を出すこと、
//! (3) 復号の w_keep が「捨てる側」のコストに掛かること、を固定する。

mod common;

use cliptrim_core::learning::datetime::DateTimeOffset;
use cliptrim_core::learning::decoder::{self, DecoderParameters};
use cliptrim_core::learning::features::{self, feature_count, feature_names};
use cliptrim_core::learning::grid::SegmentGrid;
use cliptrim_core::learning::models::PositionPrior;
use cliptrim_core::learning::trainer::{self, TrainerOptions, TrainingInput};
use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, TrainedModelKind,
};

use common::synthetic;

#[test]
fn 信号の水準だけ違う録画は同じ特徴量になる() {
    // 形は同じで水準だけ違う 2 本（コーデック設定・音量・画質が違う録画を模す）。
    // 信号系はすべて録画内で正規化されるので、特徴量は一致しなければならない。
    let a = shaped_recording(1.0);
    let b = shaped_recording(2.0);

    let features_a = features::build(&a);
    let features_b = features::build(&b);

    assert_eq!(features_a.segment_count(), features_b.segment_count());
    let names = feature_names();
    for segment in 0..features_a.segment_count() {
        let row_a = features_a.row(segment);
        let row_b = features_b.row(segment);
        for column in 0..feature_count() {
            assert!(
                (row_a[column] - row_b[column]).abs() < 1e-3,
                "seg{segment} {}: {} vs {}",
                names[column],
                row_a[column],
                row_b[column]
            );
        }
    }
}

#[test]
fn 合成で学習したモデルは実素材のような水準の録画でも提案を出す() {
    // 0r の再現条件: 合成データで学習した層 B-1 を実素材に当てると確率が全域 0 になり
    // 提案が 0 件だった。修正後は、録画内で相対的に目立つ見せ場があれば提案が出る。
    let samples = synthetic::create(30, 777, 120.0, false);
    let options = TrainerOptions {
        enable_boosted_trees: false,
        ..TrainerOptions::default()
    };
    let result = trainer::train(
        &TrainingInput::from(
            samples.iter().map(|s| s.example.clone()).collect(),
            samples.iter().map(|s| s.signals.clone()).collect(),
        ),
        None,
        now(),
        Some(&options),
    )
    .expect("学習が成功する");
    assert_eq!(TrainedModelKind::Logistic, result.model.kind);

    let real = real_shaped_recording();
    let feature = features::build(&real);
    let seconds_per_tick = real.header.video_time_base_numerator as f64
        / real.header.video_time_base_denominator as f64;

    let prior = PositionPrior::train(
        &samples
            .iter()
            .map(|s| s.example.clone())
            .collect::<Vec<_>>(),
        &samples
            .iter()
            .map(|s| s.signals.clone())
            .collect::<Vec<_>>(),
    )
    .with_preferred_anchor(result.model.anchor);
    let probabilities = result.model.score(&feature, &prior, seconds_per_tick);
    let ranges = decoder::decode_ranges(&feature, &probabilities, &result.model.decoder);

    let max_probability = probabilities.iter().copied().fold(f64::NAN, f64::max);
    assert!(
        max_probability >= result.model.decoder.keep_threshold,
        "実素材のような録画で最大確率がしきい値未満: max={max_probability:.4}"
    );
    assert!(!ranges.is_empty(), "実素材のような録画で提案が 0 件");
}

#[test]
fn w_keepは捨てる側のコストを上げて取りこぼしを減らす() {
    // 「残すべきものを捨てる側のコストに w_keep を掛ける」（計画書 §5.4）。
    // 逆（残す側に掛ける）だと、迷う区間をより強く捨てる＝取りこぼしが増える。
    // p = 0.45（捨て気味だが保留したい領域）が一様に続くとき、w_keep = 2 なら残るはず。
    let signals = flat_recording(40);
    let feature = features::build(&signals);
    let probabilities = vec![0.45; feature.segment_count()];

    let parameters = DecoderParameters {
        on_penalty: 0.5,
        off_penalty: 0.5,
        keep_weight: 2.0,
        keep_threshold: 0.35,
        minimum_length_seconds: 0.0,
        maximum_clip_count: 10,
        merge_gap_seconds: 0.0,
    };

    let mask = decoder::decode(&feature, &probabilities, &parameters);

    let kept = mask.iter().filter(|&&v| v).count();
    assert!(
        kept > mask.len() / 2,
        "w_keep = 2 が『残す』側に掛かっているとこの確率では捨てられてしまう"
    );
}

// ---- 録画の合成ヘルパー（C# 側のプライベート関数と同じ形）----

/// 「形は同じ・水準だけ違う」録画を作る。level = 1 が基準、2 でコーデック設定
/// （バイト数・キーフレーム比・最大フレーム比・無音率・帯域比・音声レート・音量）の
/// 水準が全部違う素材になる。
fn shaped_recording(level: f64) -> BaseSignals {
    const SEGMENT_COUNT: usize = 24;
    let grid = make_grid(SEGMENT_COUNT);

    let mut total_bytes = vec![0i64; SEGMENT_COUNT];
    let mut key_bytes = vec![0i64; SEGMENT_COUNT];
    let mut max_frame = vec![0i32; SEGMENT_COUNT];
    let frames = vec![250i32; SEGMENT_COUNT];
    let mut packets = vec![0i64; SEGMENT_COUNT];
    let mut silent_frames = vec![0i32; SEGMENT_COUNT];
    let mut band_low = vec![0.0f64; SEGMENT_COUNT];
    let mut band_high = vec![0.0f64; SEGMENT_COUNT];

    for i in 0..SEGMENT_COUNT {
        // 録画内で変化する「形」。level で水準だけずらす（形は変えない）。
        let shape = 1.0 + (i % 3) as f64 * 0.4 + (i % 7) as f64 * 0.05;
        let key_share = 0.02 + (i % 5) as f64 * 0.02 + (level - 1.0) * 0.28;
        let max_share = 0.10 + (i % 4) as f64 * 0.06 + (level - 1.0) * 0.15;

        total_bytes[i] = (20_000_000.0 * shape * level) as i64;
        key_bytes[i] = (total_bytes[i] as f64 * key_share) as i64;
        max_frame[i] = (total_bytes[i] as f64 * max_share / 250.0) as i32;
        packets[i] = (900.0 * (1.0 + (i % 2) as f64 * 0.7) * level * 40.0) as i64;
        silent_frames[i] = ((i % 3) * 5) as i32 + ((level - 1.0) * 5.0) as i32; // 無音率 +0.25 の形保存シフト
        band_low[i] = 0.25 + (i % 3) as f64 * 0.1 + (level - 1.0) * 0.15;
        band_high[i] = 0.20 + (i % 2) as f64 * 0.05;
    }

    // 音量も +15 dB だけずらす（無音・非無音どちらも動かして「形」を保つ）。
    let audio = make_audio(
        SEGMENT_COUNT,
        &packets,
        &silent_frames,
        &band_low,
        &band_high,
        Some(-35.0 + (level - 1.0) * 15.0),
        -80.0 + (level - 1.0) * 15.0,
        20,
        None,
    );
    let video = BaseSignalVideo {
        segment_count: SEGMENT_COUNT,
        total_bytes,
        key_frame_bytes: key_bytes,
        max_frame_bytes: max_frame,
        frame_count: frames,
    };
    BaseSignals::new(grid.clone(), header(&grid), video, vec![audio])
        .expect("セグメント数が一致する")
}

/// 実素材のような信号（合成とは別の水準・分布）で、録画内に局所的な音声の山が
/// 2 箇所ある録画。OBS の実測値（RMS 中央 -52 dB・無音率 5 割・VBR 音声・
/// 裾の重い最大フレーム比）を模す。
fn real_shaped_recording() -> BaseSignals {
    const SEGMENT_COUNT: usize = 69;
    let grid = make_grid(SEGMENT_COUNT);

    let mut total_bytes = vec![0i64; SEGMENT_COUNT];
    let mut key_bytes = vec![0i64; SEGMENT_COUNT];
    let mut max_frame = vec![0i32; SEGMENT_COUNT];
    let frames = vec![250i32; SEGMENT_COUNT];
    let mut packets = vec![0i64; SEGMENT_COUNT];
    let mut silent_frames = vec![0i32; SEGMENT_COUNT];
    let mut band_low = vec![0.0f64; SEGMENT_COUNT];
    let mut band_high = vec![0.0f64; SEGMENT_COUNT];
    let mut rms_db = vec![0.0f64; SEGMENT_COUNT];

    let events = [12i32, 38];
    for i in 0..SEGMENT_COUNT {
        // 実素材: VBR なのでばらつきが大きい。見せ場でわずかに上がる。
        let boost = if events.iter().any(|&e| (i as i32 - e).abs() <= 7) {
            1.6
        } else {
            1.0
        };
        total_bytes[i] = (600000.0 * (1.0 + (i % 5) as f64 * 0.35) * boost) as i64;
        key_bytes[i] = (total_bytes[i] as f64 * (if i % 2 == 0 { 0.42 } else { 0.03 })) as i64;
        // 最大フレーム比は裾が重い（ほとんど 1 倍台、たまに数十倍）。
        max_frame[i] = if i % 17 == 0 {
            (total_bytes[i] as f64 * 0.9 / 250.0) as i32
        } else {
            (total_bytes[i] as f64 * (0.01 + (i % 3) as f64 * 0.005) / 250.0) as i32
        };
        packets[i] = (1500.0 * (1.0 + (i % 4) as f64 * 0.9) * boost) as i64;
        silent_frames[i] = if boost > 1.0 { 4 } else { 12 };
        band_low[i] = if boost > 1.0 {
            0.45
        } else {
            0.62 + (i % 2) as f64 * 0.04
        };
        band_high[i] = if boost > 1.0 { 0.25 } else { 0.08 };
        rms_db[i] = if boost > 1.0 {
            -30.0
        } else {
            -42.0 + (i % 4) as f64 * 2.0
        };
    }

    let audio = make_audio(
        SEGMENT_COUNT,
        &packets,
        &silent_frames,
        &band_low,
        &band_high,
        None,
        -75.0,
        20,
        Some(&rms_db),
    );
    let video = BaseSignalVideo {
        segment_count: SEGMENT_COUNT,
        total_bytes,
        key_frame_bytes: key_bytes,
        max_frame_bytes: max_frame,
        frame_count: frames,
    };
    BaseSignals::new(grid.clone(), header(&grid), video, vec![audio])
        .expect("セグメント数が一致する")
}

/// 全部同じ信号の録画（復号の単体試験用）。
fn flat_recording(segment_count: usize) -> BaseSignals {
    let grid = make_grid(segment_count);
    let total_bytes = vec![10000i64; segment_count];
    let key_bytes = vec![500i64; segment_count];
    let max_frame = vec![200i32; segment_count];
    let frames = vec![250i32; segment_count];
    let packets = vec![2000i64; segment_count];
    let audio = make_audio(
        segment_count,
        &packets,
        &vec![0i32; segment_count],
        &vec![0.4f64; segment_count],
        &vec![0.1f64; segment_count],
        Some(-35.0),
        -80.0,
        20,
        None,
    );
    let video = BaseSignalVideo {
        segment_count,
        total_bytes,
        key_frame_bytes: key_bytes,
        max_frame_bytes: max_frame,
        frame_count: frames,
    };
    BaseSignals::new(grid.clone(), header(&grid), video, vec![audio])
        .expect("セグメント数が一致する")
}

fn make_grid(segment_count: usize) -> SegmentGrid {
    let interval = synthetic::BOUNDARY_INTERVAL;
    let boundaries: Vec<i64> = (0..segment_count as i64).map(|i| i * interval).collect();
    SegmentGrid::new(&boundaries, 0, segment_count as i64 * interval)
}

fn header(grid: &SegmentGrid) -> BaseSignalHeader {
    BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: synthetic::TICKS_PER_SECOND as i32,
        video_end_pts: grid.end_pts_exclusive(grid.count() - 1),
        file_name: "Replay 2026-11-04 17-54-47.mp4".to_string(),
        directory: r"D:\obs".to_string(),
        width: 2560,
        height: 1440,
        frame_rate_numerator: 240,
        frame_rate_denominator: 1,
        captured_at: DateTimeOffset::from_local(2026, 11, 4, 17, 54, 47, 9 * 60),
    }
}

/// セグメントごとの指定値（無音フレーム数・帯域比・音量）から音声フレームを作る。
/// 無音率ではなく無音フレーム数で指定するのは、セグメントあたりのフレーム数に
/// 依らず「無音率の水準差」が一定になるようにするため。
///
/// `frames_per_segment` は 1 セグメントのフレーム数（800 tick で 20 なら境界と一致）。
#[allow(clippy::too_many_arguments)]
fn make_audio(
    segment_count: usize,
    packets: &[i64],
    silent_frames: &[i32],
    band_low: &[f64],
    band_high: &[f64],
    loud_db: Option<f64>,
    silent_db: f64,
    frames_per_segment: usize,
    loud_db_per_segment: Option<&[f64]>,
) -> BaseSignalAudio {
    let frame_length = synthetic::BOUNDARY_INTERVAL / frames_per_segment as i64;
    let frame_count = frames_per_segment * segment_count;

    let mut starts = vec![0i64; frame_count];
    let mut rms = vec![0.0f32; frame_count];
    let mut peak = vec![0.0f32; frame_count];
    let mut zcr = vec![0.0f32; frame_count];
    let mut bands = vec![0.0f32; frame_count * BaseSignalAudio::BAND_COUNT];
    let mut flux = vec![0.0f32; frame_count];

    for frame in 0..frame_count {
        let segment = frame / frames_per_segment;
        let index_in_segment = frame % frames_per_segment;
        starts[frame] = frame as i64 * frame_length;

        let silent = (index_in_segment as i32) < silent_frames[segment];
        let level_db = if silent {
            silent_db
        } else if let Some(per_segment) = loud_db_per_segment {
            per_segment[segment].max(-45.0)
        } else {
            loud_db.unwrap_or(-35.0)
        };

        rms[frame] = level_db as f32;
        peak[frame] = ((level_db + 50.0) / 50.0).clamp(0.02, 1.0) as f32;
        zcr[frame] = 0.1;
        flux[frame] = 0.05;

        // 帯域比: 低域（0-1）・高域（4-5）のシェアを dB で再現する。
        let low_share = band_low[segment].clamp(0.05, 0.9);
        let high_share = band_high[segment].clamp(0.02, 0.9);
        let mid_share = (1.0 - low_share - high_share).max(0.05);
        let base_level = level_db - 3.0;
        for band in 0..BaseSignalAudio::BAND_COUNT {
            let share = if band < 2 {
                low_share / 2.0
            } else if band >= 4 {
                high_share / 2.0
            } else {
                mid_share / 2.0
            };
            bands[(frame * BaseSignalAudio::BAND_COUNT) + band] =
                (base_level + 10.0 * share.max(1e-6).log10()) as f32;
        }
    }

    BaseSignalAudio {
        segment_count,
        packet_bytes: packets.to_vec(),
        frame_start_pts: starts,
        frame_length_pts: frame_length,
        rms_db: rms,
        peak,
        zero_crossing_rate: zcr,
        band_energy_db: bands,
        spectral_flux: flux,
    }
}

/// C# テストの `Now`（2026-11-13 09:00 +09:00 → UTC 00:00）。
fn now() -> DateTimeOffset {
    DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60)
}
