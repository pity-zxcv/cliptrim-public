//! C# `TestMedia` の移植。実素材（D:\obs\Replay 2026-11-07 15-13-25.mp4）の数値に
//! 合わせた合成索引。実ファイルは読まない。
//! 映像 time_base 1/15360、1フレーム64 tick、安全境界間隔16000 tick（250フレーム）、
//! 42976フレーム、172境界。音声 AAC-LC 48kHz、1 access unit 1024 サンプル、
//! time_base 1/48000。movie timescale 1/384000。

#![allow(dead_code)]

use cliptrim_core::{
    AudioStreamInfo, PacketEntry, PacketFlags, PacketIndex, PacketTrack, SourceIdentity,
    StreamDescriptor, StreamKind, TimeBase, Timestamp, VideoStreamInfo, rescale,
};

pub const VIDEO_TICKS_PER_SECOND: i64 = 15360;
pub const FRAME_DURATION: i64 = 64;
pub const BOUNDARY_INTERVAL: i64 = 16000;
pub const REAL_FRAME_COUNT: i32 = 42976;
pub const REAL_BOUNDARY_COUNT: i64 = 172;
pub const AUDIO_SAMPLE_RATE: i32 = 48000;
pub const AUDIO_UNIT_SAMPLES: i64 = 1024;
pub const REAL_AUDIO_UNIT_COUNT: i32 = 8394;

pub fn video_time_base() -> TimeBase {
    TimeBase::new(1, 15360).unwrap()
}

pub fn audio_time_base() -> TimeBase {
    TimeBase::new(1, 48000).unwrap()
}

pub fn movie_time_base() -> TimeBase {
    TimeBase::new(1, 384000).unwrap()
}

/// 実素材の10.20秒・20.10秒を映像 tick にした値。
pub const REQUESTED_IN_PTS: i64 = 156672; // 10.20s * 15360
pub const REQUESTED_OUT_PTS: i64 = 308736; // 20.10s * 15360

/// 仕様の fixture: Sin = 144000 (9.375s)、Sout = 320000 (20.833333...s)、2750フレーム。
pub const EXPECTED_START_PTS: i64 = 144000;
pub const EXPECTED_END_PTS: i64 = 320000;
pub const EXPECTED_FRAME_COUNT: i32 = 2750;

/// 実素材と同じ形の索引（C# `TestMedia.Real`）。
pub fn real() -> PacketIndex {
    create(real_boundaries(), REAL_FRAME_COUNT, 55_000, 1, 420)
}

pub fn real_boundaries() -> Vec<i64> {
    (0..REAL_BOUNDARY_COUNT)
        .map(|i| i * BOUNDARY_INTERVAL)
        .collect()
}

/// 小さい索引。境界 0,16000,...,80000、1300フレーム（映像終端 83200）。
/// 最後の GOP は 80000〜83200 の 50 フレーム。
pub fn small() -> PacketIndex {
    small_with(1_000, 1, 400)
}

pub fn small_with(
    video_packet_bytes: i64,
    audio_track_count: i32,
    audio_packet_bytes: i64,
) -> PacketIndex {
    create(
        vec![0, 16000, 32000, 48000, 64000, 80000],
        1300,
        video_packet_bytes,
        audio_track_count,
        audio_packet_bytes,
    )
}

/// 境界のない索引（C# `WithoutBoundaries`）。
pub fn without_boundaries() -> PacketIndex {
    create(vec![], 1300, 1_000, 1, 400)
}

/// C# `TestMedia.Create`。
pub fn create(
    boundaries: Vec<i64>,
    video_frame_count: i32,
    video_packet_bytes: i64,
    audio_track_count: i32,
    audio_packet_bytes: i64,
) -> PacketIndex {
    let boundary_set: std::collections::HashSet<i64> = boundaries.iter().copied().collect();
    let video_packets: Vec<PacketEntry> = (0..video_frame_count)
        .map(|i| {
            let pts = i as i64 * FRAME_DURATION;
            let flags = if boundary_set.contains(&pts) {
                PacketFlags::KEY
            } else {
                PacketFlags::empty()
            };
            PacketEntry {
                ordinal: i,
                pts,
                dts: pts,
                duration: FRAME_DURATION,
                file_offset: i as i64 * video_packet_bytes,
                size: video_packet_bytes as i32,
                flags: flags.raw(),
            }
        })
        .collect();

    let video_end = video_frame_count as i64 * FRAME_DURATION;
    let video_descriptor = StreamDescriptor {
        index: 0,
        kind: StreamKind::Video,
        codec_name: "hevc".to_string(),
        codec_tag: "hev1".to_string(),
        time_base: video_time_base(),
        duration_ticks: Some(video_end),
        codec_config_hash: "sha256:video".to_string(),
        video: Some(VideoStreamInfo {
            width: 2560,
            height: 1440,
            coded_width: 2560,
            coded_height: 1440,
            pixel_format: "yuv420p".to_string(),
            profile: "Main".to_string(),
            level: Some(153),
            color_range: "tv".to_string(),
            color_space: "bt709".to_string(),
            color_transfer: "bt709".to_string(),
            color_primaries: "bt709".to_string(),
            sample_aspect_ratio: "1:1".to_string(),
            display_aspect_ratio: "16:9".to_string(),
            has_b_frames: false,
            average_frame_rate: "240/1".to_string(),
            extradata_size: 1234,
        }),
        audio: None,
        language: None,
        handler_name: Some("VideoHandler".to_string()),
        is_default: true,
    };

    let mut tracks = vec![PacketTrack::new(video_descriptor, video_packets)];

    let audio_end = rescale(video_end, video_time_base(), audio_time_base()).unwrap();
    for track_index in 0..audio_track_count {
        let mut audio_packets = Vec::new();
        let mut ordinal = 0i64;
        while ordinal * AUDIO_UNIT_SAMPLES < audio_end {
            let pts = ordinal * AUDIO_UNIT_SAMPLES;
            audio_packets.push(PacketEntry {
                ordinal: ordinal as i32,
                pts,
                dts: pts,
                duration: AUDIO_UNIT_SAMPLES,
                file_offset: ordinal * audio_packet_bytes,
                size: audio_packet_bytes as i32,
                flags: PacketFlags::KEY.raw(),
            });
            ordinal += 1;
        }

        let stream_index = 1 + track_index;
        let audio_descriptor = StreamDescriptor {
            index: stream_index,
            kind: StreamKind::Audio,
            codec_name: "aac".to_string(),
            codec_tag: "mp4a".to_string(),
            time_base: audio_time_base(),
            duration_ticks: Some(audio_end),
            codec_config_hash: format!("sha256:audio{track_index}"),
            video: None,
            audio: Some(AudioStreamInfo {
                sample_rate: AUDIO_SAMPLE_RATE,
                channels: 2,
                channel_layout: "stereo".to_string(),
                profile: "LC".to_string(),
                initial_padding: None,
            }),
            language: Some("und".to_string()),
            handler_name: Some("SoundHandler".to_string()),
            is_default: track_index == 0,
        };
        tracks.push(PacketTrack::new(audio_descriptor, audio_packets));
    }

    PacketIndex::new(source(), tracks, boundaries, movie_time_base()).unwrap()
}

/// 分子が 1 でない time_base（例 1001/30000）を持つ索引（C# `WithTimeBases`）。
/// 映像は 1 フレーム = `video_frame_duration` tick、音声は 1 access unit = 1024 サンプル。
pub fn with_time_bases(
    video_time_base: TimeBase,
    audio_time_base: TimeBase,
    video_frame_count: i32,
    video_frame_duration: i64,
    audio_unit_count: i32,
) -> PacketIndex {
    let video_packets: Vec<PacketEntry> = (0..video_frame_count)
        .map(|i| {
            let pts = i as i64 * video_frame_duration;
            PacketEntry {
                ordinal: i,
                pts,
                dts: pts,
                duration: video_frame_duration,
                file_offset: i as i64 * 1000,
                size: 1000,
                flags: PacketFlags::KEY.raw(),
            }
        })
        .collect();

    let video_end = video_frame_count as i64 * video_frame_duration;
    let video_descriptor = StreamDescriptor {
        index: 0,
        kind: StreamKind::Video,
        codec_name: "hevc".to_string(),
        codec_tag: "hev1".to_string(),
        time_base: video_time_base,
        duration_ticks: Some(video_end),
        codec_config_hash: "sha256:video".to_string(),
        video: Some(VideoStreamInfo {
            width: 2560,
            height: 1440,
            coded_width: 2560,
            coded_height: 1440,
            pixel_format: "yuv420p".to_string(),
            profile: "Main".to_string(),
            level: Some(153),
            color_range: "tv".to_string(),
            color_space: "bt709".to_string(),
            color_transfer: "bt709".to_string(),
            color_primaries: "bt709".to_string(),
            sample_aspect_ratio: "1:1".to_string(),
            display_aspect_ratio: "16:9".to_string(),
            has_b_frames: false,
            average_frame_rate: "30/1".to_string(),
            extradata_size: 1234,
        }),
        audio: None,
        language: None,
        handler_name: Some("VideoHandler".to_string()),
        is_default: true,
    };

    let audio_packets: Vec<PacketEntry> = (0..audio_unit_count)
        .map(|ordinal| {
            let pts = ordinal as i64 * AUDIO_UNIT_SAMPLES;
            PacketEntry {
                ordinal,
                pts,
                dts: pts,
                duration: AUDIO_UNIT_SAMPLES,
                file_offset: ordinal as i64 * 400,
                size: 400,
                flags: PacketFlags::KEY.raw(),
            }
        })
        .collect();

    let audio_descriptor = StreamDescriptor {
        index: 1,
        kind: StreamKind::Audio,
        codec_name: "aac".to_string(),
        codec_tag: "mp4a".to_string(),
        time_base: audio_time_base,
        duration_ticks: Some(audio_unit_count as i64 * AUDIO_UNIT_SAMPLES),
        codec_config_hash: "sha256:audio".to_string(),
        video: None,
        audio: Some(AudioStreamInfo {
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: 2,
            channel_layout: "stereo".to_string(),
            profile: "LC".to_string(),
            initial_padding: None,
        }),
        language: Some("und".to_string()),
        handler_name: Some("SoundHandler".to_string()),
        is_default: true,
    };

    let tracks = vec![
        PacketTrack::new(video_descriptor, video_packets),
        PacketTrack::new(audio_descriptor, audio_packets),
    ];
    let boundaries: Vec<i64> = (0..video_end)
        .step_by((30 * video_frame_duration) as usize)
        .collect();

    PacketIndex::new(source(), tracks, boundaries, movie_time_base()).unwrap()
}

/// C# `TestMedia.Source`。
pub fn source() -> SourceIdentity {
    SourceIdentity::new(
        r"D:\obs\Replay 2026-11-07 15-13-25.mp4",
        "volume-serial",
        "file-id",
        2_378_388_311,
        // 2026-11-07T15:15:43+09:00 = 2026-11-07T06:15:43Z
        Timestamp::from_utc_ticks(639_296_289_430_000_000),
        // 2026-11-10T12:00:00+09:00 = 2026-11-10T03:00:00Z
        Timestamp::from_utc_ticks(639_298_764_000_000_000),
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
    )
}

// 学習試験（R1b）の共通ヘルパー: C# System.Random 互換と合成録画
pub mod dotnet_random;
pub mod synthetic;
