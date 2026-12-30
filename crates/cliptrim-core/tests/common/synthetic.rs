//! C# テストの `SyntheticRecording` の移植（docs/auto-cut-learning-plan.md §8「合成データ」）。
//!
//! 「音の急増＋ビットレート上昇」を埋め、その 8 秒前〜4 秒後（安全境界へ吸着）を正解にする。
//! 実素材と同じ形（映像 time_base 1/15360、安全境界間隔 16000 tick = 1.0417 秒）を使う。
//! 乱数は固定 seed で、同じ引数なら同じ録画になる（決定性）。
//! `DotNetRandom` が C# `System.Random`（seed 付き互換実装）と同じ列を出すので、
//! ここで作る信号は C# テスト側が作る信号とビット単位で一致する。

use cliptrim_core::learning::datetime::DateTimeOffset;
use cliptrim_core::learning::examples::{LearningExample, LearningRange, merge as merge_ranges};
use cliptrim_core::learning::grid::SegmentGrid;
use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, FEATURE_SCHEMA_VERSION,
};

use super::dotnet_random::DotNetRandom;

/// 映像 time_base（1/15360）。
pub const TICKS_PER_SECOND: i64 = 15360;

/// 安全境界の間隔（tick）。実素材と同じ約 1.0417 秒。
pub const BOUNDARY_INTERVAL: i64 = 16000;

/// 映像フレームの duration（tick）。
#[allow(dead_code)]
pub const FRAME_DURATION: i64 = 64;

/// 音声フレームの長さ（tick、映像基準）。50 ms。
pub const AUDIO_FRAME_LENGTH_PTS: i64 = 768;

/// 見せ場の何秒前から信号を上げるか（正解の開始と同じ）。
const EVENT_LEAD_SECONDS: f64 = 8.0;

/// 見せ場の何秒後まで信号を上げるか（正解の終了と同じ）。
const EVENT_LAG_SECONDS: f64 = 4.0;

/// 1 本の合成録画。
#[allow(dead_code)]
pub struct Sample {
    /// 学習例（正解ラベル付き）。
    pub example: LearningExample,
    /// 基礎信号。
    pub signals: BaseSignals,
}

/// 合成の録画を `count` 本作る。
///
/// - `count`: 本数。
/// - `seed`: 乱数の種（固定）。
/// - `seconds_per_recording`: 1 本の長さ（秒）。
/// - `random_labels`: 陰性対照。正解をランダムに振る。
pub fn create(
    count: usize,
    seed: i32,
    seconds_per_recording: f64,
    random_labels: bool,
) -> Vec<Sample> {
    let mut samples = Vec::with_capacity(count);
    for index in 0..count {
        samples.push(create_one(
            index as i32,
            seed + index as i32,
            seconds_per_recording,
            random_labels,
        ));
    }

    samples
}

/// `create(...)` の既定引数版（C# の `randomLabels: false`）。
#[allow(dead_code)]
pub fn create_simple(count: usize, seed: i32, seconds_per_recording: f64) -> Vec<Sample> {
    create(count, seed, seconds_per_recording, false)
}

/// 製品実態版: 各録画の保存範囲を末尾寄りの 1 つだけに絞る。
///
/// 製品では 1 本の録画から保存する範囲は 1 つで、2 つ以上の録画は学習に使わない。
/// リプレイ末尾のトリムなので、複数の見せ場があるときは末尾寄り（最後の）ものを
/// ユーザーが選んだことにする。信号は全イベントで立ったままなので、モデルは
/// 「末尾寄りの熱い場所を 1 つ選ぶ」という実際の判別問題を解くことになる。
/// 表示 1 件の再現率を正直に測る品質試験はこちらを使う（C# パリティ試験は
/// 入力を合わせるため `create` のまま）。
#[allow(dead_code)]
pub fn create_end_trimmed(
    count: usize,
    seed: i32,
    seconds_per_recording: f64,
    random_labels: bool,
) -> Vec<Sample> {
    let mut samples = create(count, seed, seconds_per_recording, random_labels);
    for sample in samples.iter_mut() {
        if let Some(last) = sample.example.kept_ranges.last().copied() {
            sample.example.kept_ranges = vec![last];
        }
    }
    samples
}

fn create_one(index: i32, seed: i32, seconds_per_recording: f64, random_labels: bool) -> Sample {
    let mut random = DotNetRandom::new(seed);
    let total_seconds = seconds_per_recording.max(40.0);
    let video_end_pts = (total_seconds * TICKS_PER_SECOND as f64) as i64;

    // 安全境界: 0 から BOUNDARY_INTERVAL 刻み（映像終端の手前まで）。
    let mut boundaries = Vec::new();
    let mut pts = 0i64;
    while pts < video_end_pts {
        boundaries.push(pts);
        pts += BOUNDARY_INTERVAL;
    }

    let grid = SegmentGrid::new(&boundaries, 0, video_end_pts);
    let segment_count = grid.count();
    let segment_seconds = BOUNDARY_INTERVAL as f64 / TICKS_PER_SECOND as f64;

    // ---- 見せ場（音の急増＋ビットレート上昇）----
    // 盛り上がりは「8 秒前〜4 秒後」で、それをそのまま正解の範囲にする。
    // 信号の窓も正解の範囲とそろえる（8 秒前〜4 秒後。EVENT_LEAD/LAG_SECONDS）。
    let event_count = (segment_count / 25).max(1);
    let mut events = Vec::with_capacity(event_count);
    for _ in 0..event_count {
        // 端に寄りすぎないように内側へ置く（最初と最後の見せ場は必ず内側）。
        let min: i32 = 10;
        let max = (min + 1).max(segment_count as i32 - 12);
        events.push(min + random.next_max(max - min));
    }

    events.sort();

    // 正解のセグメント範囲（8 秒前 〜 4 秒後。信号と同じ窓）。
    let mut keep_ranges = Vec::with_capacity(event_count);
    for &center in &events {
        let from_seconds = center as f64 * segment_seconds - 8.0;
        let to_seconds = center as f64 * segment_seconds + 4.0;
        let start_pts = snap_floor(&grid, from_seconds);
        let end_pts = snap_ceiling(&grid, to_seconds);
        if end_pts > start_pts {
            keep_ranges.push(LearningRange::new(start_pts, end_pts));
        }
    }

    let mut merged = merge_ranges(&keep_ranges, LearningRange::new(0, 0));

    if random_labels {
        // ---- 陰性対照: 正解をランダムに振る（信号とは無関係）----
        merged = random_ranges(&mut random, &grid, event_count);
    }

    // ---- 映像パケット統計 ----
    let mut total_bytes = vec![0i64; segment_count];
    let mut key_frame_bytes = vec![0i64; segment_count];
    let mut max_frame_bytes = vec![0i32; segment_count];
    let mut frame_count = vec![0i32; segment_count];
    let base_frame_bytes = 9000i32;

    for segment in 0..segment_count {
        let boost = if is_near_event(&events, segment, segment_seconds) {
            2.6
        } else {
            1.0
        };
        let frames = (BOUNDARY_INTERVAL / FRAME_DURATION).max(1) as i32;
        frame_count[segment] = frames;
        let bytes_per_frame = (base_frame_bytes as f64 * boost) as i32;
        key_frame_bytes[segment] = if segment % 30 == 0 {
            bytes_per_frame as i64 * 4
        } else {
            0
        };
        max_frame_bytes[segment] = (bytes_per_frame as f64 * 2.2) as i32;
        total_bytes[segment] = bytes_per_frame as i64 * frames as i64;
    }

    // ---- 音声フレーム（50 ms）----
    let audio_frames = (video_end_pts / AUDIO_FRAME_LENGTH_PTS) as usize;
    let mut frame_start_pts = vec![0i64; audio_frames];
    let mut rms_db = vec![0.0f32; audio_frames];
    let mut peak = vec![0.0f32; audio_frames];
    let mut zero_crossing = vec![0.0f32; audio_frames];
    let mut band_energy = vec![0.0f32; audio_frames * BaseSignalAudio::BAND_COUNT];
    let mut flux = vec![0.0f32; audio_frames];

    let mut previous_low_band = -60.0f64;
    for frame in 0..audio_frames {
        let seconds = frame as f64 * AUDIO_FRAME_LENGTH_PTS as f64 / TICKS_PER_SECOND as f64;
        frame_start_pts[frame] = frame as i64 * AUDIO_FRAME_LENGTH_PTS;

        let boost = if is_near_event_seconds(&events, seconds, segment_seconds) {
            1.0
        } else {
            0.0
        };
        let level = -42.0 + (boost * 22.0) + (random.next_double() * 3.0);
        rms_db[frame] = level as f32;
        peak[frame] = ((level + 46.0) / 46.0).clamp(0.02, 1.0) as f32;
        zero_crossing[frame] = (0.1 + (boost * 0.15)) as f32;

        // 帯域: 急増のときは低域〜中域を持ち上げる。
        for band in 0..BaseSignalAudio::BAND_COUNT {
            let band_offset = if band < 2 {
                boost * 8.0
            } else if band >= 4 {
                boost * 14.0
            } else {
                boost * 5.0
            };
            band_energy[(frame * BaseSignalAudio::BAND_COUNT) + band] =
                (level - 6.0 + band_offset) as f32;
        }

        // フラックス: 直前の低域との差（立ち上がりの鋭さ）。
        // C# 側は low を float で取り、previousLowBand は double。同じ型の組み合わせを再現する。
        let low = band_energy[(frame * BaseSignalAudio::BAND_COUNT) + 1] as f64;
        flux[frame] = ((low - previous_low_band) / 30.0).clamp(0.0, 1.0) as f32;
        previous_low_band = low;
    }

    let mut packet_bytes = vec![0i64; segment_count];
    for (segment, packet) in packet_bytes.iter_mut().enumerate() {
        let boost = if is_near_event(&events, segment, segment_seconds) {
            2.2
        } else {
            1.0
        };
        *packet =
            (420.0 * boost * (BOUNDARY_INTERVAL as f64 / AUDIO_FRAME_LENGTH_PTS as f64)) as i64;
    }

    let captured_at = parse_iso_fixed();

    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: TICKS_PER_SECOND as i32,
        video_end_pts,
        file_name: format!(
            "Replay 2026-11-{:02} 15-13-{:02}.mp4",
            7 + (index % 20),
            index
        ),
        directory: r"D:\obs".to_string(),
        width: 2560,
        height: 1440,
        frame_rate_numerator: 240,
        frame_rate_denominator: 1,
        captured_at,
    };

    let video = BaseSignalVideo {
        segment_count,
        total_bytes,
        key_frame_bytes,
        max_frame_bytes,
        frame_count,
    };
    let audio = BaseSignalAudio {
        segment_count,
        packet_bytes,
        frame_start_pts,
        frame_length_pts: AUDIO_FRAME_LENGTH_PTS,
        rms_db,
        peak,
        zero_crossing_rate: zero_crossing,
        band_energy_db: band_energy,
        spectral_flux: flux,
    };

    let signals = BaseSignals::new(grid, header, video, vec![audio])
        .expect("合成録画のセグメント数は必ず一致する");
    let example = LearningExample {
        source_sha256: synthetic_sha(index, random_labels),
        file_name: signals.header.file_name.clone(),
        directory: signals.header.directory.clone(),
        profile_key: r"D:\obs|Replay *".to_string(),
        feature_schema_version: FEATURE_SCHEMA_VERSION,
        kept_ranges: merged,
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: captured_at,
        updated_at: captured_at,
    };

    Sample { example, signals }
}

/// 見せ場の中心から `EVENT_LEAD_SECONDS` 秒前〜`EVENT_LAG_SECONDS` 秒後のセグメントか
/// （正解の範囲と同じ非対称の窓）。
fn is_near_event(events: &[i32], segment: usize, segment_seconds: f64) -> bool {
    let seconds = segment as f64 * segment_seconds;
    is_near_event_seconds(events, seconds, segment_seconds)
}

/// 見せ場の中心から `seconds` 秒の位置が窓に入っているか。
fn is_near_event_seconds(events: &[i32], seconds: f64, segment_seconds: f64) -> bool {
    for &center in events {
        let center_seconds = center as f64 * segment_seconds;
        if seconds >= center_seconds - EVENT_LEAD_SECONDS
            && seconds <= center_seconds + EVENT_LAG_SECONDS
        {
            return true;
        }
    }

    false
}

fn snap_floor(grid: &SegmentGrid, seconds: f64) -> i64 {
    let pts = (seconds * TICKS_PER_SECOND as f64) as i64;
    if pts <= grid.start_pts(0) {
        return grid.start_pts(0);
    }
    for i in 0..grid.count() {
        if grid.start_pts(i) >= pts {
            return grid.start_pts(i);
        }
    }

    grid.end_pts_exclusive(grid.count() - 1)
}

fn snap_ceiling(grid: &SegmentGrid, seconds: f64) -> i64 {
    let pts = (seconds * TICKS_PER_SECOND as f64) as i64;
    for i in 0..grid.count() {
        if grid.end_pts_exclusive(i) >= pts {
            return grid.end_pts_exclusive(i);
        }
    }

    grid.end_pts_exclusive(grid.count() - 1)
}

/// 陰性対照の正解: 信号と無関係にランダムな範囲を選ぶ。
fn random_ranges(
    random: &mut DotNetRandom,
    grid: &SegmentGrid,
    count: usize,
) -> Vec<LearningRange> {
    let mut ranges = Vec::with_capacity(count);
    for _ in 0..count {
        let start = random.next_range(0, (grid.count() as i32 - 2).max(1));
        let length = random.next_range(2, (3).max(grid.count() as i32 / 12));
        let end = (start + length).min(grid.count() as i32 - 1);
        if end <= start {
            continue;
        }
        ranges.push(LearningRange::new(
            grid.start_pts(start as usize),
            grid.end_pts_exclusive(end as usize),
        ));
    }

    if ranges.is_empty() {
        ranges.push(LearningRange::new(
            grid.start_pts(0),
            grid.end_pts_exclusive(3.min(grid.count() - 1)),
        ));
    }
    ranges
}

fn synthetic_sha(index: i32, random_labels: bool) -> String {
    let prefix = if random_labels { "ffff" } else { "0000" };
    format!("{prefix}{index:04x}{}", "a".repeat(56))
}

/// C# 側の `DateTimeOffset.Parse("2026-11-07T15:15:43+09:00")` と同じ時刻。
fn parse_iso_fixed() -> DateTimeOffset {
    DateTimeOffset::from_local(2026, 11, 7, 15, 15, 43, 9 * 60)
}
