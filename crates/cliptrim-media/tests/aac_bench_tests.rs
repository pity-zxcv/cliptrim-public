//! AAC ネイティブ復号の速度実測（並列化の判断材料）。

use std::time::Instant;

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::imaging::SymphoniaWaveformService;

fn enabled() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!("SKIP: CLIPTRIM_CI=1 では実素材を使う試験を実行しません");
        return false;
    }
    std::env::var("CLIPTRIM_MEDIA_TESTS").is_ok()
}

fn source() -> String {
    std::env::var("CLIPTRIM_REAL_SOURCE")
        .unwrap_or_else(|_| "D:/obs/Replay 2026-11-07 15-13-25.mp4".to_string())
}

#[test]
fn aac_decode_speed() {
    if !enabled() {
        return;
    }
    let src = source();
    if !std::path::Path::new(&src).is_file() {
        return;
    }
    let service = SymphoniaWaveformService::new();
    let started = Instant::now();
    let data = service
        .get(&src, 1000, &CancelToken::new())
        .expect("waveform")
        .expect("some");
    let elapsed = started.elapsed();
    eprintln!(
        "waveform decode+peaks: {:?} (buckets={})",
        elapsed, data.bucket_count
    );
}

/// 復号・リサンプルの内訳を測る。
#[test]
fn aac_decode_breakdown() {
    if !enabled() {
        return;
    }
    let src = source();
    if !std::path::Path::new(&src).is_file() {
        return;
    }
    let cancel = CancelToken::new();
    let started = Instant::now();
    let decoded =
        cliptrim_media::analysis::aac::decode_aac_to_mono(&src, 0, &cancel).expect("decode");
    let decode_elapsed = started.elapsed();
    eprintln!(
        "decode_aac_to_mono: {:?} ({} samples @ {}Hz)",
        decode_elapsed,
        decoded.samples.len(),
        decoded.sample_rate
    );

    let started = Instant::now();
    let s16 =
        cliptrim_media::analysis::aac::decode_to_s16_mono(&src, 0, 8000, &cancel).expect("s16");
    eprintln!(
        "decode_to_s16_mono(8kHz) 全体: {:?} ({} bytes)",
        started.elapsed(),
        s16.len()
    );
}

/// 狙い読み版が従来経路とビット一致し、速いことを確認する。
#[test]
fn aac_fast_decode_matches_and_is_faster() {
    if !enabled() {
        return;
    }
    let src = source();
    if !std::path::Path::new(&src).is_file() {
        return;
    }
    let cancel = CancelToken::new();

    // 両方ウォームにしてから測る
    let serial =
        cliptrim_media::analysis::aac::decode_aac_to_mono(&src, 0, &cancel).expect("serial decode");
    let fast = cliptrim_media::analysis::aac::decode_aac_to_mono_fast(&src, 0, &cancel)
        .expect("fast decode");

    assert_eq!(serial.sample_rate, fast.sample_rate, "sample_rate が違う");
    assert_eq!(
        serial.samples.len(),
        fast.samples.len(),
        "サンプル数が違う: serial={} fast={}",
        serial.samples.len(),
        fast.samples.len()
    );
    let mismatches = serial
        .samples
        .iter()
        .zip(&fast.samples)
        .filter(|(a, b)| a.to_bits() != b.to_bits())
        .count();
    eprintln!(
        "サンプル数 {} うちビット不一致 {}",
        serial.samples.len(),
        mismatches
    );
    assert_eq!(0, mismatches, "ビット一致しない");

    // 計測（ウォーム）
    let started = Instant::now();
    cliptrim_media::analysis::aac::decode_aac_to_mono(&src, 0, &cancel).expect("serial");
    let serial_ms = started.elapsed().as_millis();

    let started = Instant::now();
    cliptrim_media::analysis::aac::decode_aac_to_mono_fast(&src, 0, &cancel).expect("fast");
    let fast_ms = started.elapsed().as_millis();

    eprintln!(
        "serial {}ms vs fast {}ms（{:.1}倍速）",
        serial_ms,
        fast_ms,
        serial_ms as f64 / fast_ms.max(1) as f64
    );
    assert!(fast_ms < serial_ms, "速くなっていない");
}
