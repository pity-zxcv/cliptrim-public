//! Offline loudness normalization and true-peak safety for the final mix.

use serde::{Deserialize, Serialize};

// The render master bus is fixed-format stereo 48 kHz; keep these local so
// this module does not depend on the decoder module it serves.
const MASTER_CHANNELS: u32 = 2;
const MASTER_SAMPLE_RATE: u32 = 48_000;

/// Offline loudness/peak safety applied to the final mixed master bus.
/// Defaults target approximately -14 LUFS and a -1 dBTP ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioMasteringOptions {
    pub enabled: bool,
    pub target_loudness_lufs: f64,
    pub true_peak_limit_dbtp: f64,
    /// Positive loudness correction is capped so quiet noise is not amplified
    /// without bound. Attenuation is not capped by this value.
    pub max_gain_db: f64,
}

impl Default for AudioMasteringOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            target_loudness_lufs: -14.0,
            true_peak_limit_dbtp: -1.0,
            max_gain_db: 12.0,
        }
    }
}

impl AudioMasteringOptions {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    pub(crate) fn validated(self) -> Self {
        let defaults = Self::default();
        Self {
            enabled: self.enabled,
            target_loudness_lufs: if self.target_loudness_lufs.is_finite() {
                self.target_loudness_lufs.clamp(-40.0, -6.0)
            } else {
                defaults.target_loudness_lufs
            },
            true_peak_limit_dbtp: if self.true_peak_limit_dbtp.is_finite() {
                self.true_peak_limit_dbtp.clamp(-6.0, -0.1)
            } else {
                defaults.true_peak_limit_dbtp
            },
            max_gain_db: if self.max_gain_db.is_finite() {
                self.max_gain_db.clamp(0.0, 24.0)
            } else {
                defaults.max_gain_db
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioLoudnessMeasurement {
    pub integrated_loudness_lufs: Option<f64>,
    pub loudness_range_lu: Option<f64>,
    pub sample_peak_linear: f64,
    pub sample_peak_dbfs: f64,
    pub true_peak_linear: f64,
    pub true_peak_dbtp: f64,
    pub clipping_sample_count: usize,
}

pub(crate) fn dbfs(amplitude: f64) -> f64 {
    if amplitude <= 0.0 {
        -120.0
    } else {
        20.0 * amplitude.log10()
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, input: f64) -> f64 {
        let output = input * self.b0 + self.z1;
        self.z1 = input * self.b1 + self.z2 - output * self.a1;
        self.z2 = input * self.b2 - output * self.a2;
        output
    }
}

fn k_weighted(samples: &[f32]) -> Vec<f64> {
    // BS.1770 K-weighting at 48 kHz: shelf pre-filter plus high-pass.
    let mut shelf = Biquad::new(
        1.535_124_859_586_97,
        -2.691_696_189_406_38,
        1.198_392_810_852_85,
        -1.690_659_293_182_41,
        0.732_480_774_215_85,
    );
    let mut high_pass = Biquad::new(1.0, -2.0, 1.0, -1.990_047_454_833_98, 0.990_072_250_366_21);
    samples
        .iter()
        .map(|sample| high_pass.process(shelf.process(f64::from(*sample))))
        .collect()
}

fn loudness_for_energy(energy: f64) -> f64 {
    -0.691 + 10.0 * energy.max(1e-20).log10()
}

pub(crate) fn integrated_loudness_f32(
    samples: &[f32],
    sample_rate: u32,
    channels: u32,
) -> (Option<f64>, Option<f64>) {
    let channels = channels.max(1) as usize;
    let frames = samples.len() / channels;
    if frames == 0 || sample_rate != MASTER_SAMPLE_RATE {
        return (None, None);
    }
    let channel_count = channels.min(2);
    let mut filtered = Vec::with_capacity(channel_count);
    for channel in 0..channel_count {
        let mono = (0..frames)
            .map(|frame| samples[frame * channels + channel])
            .collect::<Vec<_>>();
        filtered.push(k_weighted(&mono));
    }
    let block_frames = (sample_rate as f64 * 0.400).round() as usize;
    let hop_frames = block_frames / 4;
    let mut energies = Vec::new();
    if frames <= block_frames {
        let mut energy = 0.0;
        for channel in &filtered {
            energy += channel.iter().map(|v| v * v).sum::<f64>() / frames as f64;
        }
        energies.push(energy);
    } else {
        let mut start = 0usize;
        while start + block_frames <= frames {
            let mut energy = 0.0;
            for channel in &filtered {
                energy += channel[start..start + block_frames]
                    .iter()
                    .map(|v| v * v)
                    .sum::<f64>()
                    / block_frames as f64;
            }
            energies.push(energy);
            start += hop_frames;
        }
    }
    if energies.is_empty() {
        return (None, None);
    }
    let loudness = energies
        .iter()
        .map(|energy| loudness_for_energy(*energy))
        .collect::<Vec<_>>();
    let absolute = energies
        .iter()
        .copied()
        .zip(loudness.iter().copied())
        .filter(|(_, l)| *l >= -70.0)
        .collect::<Vec<_>>();
    if absolute.is_empty() {
        return (None, None);
    }
    let ungated = loudness_for_energy(
        absolute.iter().map(|(energy, _)| energy).sum::<f64>() / absolute.len() as f64,
    );
    let relative_gate = ungated - 10.0;
    let gated = absolute
        .iter()
        .copied()
        .filter(|(_, l)| *l >= relative_gate)
        .collect::<Vec<_>>();
    if gated.is_empty() {
        return (None, None);
    }
    let integrated = loudness_for_energy(
        gated.iter().map(|(energy, _)| energy).sum::<f64>() / gated.len() as f64,
    );
    let mut sorted = gated.iter().map(|(_, l)| *l).collect::<Vec<_>>();
    sorted.sort_by(f64::total_cmp);
    let percentile = |p: f64| sorted[((sorted.len() - 1) as f64 * p).round() as usize];
    let range = if sorted.len() > 1 {
        percentile(0.95) - percentile(0.10)
    } else {
        0.0
    };
    (Some(integrated), Some(range))
}

fn catmull_rom(y0: f64, y1: f64, y2: f64, y3: f64, t: f64) -> f64 {
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t * t
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t * t * t)
}

pub(crate) fn true_peak_f32(samples: &[f32], channels: u32) -> f64 {
    let channels = channels.max(1) as usize;
    let frames = samples.len() / channels;
    let mut peak = 0.0f64;
    for channel in 0..channels {
        let at = |index: isize| {
            let index = index.clamp(0, frames.saturating_sub(1) as isize) as usize;
            f64::from(samples[index * channels + channel])
        };
        for frame in 0..frames {
            peak = peak.max(at(frame as isize).abs());
            if frame + 1 < frames {
                for step in 1..4 {
                    let value = catmull_rom(
                        at(frame as isize - 1),
                        at(frame as isize),
                        at(frame as isize + 1),
                        at(frame as isize + 2),
                        step as f64 / 4.0,
                    );
                    peak = peak.max(value.abs());
                }
            }
        }
    }
    peak
}

/// Measure decoded PCM16. LUFS is integrated BS.1770-style loudness; true
/// peak is a 4x cubic oversampling estimate used for render safety checks.
pub fn measure_pcm16_loudness(
    samples: &[i16],
    sample_rate: u32,
    channels: u32,
) -> AudioLoudnessMeasurement {
    let mut sample_peak = 0.0f64;
    let mut clipping = 0usize;
    let mut float_samples = Vec::with_capacity(samples.len());
    for sample in samples {
        let value = f64::from(*sample) / 32768.0;
        sample_peak = sample_peak.max(value.abs());
        if *sample == i16::MAX || *sample == i16::MIN {
            clipping += 1;
        }
        float_samples.push(value as f32);
    }
    let (integrated, range) = integrated_loudness_f32(&float_samples, sample_rate, channels);
    let true_peak = true_peak_f32(&float_samples, channels);
    AudioLoudnessMeasurement {
        integrated_loudness_lufs: integrated,
        loudness_range_lu: range,
        sample_peak_linear: sample_peak,
        sample_peak_dbfs: dbfs(sample_peak),
        true_peak_linear: true_peak,
        true_peak_dbtp: dbfs(true_peak),
        clipping_sample_count: clipping,
    }
}

fn future_minima(values: &[f64], window: usize) -> Vec<f64> {
    let mut result = vec![1.0; values.len()];
    let mut deque = std::collections::VecDeque::new();
    for index in (0..values.len()).rev() {
        while deque.front().is_some_and(|entry| *entry > index + window) {
            deque.pop_front();
        }
        while deque
            .back()
            .is_some_and(|entry| values[*entry] >= values[index])
        {
            deque.pop_back();
        }
        deque.push_back(index);
        result[index] = values[*deque.front().unwrap_or(&index)];
    }
    result
}

fn limit_true_peak(mix: &mut [f32], limit_dbtp: f64) {
    // Keep a small margin for intersample reconstruction and AAC overshoot.
    let ceiling = 10.0f64.powf((limit_dbtp - 0.25) / 20.0);
    let frames = mix.len() / MASTER_CHANNELS as usize;
    if frames == 0 {
        return;
    }
    let mut required = vec![1.0f64; frames];
    for (frame, required_gain) in required.iter_mut().enumerate() {
        let base = frame * MASTER_CHANNELS as usize;
        let peak = f64::from(mix[base])
            .abs()
            .max(f64::from(mix[base + 1]).abs());
        if peak > ceiling {
            *required_gain = ceiling / peak;
        }
    }
    let lookahead = (MASTER_SAMPLE_RATE as f64 * 0.005).round() as usize;
    let targets = future_minima(&required, lookahead);
    let attack = 1.0 - (-1.0 / (MASTER_SAMPLE_RATE as f64 * 0.001)).exp();
    let release = 1.0 - (-1.0 / (MASTER_SAMPLE_RATE as f64 * 0.050)).exp();
    let mut gain = 1.0f64;
    for (frame, &target) in targets.iter().enumerate() {
        gain += (target - gain) * if target < gain { attack } else { release };
        let base = frame * MASTER_CHANNELS as usize;
        mix[base] = (f64::from(mix[base]) * gain) as f32;
        mix[base + 1] = (f64::from(mix[base + 1]) * gain) as f32;
    }
    let allowed = 10.0f64.powf(limit_dbtp / 20.0);
    for _ in 0..3 {
        let true_peak = true_peak_f32(mix, MASTER_CHANNELS);
        if true_peak <= allowed || true_peak <= 0.0 {
            break;
        }
        let trim = (allowed / true_peak) * 0.995;
        for sample in mix.iter_mut() {
            *sample *= trim as f32;
        }
    }
    let hard = allowed as f32;
    for sample in mix.iter_mut() {
        *sample = sample.clamp(-hard, hard);
    }
}

pub(crate) fn apply_mastering(mix: &mut [f32], options: AudioMasteringOptions) {
    let options = options.validated();
    if !options.enabled || mix.is_empty() {
        return;
    }
    if let Some(loudness) = integrated_loudness_f32(mix, MASTER_SAMPLE_RATE, MASTER_CHANNELS).0 {
        let gain_db = (options.target_loudness_lufs - loudness).clamp(-30.0, options.max_gain_db);
        let gain = 10.0f64.powf(gain_db / 20.0) as f32;
        for sample in mix.iter_mut() {
            *sample *= gain;
        }
    }
    limit_true_peak(mix, options.true_peak_limit_dbtp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_measurement_reports_finite_lufs_and_true_peak() {
        let frames = MASTER_SAMPLE_RATE as usize;
        let mut samples = vec![0i16; frames * 2];
        for frame in 0..frames {
            let t = frame as f64 / MASTER_SAMPLE_RATE as f64;
            let value = (std::f64::consts::TAU * 997.0 * t).sin() * 0.5 * 32767.0;
            samples[frame * 2] = value as i16;
            samples[frame * 2 + 1] = value as i16;
        }
        let measured = measure_pcm16_loudness(&samples, MASTER_SAMPLE_RATE, 2);
        assert!(measured.integrated_loudness_lufs.unwrap().is_finite());
        assert!(measured.true_peak_linear >= measured.sample_peak_linear * 0.99);
        assert!(measured.true_peak_dbtp < 0.0);
    }

    #[test]
    fn mastering_reduces_full_scale_mix_below_minus_one_dbtp() {
        let frames = MASTER_SAMPLE_RATE as usize;
        let mut mix = vec![0.95f32; frames * 2];
        apply_mastering(&mut mix, AudioMasteringOptions::default());
        assert!(true_peak_f32(&mix, 2) <= 10f64.powf(-1.0 / 20.0) + 0.002);
        let mut disabled = vec![0.95f32; frames * 2];
        apply_mastering(&mut disabled, AudioMasteringOptions::disabled());
        assert_eq!(disabled[0], 0.95);
    }

    #[test]
    fn limiter_lookahead_uses_only_the_window_not_the_whole_tail() {
        assert_eq!(future_minima(&[3.0, 2.0, 1.0], 1), vec![2.0, 1.0, 1.0]);
        assert_eq!(
            future_minima(&[3.0, 2.0, 1.0, 2.0, 3.0], 1),
            vec![2.0, 1.0, 1.0, 2.0, 3.0]
        );
    }
}
