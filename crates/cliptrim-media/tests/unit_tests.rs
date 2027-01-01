//! 合成データだけで動く試験（実ツール・実素材・CLIPTRIM_MEDIA_TESTS 不要）。
//! C# 版 `AudioFrameAnalyzerTests` / `WaveformUnitTests` /
//! `ThumbnailParsingTests`（showinfo 解析）/ `MediaToolLocatorTests.ParseVersion` の移植。

mod common;

use cliptrim_media::analysis::audio_frame::{
    BAND_COUNT, FFT_SIZE, FLOOR_DB, HOP_SAMPLES, SAMPLE_RATE, WINDOW_SAMPLES, analyze, forward,
};
use cliptrim_media::imaging::peaks::build_peaks;
use cliptrim_media::imaging::{parse_show_info, parse_show_info_frames};
use cliptrim_media::playback::ipc_request_stage;
use cliptrim_media::playback::{MpvIpcClient, ipc_request_stage as stage};
use cliptrim_media::tools::parse_version;

fn write_sample(target: &mut [u8], index: usize, value: i16) {
    target[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
}

// ---- AudioFrameAnalyzerTests ----

#[test]
fn 無音は底とpeak0になる() {
    // 4 フレーム分（0.2s）の無音。
    let raw = vec![0u8; (WINDOW_SAMPLES + HOP_SAMPLES * 3) * 2];
    let features = analyze(&raw);
    assert!(features.frame_count() > 0);
    for i in 0..features.frame_count() {
        assert!((features.rms_db[i] as f64 - FLOOR_DB).abs() < 1e-3);
        assert_eq!(features.peak[i], 0.0);
        assert_eq!(features.zero_crossing_rate[i], 0.0);
        for band in 0..BAND_COUNT {
            assert_eq!(
                features.band_energy_db[i * BAND_COUNT + band] as f64,
                FLOOR_DB
            );
        }
    }
}

/// C# 版と同じく、ハニング窓の端の影響を避けて 2 枚目以降の定常フレームを見る。
const STEADY_FRAME: usize = 1;

#[test]
fn 正弦波440hzは期待したrmsと帯域を持つ() {
    let sample_count = WINDOW_SAMPLES + HOP_SAMPLES * 3;
    let mut raw = vec![0u8; sample_count * 2];
    for i in 0..sample_count {
        let v = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / SAMPLE_RATE as f64).sin();
        write_sample(&mut raw, i, (v * 32767.0) as i16);
    }
    let features = analyze(&raw);
    assert!(features.frame_count() > STEADY_FRAME);

    // フルスケール正弦波の RMS ≈ -3.01 dBFS。
    let rms = features.rms_db[STEADY_FRAME] as f64;
    assert!(rms > -3.5 && rms < -2.5, "rms={rms}");
    assert!(features.peak[STEADY_FRAME] > 0.88 && features.peak[STEADY_FRAME] <= 1.0);

    // 帯域は 150/400/1000/2500/6000 Hz で 6 帯（C# と同じ区切り）。
    // 440 Hz は帯域 2（400〜1000）に入る。
    let energies: Vec<f32> = (0..BAND_COUNT)
        .map(|b| features.band_energy_db[STEADY_FRAME * BAND_COUNT + b])
        .collect();
    let dominant = energies
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
        .unwrap()
        .0;
    assert_eq!(dominant, 2, "energies={energies:?}");
    assert!(energies[2] - energies[1] > 20.0, "energies={energies:?}");

    // 隣接フレーム同士はほぼ同じ（定常波なのでスペクトル変化は小さい）。
    assert!(features.spectral_flux[STEADY_FRAME] < features.peak[STEADY_FRAME]);
}

#[test]
fn 帯域の境界周波数は上側の帯へ入る() {
    // C# と同じ区切りを確認する: 帯域は 0〜150 / 150〜400 / 400〜1000 /
    // 1000〜2500 / 2500〜6000 / 6000〜。境界周波数は上側（次の帯）に入る。
    for (freq, expected_band) in [
        (140.0f64, 0usize),
        (160.0, 1),
        (390.0, 1),
        (410.0, 2),
        (990.0, 2),
    ] {
        let sample_count = WINDOW_SAMPLES + HOP_SAMPLES;
        let mut raw = vec![0u8; sample_count * 2];
        for i in 0..sample_count {
            let v = (2.0 * std::f64::consts::PI * freq * i as f64 / SAMPLE_RATE as f64).sin();
            write_sample(&mut raw, i, (v * 30000.0) as i16);
        }
        let features = analyze(&raw);
        let energies: Vec<f32> = (0..BAND_COUNT)
            .map(|b| features.band_energy_db[STEADY_FRAME * BAND_COUNT + b])
            .collect();
        let dominant = energies
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        assert_eq!(dominant, expected_band, "freq={freq} energies={energies:?}");
    }
}

#[test]
fn fft32点は既知のビンに現れる() {
    // 32 点の FFT に単一周波数を入れ、対称なビンのみが立つことを確認。
    const N: usize = 32;
    let mut re = [0.0f64; N];
    let mut im = [0.0f64; N];
    // bin 4 の余弦波 → bin 4 と 28（=N-4）に 16 ずつ。
    for (i, v) in re.iter_mut().enumerate() {
        *v = (2.0 * std::f64::consts::PI * 4.0 * i as f64 / N as f64).cos();
    }
    forward(&mut re, &mut im);
    for k in 0..N {
        let magnitude = (re[k] * re[k] + im[k] * im[k]).sqrt();
        if k == 4 || k == N - 4 {
            assert!(
                (magnitude - N as f64 / 2.0).abs() < 1e-6,
                "k={k} mag={magnitude}"
            );
        } else {
            assert!(magnitude < 1e-6, "k={k} mag={magnitude}");
        }
    }
}

#[test]
fn fftのインパルスは全ビンが大きさ1() {
    const N: usize = 32;
    let mut re = [0.0f64; N];
    let mut im = [0.0f64; N];
    re[0] = 1.0;
    forward(&mut re, &mut im);
    for k in 0..N {
        let magnitude = (re[k] * re[k] + im[k] * im[k]).sqrt();
        assert!((magnitude - 1.0).abs() < 1e-6, "k={k} mag={magnitude}");
    }
}

#[test]
#[should_panic]
fn fftは2の冪でない長さを拒む() {
    let mut re = [0.0f64; 30];
    let mut im = [0.0f64; 30];
    forward(&mut re, &mut im);
}

#[test]
fn フレーム区切りはhop幅() {
    // 窓 + ホップ×2 分の入力で 3 フレームが立つ。
    let raw = vec![0u8; (WINDOW_SAMPLES + HOP_SAMPLES * 2) * 2];
    let features = analyze(&raw);
    assert_eq!(features.frame_count(), 3);
    assert_eq!(features.frame_start_samples[0], 0);
    assert_eq!(features.frame_start_samples[1], HOP_SAMPLES as i64);
    assert_eq!(features.frame_start_samples[2], (HOP_SAMPLES * 2) as i64);
}

#[test]
fn 窓に満たない入力は0フレーム() {
    let raw = vec![0u8; (WINDOW_SAMPLES - 1) * 2];
    let features = analyze(&raw);
    assert_eq!(features.frame_count(), 0);
}

#[test]
fn 定数の対応が仕様どおり() {
    assert_eq!(FFT_SIZE, WINDOW_SAMPLES);
    assert_eq!(SAMPLE_RATE, 16_000);
    assert_eq!(BAND_COUNT, 6);
    assert_eq!(FLOOR_DB, -100.0);
}

// ---- WaveformUnitTests（build_peaks） ----

#[test]
fn バケットごとの最大振幅を返す() {
    let mut raw = [0u8; 8];
    write_sample(&mut raw, 0, 1000);
    write_sample(&mut raw, 1, -500);
    write_sample(&mut raw, 2, 32767);
    write_sample(&mut raw, 3, -32768);

    let data = build_peaks(&raw, 2).unwrap();
    assert_eq!(data.bucket_count, 2);
    assert_eq!(data.peaks[0], 1000.0 / 32768.0);
    assert_eq!(data.peaks[1], 1.0);
}

#[test]
fn 空や不正な引数ではnone() {
    assert!(build_peaks(&[], 10).is_none());
    assert!(build_peaks(&[1], 10).is_none());
    assert!(build_peaks(&[0; 4], 0).is_none());
}

#[test]
fn バケット数がサンプル数より多くても落ちない() {
    let mut raw = [0u8; 4];
    write_sample(&mut raw, 0, 1234);
    write_sample(&mut raw, 1, 5678);

    let data = build_peaks(&raw, 100).unwrap();
    assert_eq!(data.bucket_count, 100);
    assert_eq!(data.peaks[0], 1234.0 / 32768.0);
    assert_eq!(data.peaks[1], 5678.0 / 32768.0);
    assert_eq!(data.peaks[2], 0.0);
}

/// 最適化前の式（サンプルごとに割り算する）そのもの。比較の正本として残す。
fn reference_peaks(raw: &[u8], bucket_count: usize) -> Vec<f32> {
    let sample_count = raw.len() / 2;
    let mut peaks = vec![0.0f32; bucket_count];
    let mut samples_per_bucket = sample_count as f64 / bucket_count as f64;
    if samples_per_bucket < 1.0 {
        samples_per_bucket = 1.0;
    }
    for i in 0..sample_count {
        let sample = i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        let magnitude = f32::from(sample.unsigned_abs()) / 32768.0;
        let mut bucket = (i as f64 / samples_per_bucket) as usize;
        if bucket >= bucket_count {
            bucket = bucket_count - 1;
        }
        if magnitude > peaks[bucket] {
            peaks[bucket] = magnitude;
        }
    }
    peaks
}

#[test]
fn 従来の式と同じ結果になる() {
    // 決定論的な疑似乱数（線形合同法）で 5000 サンプル作る。
    let sample_count = 5000usize;
    let mut raw = vec![0u8; sample_count * 2];
    let mut state = 1234u64;
    for i in 0..sample_count {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        write_sample(&mut raw, i, (state >> 33) as i16);
    }
    write_sample(&mut raw, 1234, i16::MIN);

    for buckets in [1usize, 7, 199, 200, 1000, 5000, 9999] {
        let expected = reference_peaks(&raw, buckets);
        let actual = build_peaks(&raw, buckets).unwrap();
        assert_eq!(expected, actual.peaks, "buckets={buckets}");
    }
}

// ---- ThumbnailParsingTests / ThumbnailBatchTests（showinfo 解析） ----

const REAL_SHOWINFO_LINE: &str = "[Parsed_showinfo_1 @ 00000136721af080] n:   0 pts: 144000 pts_time:9.375   duration:     64 \
    duration_time:0.00416667 fmt:bgra cl:unspecified sar:1/1 s:160x90 i:P iskey:1 type:I \
    checksum:E7CFF2B9 plane_checksum:[E7CFF2B9] mean:[160] stdev:[69.9]";

#[test]
fn showinfo出力から最初のフレーム位置とサイズを取れる() {
    let stderr = format!("{REAL_SHOWINFO_LINE}\r\n");
    let info = parse_show_info(&stderr).unwrap();
    assert!((info.seconds.unwrap() - 9.375).abs() < 1e-6);
    assert_eq!(info.width, 160);
    assert_eq!(info.height, 90);
}

#[test]
fn showinfoの複数行では最初のフレームだけ返す() {
    let second = "[Parsed_showinfo_1 @ 0x1] n:   1 pts: 144064 pts_time:9.379167 duration: 64 \
        duration_time:0.00416667 fmt:bgra s:160x90 i:P";
    let stderr = format!("{REAL_SHOWINFO_LINE}\r\n{second}\r\n");
    let info = parse_show_info(&stderr).unwrap();
    assert!((info.seconds.unwrap() - 9.375).abs() < 1e-6);
}

#[test]
fn showinfoが無ければnone() {
    assert!(parse_show_info("").is_none());
    assert!(parse_show_info("[out#0/rawvideo @ 0x1] video:56KiB audio:0KiB").is_none());
}

#[test]
fn ptsだけあってサイズが無い行でも返す() {
    let stderr = "[Parsed_showinfo_1 @ 0x1] n:0 pts: 0 pts_time:0 duration: 64";
    let info = parse_show_info(stderr).unwrap();
    assert_eq!(info.seconds, Some(0.0));
    assert_eq!(info.width, 0);
}

#[test]
fn showinfoの複数フレーム解析() {
    let stderr = "[Parsed_showinfo_1 @ 0x1] n:   0 pts: 64 pts_time:0.004167 s:160x90 i:P\n\
                  [Parsed_showinfo_1 @ 0x1] n:   1 pts: 144000 pts_time:9.375 s:160x90 i:P\n";
    let frames = parse_show_info_frames(stderr);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].pts, 64);
    assert_eq!(frames[0].width, 160);
    assert_eq!(frames[0].height, 90);
    assert_eq!(frames[1].pts, 144000);
    assert_eq!(frames[1].width, 160);
    assert_eq!(frames[1].height, 90);
}

// ---- MediaToolLocatorTests（ParseVersion） ----

#[test]
fn parse_versionの既知の形式() {
    assert_eq!(
        parse_version(
            "ffmpeg version 8.1.1-full_build-www.gyan.dev Copyright (c) 2000-2026 the FFmpeg developers"
        ),
        "8.1.1-full_build-www.gyan.dev"
    );
    assert_eq!(
        parse_version("ffprobe version 7.0.1 Copyright (c) 2007-2023"),
        "7.0.1"
    );
    assert_eq!(
        parse_version(
            "mpv v0.42.0-3-g902818753 Copyright (c) 2000-2026 mpv/MPlayer/mplayer2 projects"
        ),
        "0.42.0-3-g902818753"
    );
    assert_eq!(parse_version("mpv 0.38.0 Copyright"), "0.38.0");
    assert_eq!(parse_version(""), "");
}

#[test]
fn parse_versionは改行以降を見ない() {
    let output = "ffmpeg version 8.1.1 Copyright\r\nbuilt with gcc 15.2.0";
    assert_eq!(parse_version(output), "8.1.1");
}

// ---- MpvIpcClient（メッセージ生成） ----

#[test]
fn 段階名は日本語() {
    assert_eq!(ipc_request_stage::WRITE_LOCK, "書き込みロック待ち");
    assert_eq!(ipc_request_stage::WRITE, "パイプ書き込み");
    assert_eq!(ipc_request_stage::RESPONSE, "応答待ち");
    assert_eq!(stage::ALL.len(), 3);
}

#[test]
fn 期限切れメッセージは段階名を日本語で含む() {
    let message = MpvIpcClient::build_timeout_message(
        ipc_request_stage::RESPONSE,
        std::time::Duration::from_millis(400),
        "[\"get_property\",\"time-pos\"]",
    );
    assert!(
        message.contains(ipc_request_stage::RESPONSE),
        "message={message}"
    );
    assert!(message.contains("mpv"), "message={message}");
    assert!(message.starts_with("mpv が "), "message={message}");
}

// ---- MediaIndexCache（BOM 付き UTF-8 の読み取り）----

#[test]
fn probe_cache_with_utf8_bom_still_reads() {
    // BOM 付き UTF-8 で書き換えられたキャッシュも読める（C# File.ReadAllText と同じ扱い）。
    use cliptrim_media::cache::{MediaIndexCache, MediaToolIdentity, PROBE_SCHEMA};
    use cliptrim_media::win32;

    let dir = common::TempDir::new("cache-bom");
    let source_path = dir.combine("source.bin");
    std::fs::write(&source_path, vec![0x5au8; 64]).unwrap();
    let identity = win32::read(&source_path.to_string_lossy()).unwrap();
    let tool = MediaToolIdentity {
        path: r"C:\tools\ffprobe.exe".to_string(),
        size: 123,
        last_write_utc_ticks: 456,
    };
    let cache =
        MediaIndexCache::create_default(Some(&dir.combine("cache").to_string_lossy())).unwrap();
    cache.try_write_probe(
        &identity,
        &tool,
        "{\"format\":{},\"streams\":[]}",
        "ffprobe",
        "8.1.1",
        None,
    );

    let key = MediaIndexCache::compute_key(&identity, &tool, PROBE_SCHEMA);
    let cache_path = cache.directory().join(format!("{key}.probe.json"));
    let mut bytes = std::fs::read(&cache_path).unwrap();
    bytes.splice(0..0, [0xEF, 0xBB, 0xBF]);
    std::fs::write(&cache_path, &bytes).unwrap();

    let (document, reason) = cache.try_read_probe(&identity, &tool);
    assert!(document.is_some(), "reason={reason:?}");
}

#[test]
fn format_seconds_preserves_sign() {
    use cliptrim_core::TimeBase;
    use cliptrim_media::export::format_seconds;

    let time_base = TimeBase::new(1, 1000).unwrap();
    assert_eq!("-0.5", format_seconds(-500, time_base, false));
    assert_eq!("-1", format_seconds(-1000, time_base, false));
    assert_eq!("-0.5", format_seconds(-500, time_base, true));
    assert_eq!("0.5", format_seconds(500, time_base, false));
    assert_eq!("0.5", format_seconds(500, time_base, true));

    // 割り切れない負数: round_up=true は +∞ 方向（切り上げ）、false は -∞ 方向（切り下げ）。
    let thirds = TimeBase::new(1, 3).unwrap();
    assert_eq!("-0.3333333334", format_seconds(-1, thirds, false));
    assert_eq!("-0.3333333333", format_seconds(-1, thirds, true));
    assert_eq!("0.3333333333", format_seconds(1, thirds, false));
    assert_eq!("0.3333333334", format_seconds(1, thirds, true));
}

#[test]
fn ffprobe_json_skip_samples_reads_side_data_list() {
    use cliptrim_media::export::packets::parse_packets;

    let json = r#"{"packets":[{"stream_index":1,"pts":-1024,"dts":-1024,"duration":1024,"pos":100,"size":50,"flags":"K_","side_data_list":[{"side_data_type":"Skip Samples","skip_samples":1024}]}]}"#;
    let packets = parse_packets(json);
    assert_eq!(1, packets.len());
    assert_eq!(1024, packets[0].skip_samples);
}
