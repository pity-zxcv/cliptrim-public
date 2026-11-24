//! 16bit リトルエンディアンのモノラル PCM からバケットごとのピークを作る
//! （C# `FfmpegWaveformService.BuildPeaks`）。
//!
//! サンプルごとの除算をやめ、バケットの境界を進めながら読む。
//! サンプルが属するバケットの決め方は C# と同じ
//! （floor(i / samplesPerBucket)、最後は末尾へ丸める）。

use cliptrim_core::WaveformData;

/// 波形を作る既定のサンプルレート。ピーク表示には十分で、読み取り量を抑えられる。
pub const ANALYSIS_SAMPLE_RATE: u32 = 8000;

/// 既定のバケット数。
pub const DEFAULT_BUCKET_COUNT: usize = 1000;

/// バケット数の上限（メモリと表示密度の上限）。
pub const MAXIMUM_BUCKET_COUNT: usize = 200_000;

/// s16le モノラル PCM から `bucket_count` 個のピーク（0〜1）を作る。
/// 入力が短すぎるときは None。
pub fn build_peaks(raw: &[u8], bucket_count: usize) -> Option<WaveformData> {
    if raw.len() < 2 || bucket_count == 0 {
        return None;
    }
    let sample_count = raw.len() / 2;
    if sample_count == 0 {
        return None;
    }

    let mut peaks = vec![0.0f32; bucket_count];
    let mut samples_per_bucket = sample_count as f64 / bucket_count as f64;
    if samples_per_bucket < 1.0 {
        samples_per_bucket = 1.0;
    }

    let mut bucket = 0usize;
    let mut next_boundary = samples_per_bucket;
    for i in 0..sample_count {
        if (i as f64) >= next_boundary {
            bucket += 1;
            next_boundary = (bucket + 1) as f64 * samples_per_bucket;
        }
        if bucket >= bucket_count {
            bucket = bucket_count - 1;
        }

        let sample = i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        // -32768 の絶対値が i16 に収まらないので先に i32 へ拡張する（C# と同じ）。
        let magnitude = f32::from(sample.unsigned_abs()) / 32768.0;
        if magnitude > peaks[bucket] {
            peaks[bucket] = magnitude;
        }
    }

    Some(WaveformData {
        peaks,
        bucket_count: bucket_count as i32,
    })
}
