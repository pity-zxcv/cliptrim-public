//! 16bit リトルエンディアンのモノラル PCM から学習用の音声フレーム特徴を作る純粋計算
//! （C# `ClipTrim.Media.Analysis.AudioFrameAnalyzer`）。
//!
//! 窓 1024 サンプル・ホップ 800 サンプル（16 kHz で 50 ms フレーム）、ハン窓、
//! 自前の radix-2 FFT。帯域は 150 / 400 / 1000 / 2500 / 6000 Hz で区切った 6 本。
//! 値は dBFS（フルスケールの正弦波が約 -3 dB）で、無音は `FLOOR_DB` に丸める。
//! 末尾の端数（1024 サンプル未満）はフレームにしない。

use std::sync::LazyLock;

use cliptrim_core::BaseSignalAudio;

/// 1 トラック分の音声フレーム特徴。`frame_start_samples` は PCM 先頭からの
/// サンプル番号。PTS への換算は呼び出し側が行う（C# `AudioFrameFeatures`）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioFrameFeatures {
    pub frame_start_samples: Vec<i64>,
    pub rms_db: Vec<f32>,
    pub peak: Vec<f32>,
    pub zero_crossing_rate: Vec<f32>,
    pub band_energy_db: Vec<f32>,
    pub spectral_flux: Vec<f32>,
}

impl AudioFrameFeatures {
    /// フレーム数。
    pub fn frame_count(&self) -> usize {
        self.frame_start_samples.len()
    }
}

/// 解析に使うサンプルレート。ffmpeg 側の `-ar` と一致させる。
pub const SAMPLE_RATE: u32 = 16_000;
/// 窓の長さ（サンプル）。
pub const WINDOW_SAMPLES: usize = 1_024;
/// ホップ幅（サンプル）。16 kHz で 50 ms。
pub const HOP_SAMPLES: usize = 800;
/// FFT の点数。`WINDOW_SAMPLES` と同じ。
pub const FFT_SIZE: usize = WINDOW_SAMPLES;
/// dB の下限（無音）。
pub const FLOOR_DB: f64 = -100.0;
/// 帯域の本数（`BaseSignalAudio::BAND_COUNT` と一致させる）。
pub const BAND_COUNT: usize = BaseSignalAudio::BAND_COUNT;

/// 帯域の上限周波数（最後はナイキスト）。
const BAND_UPPER_HZ: [f64; BAND_COUNT] = [
    150.0,
    400.0,
    1000.0,
    2500.0,
    6000.0,
    SAMPLE_RATE as f64 / 2.0,
];

/// ビン番号 → 帯域番号。
static BIN_BANDS: LazyLock<Vec<usize>> = LazyLock::new(|| {
    let mut bands = vec![0usize; FFT_SIZE / 2 + 1];
    for (bin, band) in bands.iter_mut().enumerate() {
        let frequency = bin as f64 * SAMPLE_RATE as f64 / FFT_SIZE as f64;
        *band = BAND_UPPER_HZ
            .iter()
            .position(|upper| frequency < *upper)
            .unwrap_or(BAND_COUNT - 1);
    }
    bands
});

/// ハン窓。毎フレーム作り直さない。
static HANN_WINDOW: LazyLock<Vec<f64>> = LazyLock::new(|| {
    (0..WINDOW_SAMPLES)
        .map(|i| {
            0.5 * (1.0
                - (2.0 * std::f64::consts::PI * i as f64 / (WINDOW_SAMPLES - 1) as f64).cos())
        })
        .collect()
});

/// PCM（16bit リトルエンディアン、モノラル）を解析する。
/// 空・短すぎる入力では空の結果を返す。
pub fn analyze(pcm16_little_endian: &[u8]) -> AudioFrameFeatures {
    let sample_count = pcm16_little_endian.len() / 2;
    if sample_count < WINDOW_SAMPLES {
        return AudioFrameFeatures::default();
    }

    let frame_count = ((sample_count - WINDOW_SAMPLES) / HOP_SAMPLES) + 1;
    let mut start_samples = Vec::with_capacity(frame_count);
    let mut rms_db = Vec::with_capacity(frame_count);
    let mut peak = Vec::with_capacity(frame_count);
    let mut zero_crossing = Vec::with_capacity(frame_count);
    let mut band_energy_db = vec![0.0f32; frame_count * BAND_COUNT];
    let mut flux = Vec::with_capacity(frame_count);

    let mut re = vec![0.0f64; FFT_SIZE];
    let mut im = vec![0.0f64; FFT_SIZE];
    let mut magnitudes = vec![0.0f64; FFT_SIZE / 2 + 1];
    let mut previous = vec![0.0f64; FFT_SIZE / 2 + 1];

    for frame in 0..frame_count {
        let start = frame * HOP_SAMPLES;
        start_samples.push(start as i64);

        // 時間領域（無窓）の統計。
        let mut sum_squares = 0.0f64;
        let mut max_magnitude = 0.0f64;
        let mut crossings = 0i32;
        let mut previous_sign = 0i32;
        for i in 0..WINDOW_SAMPLES {
            let offset = (start + i) * 2;
            let sample =
                i16::from_le_bytes([pcm16_little_endian[offset], pcm16_little_endian[offset + 1]]);
            let normalized = f64::from(sample) / 32768.0;
            sum_squares += normalized * normalized;
            let magnitude = normalized.abs();
            if magnitude > max_magnitude {
                max_magnitude = magnitude;
            }

            let sign = if sample > 0 {
                1
            } else if sample < 0 {
                -1
            } else {
                0
            };
            if sign != 0 {
                if previous_sign != 0 && sign != previous_sign {
                    crossings += 1;
                }
                previous_sign = sign;
            }

            re[i] = normalized * HANN_WINDOW[i];
            im[i] = 0.0;
        }

        let rms = (sum_squares / WINDOW_SAMPLES as f64).sqrt();
        rms_db.push(to_db(rms * rms) as f32);
        peak.push(max_magnitude as f32);
        zero_crossing.push((f64::from(crossings) / (WINDOW_SAMPLES - 1) as f64) as f32);

        // スペクトル。
        forward(&mut re, &mut im);
        let mut band_powers = [0.0f64; BAND_COUNT];
        let mut magnitude_sum = 0.0f64;
        for (bin, magnitude) in magnitudes.iter_mut().enumerate() {
            let value = (re[bin] * re[bin] + im[bin] * im[bin]).sqrt();
            *magnitude = value;
            magnitude_sum += value;
            band_powers[BIN_BANDS[bin]] += value * value;
        }

        for (band, power_sum) in band_powers.iter().enumerate() {
            // フルスケール正弦波（1 ビンに振幅 N/2）が -3 dBFS になる正規化。
            let power = 2.0 * power_sum / (FFT_SIZE as f64 * FFT_SIZE as f64);
            band_energy_db[frame * BAND_COUNT + band] = to_db(power) as f32;
        }

        flux.push(compute_flux(&magnitudes, magnitude_sum, &previous, frame == 0) as f32);

        // 次のフレームとの比較に使うのは正規化した振幅（大きさの違いを差として拾わないため）。
        if magnitude_sum > f64::EPSILON {
            for bin in 0..magnitudes.len() {
                previous[bin] = magnitudes[bin] / magnitude_sum;
            }
        } else {
            previous.fill(0.0);
        }
    }

    AudioFrameFeatures {
        frame_start_samples: start_samples,
        rms_db,
        peak,
        zero_crossing_rate: zero_crossing,
        band_energy_db,
        spectral_flux: flux,
    }
}

/// スペクトルフラックス。正規化した振幅スペクトルの前フレームとの差の
/// 二乗和の平方根（0〜1 目安）。立ち上がりの鋭さ（場面の変わり目）を測る。
fn compute_flux(
    magnitudes: &[f64],
    magnitude_sum: f64,
    previous: &[f64],
    first_frame: bool,
) -> f64 {
    if first_frame || magnitude_sum <= f64::EPSILON {
        return 0.0;
    }

    let mut sum = 0.0;
    for (bin, &magnitude) in magnitudes.iter().enumerate() {
        let current = magnitude / magnitude_sum;
        let delta = current - previous[bin];
        sum += delta * delta;
    }

    sum.sqrt().min(1.0)
}

/// パワーを dB へ。0 以下は下限へ丸める（log(0) を作らない）。
fn to_db(power: f64) -> f64 {
    if power.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return FLOOR_DB;
    }
    (10.0 * power.log10()).max(FLOOR_DB)
}

/// in-place の radix-2 FFT（ビット反転 → バタフライ）。点数は 2 のべき乗。
pub fn forward(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    if n <= 1 {
        return;
    }
    assert!(
        n.is_power_of_two(),
        "FFT の点数は 2 のべき乗である必要があります"
    );
    assert_eq!(im.len(), n, "実部と虚部の長さが違います");

    // ビット反転並べ替え。
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut length = 2;
    while length <= n {
        let angle = -2.0 * std::f64::consts::PI / length as f64;
        let w_real = angle.cos();
        let w_imaginary = angle.sin();
        let half = length / 2;
        for start in (0..n).step_by(length) {
            let mut cur_real = 1.0f64;
            let mut cur_imaginary = 0.0f64;
            for k in 0..half {
                let even_index = start + k;
                let odd_index = even_index + half;
                let odd_real = re[odd_index] * cur_real - im[odd_index] * cur_imaginary;
                let odd_imaginary = re[odd_index] * cur_imaginary + im[odd_index] * cur_real;
                re[odd_index] = re[even_index] - odd_real;
                im[odd_index] = im[even_index] - odd_imaginary;
                re[even_index] += odd_real;
                im[even_index] += odd_imaginary;

                let next_real = cur_real * w_real - cur_imaginary * w_imaginary;
                cur_imaginary = cur_real * w_imaginary + cur_imaginary * w_real;
                cur_real = next_real;
            }
        }
        length <<= 1;
    }
}
