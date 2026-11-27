use hl_render::audio::PcmAudio;
use rustfft::Fft;
use rustfft::num_complex::Complex32;

use crate::model::{AudioAnalysis, AudioOnset, Beat, Envelope, SignalSeries, TempoEstimate};

const FFT_SIZE: usize = 1024;
const FFT_HOP: usize = 512;
const ENVELOPE_HOP: usize = 512;

pub fn analyze_pcm(pcm: &PcmAudio) -> AudioAnalysis {
    let mono = mono_samples(pcm);
    let envelope = envelope(&mono, pcm.sample_rate);
    let spectral = spectral_flux(&mono, pcm.sample_rate);
    let onsets = pick_onsets(&spectral, &envelope);
    let tempo = estimate_tempo(&spectral.values, spectral.hop_seconds);
    let beat_indices = track_beats_ellis(&spectral.values, spectral.hop_seconds, tempo.bpm);
    let beats = beat_indices
        .iter()
        .enumerate()
        .map(|(index, frame)| Beat {
            time: *frame as f64 * spectral.hop_seconds,
            strength: spectral.values.get(*frame).copied().unwrap_or_default() as f64,
            beat_index: Some(index),
        })
        .collect::<Vec<_>>();
    let downbeats = choose_downbeats(&beats, &spectral.values, spectral.hop_seconds);
    AudioAnalysis {
        sample_rate: pcm.sample_rate,
        channels: pcm.channels,
        duration_seconds: pcm.duration_seconds(),
        envelope,
        onset_strength: SignalSeries {
            hop_seconds: spectral.hop_seconds,
            values: spectral.values,
        },
        onsets,
        tempo,
        beats,
        downbeats,
    }
}

fn mono_samples(pcm: &PcmAudio) -> Vec<f32> {
    let channels = pcm.channels.max(1) as usize;
    pcm.samples
        .chunks_exact(channels)
        .map(|frame| {
            let sum = frame.iter().map(|v| *v as f32 / 32768.0).sum::<f32>();
            sum / channels as f32
        })
        .collect()
}

fn envelope(mono: &[f32], sample_rate: u32) -> Envelope {
    let count = mono.len().div_ceil(ENVELOPE_HOP);
    let mut rms = Vec::with_capacity(count);
    let mut peak = Vec::with_capacity(count);
    for chunk in mono.chunks(ENVELOPE_HOP) {
        let power = chunk.iter().map(|v| v * v).sum::<f32>() / chunk.len().max(1) as f32;
        rms.push(power.sqrt());
        peak.push(chunk.iter().map(|v| v.abs()).fold(0.0, f32::max));
    }
    Envelope {
        hop_seconds: ENVELOPE_HOP as f64 / sample_rate as f64,
        rms,
        peak,
    }
}

struct SpectralAnalysis {
    hop_seconds: f64,
    values: Vec<f32>,
    centroids_hz: Vec<f32>,
    band_fractions: Vec<Vec<f32>>,
    band_flux_fractions: Vec<Vec<f32>>,
    spectral_flatness: Vec<f32>,
    spectral_peak_hz: Vec<f32>,
    spectral_peak_fraction: Vec<f32>,
}

fn spectral_flux(mono: &[f32], sample_rate: u32) -> SpectralAnalysis {
    let mut planner = rustfft::FftPlanner::<f32>::new();
    let fft: std::sync::Arc<dyn Fft<f32>> = planner.plan_fft_forward(FFT_SIZE);
    let window = (0..FFT_SIZE)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FFT_SIZE - 1) as f32).cos())
        .collect::<Vec<_>>();
    let frame_count = if mono.len() > FFT_SIZE {
        (mono.len() - FFT_SIZE) / FFT_HOP + 1
    } else {
        1
    };
    let bins = FFT_SIZE / 2 + 1;
    let mut previous = vec![0.0f32; bins];
    let mut raw_flux = Vec::with_capacity(frame_count);
    let mut centroids = Vec::with_capacity(frame_count);
    let mut band_fractions = Vec::with_capacity(frame_count);
    let mut band_flux_fractions = Vec::with_capacity(frame_count);
    let mut spectral_flatness = Vec::with_capacity(frame_count);
    let mut spectral_peak_hz = Vec::with_capacity(frame_count);
    let mut spectral_peak_fraction = Vec::with_capacity(frame_count);
    let mut scratch = vec![Complex32::ZERO; fft.get_inplace_scratch_len()];
    for frame in 0..frame_count {
        let start = frame * FFT_HOP;
        let mut buffer = vec![Complex32::ZERO; FFT_SIZE];
        for (index, slot) in buffer.iter_mut().enumerate() {
            let sample = mono.get(start + index).copied().unwrap_or_default();
            *slot = Complex32::new(sample * window[index], 0.0);
        }
        fft.process_with_scratch(&mut buffer, &mut scratch);
        let mut magnitudes = vec![0.0f32; bins];
        let mut flux = 0.0f32;
        let mut weighted = 0.0f32;
        let mut weight_sum = 0.0f32;
        let mut band_power = [0.0f32; 7];
        let mut band_flux = [0.0f32; 7];
        let mut band_bin_count = [0usize; 7];
        let mut total_power = 0.0f32;
        let mut log_power_sum = 0.0f64;
        let mut linear_power_sum = 0.0f64;
        let mut analyzed_power_bins = 0usize;
        let mut peak_power = 0.0f32;
        let mut peak_hz = 0.0f32;
        for (bin, value) in buffer.iter().take(bins).enumerate() {
            let magnitude = (value.norm() / FFT_SIZE as f32).ln_1p();
            magnitudes[bin] = magnitude;
            let positive_flux = (magnitude - previous[bin]).max(0.0);
            flux += positive_flux;
            let hz = bin as f32 * sample_rate as f32 / FFT_SIZE as f32;
            weighted += hz * magnitude;
            weight_sum += magnitude;
            let power = value.norm_sqr();
            total_power += power;
            let band = if hz < 150.0 {
                0
            } else if hz < 400.0 {
                1
            } else if hz < 1_000.0 {
                2
            } else if hz < 2_000.0 {
                3
            } else if hz < 4_000.0 {
                4
            } else if hz < 8_000.0 {
                5
            } else {
                6
            };
            band_power[band] += power;
            band_flux[band] += positive_flux;
            band_bin_count[band] += 1;
            if (100.0..=12_000.0).contains(&hz) {
                let power64 = f64::from(power) + 1e-20;
                log_power_sum += power64.ln();
                linear_power_sum += power64;
                analyzed_power_bins += 1;
                if power > peak_power {
                    peak_power = power;
                    peak_hz = hz;
                }
            }
        }
        if total_power > 1e-12 {
            for power in &mut band_power {
                *power /= total_power;
            }
        }
        band_fractions.push(band_power.to_vec());
        let mut normalized_band_flux = [0.0f32; 7];
        let mut total_band_flux = 0.0f32;
        for band in 0..7 {
            normalized_band_flux[band] = band_flux[band] / band_bin_count[band].max(1) as f32;
            total_band_flux += normalized_band_flux[band];
        }
        if total_band_flux > 1e-12 {
            for value in &mut normalized_band_flux {
                *value /= total_band_flux;
            }
        }
        band_flux_fractions.push(normalized_band_flux.to_vec());
        spectral_flatness.push(if analyzed_power_bins > 0 && linear_power_sum > 1e-20 {
            let geometric = (log_power_sum / analyzed_power_bins as f64).exp();
            let arithmetic = linear_power_sum / analyzed_power_bins as f64;
            (geometric / arithmetic) as f32
        } else {
            0.0
        });
        spectral_peak_hz.push(peak_hz);
        spectral_peak_fraction.push(if linear_power_sum > 1e-20 {
            peak_power / linear_power_sum as f32
        } else {
            0.0
        });
        raw_flux.push(flux / bins as f32);
        centroids.push(if weight_sum > 1e-9 {
            weighted / weight_sum
        } else {
            0.0
        });
        previous = magnitudes;
    }
    let mut values = Vec::with_capacity(raw_flux.len());
    for (index, value) in raw_flux.iter().copied().enumerate() {
        let start = index.saturating_sub(24);
        let local = &raw_flux[start..=index];
        let mean = local.iter().sum::<f32>() / local.len() as f32;
        values.push((value - mean * 1.15).max(0.0));
    }
    if let Some(max) = values.iter().copied().reduce(f32::max)
        && max > 1e-9
    {
        for value in &mut values {
            *value /= max;
        }
    }
    SpectralAnalysis {
        hop_seconds: FFT_HOP as f64 / sample_rate as f64,
        values,
        centroids_hz: centroids,
        band_fractions,
        band_flux_fractions,
        spectral_flatness,
        spectral_peak_hz,
        spectral_peak_fraction,
    }
}
fn pick_onsets(spectral: &SpectralAnalysis, envelope: &Envelope) -> Vec<AudioOnset> {
    let values = &spectral.values;
    let hop_seconds = spectral.hop_seconds;
    if values.is_empty() {
        return Vec::new();
    }
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let variance =
        values.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / values.len() as f32;
    let threshold = (mean + variance.sqrt() * 1.25).max(0.08);
    let refractory = (0.07 / hop_seconds).ceil().max(1.0) as usize;
    let mut result = Vec::new();
    let mut last = usize::MAX;
    for index in 1..values.len().saturating_sub(1) {
        let value = values[index];
        if value < threshold
            || value < values[index - 1]
            || value < values[index + 1]
            || (last != usize::MAX && index < last + refractory)
        {
            continue;
        }
        let time = index as f64 * hop_seconds;
        let (attack_ratio, peak_rms, decay_50ms, decay_150ms, duration_ms, attack_time_ms) =
            onset_envelope_shape(envelope, time);
        result.push(AudioOnset {
            time,
            strength: value as f64,
            spectral_centroid_hz: spectral
                .centroids_hz
                .get(index)
                .copied()
                .unwrap_or_default() as f64,
            band_fractions: spectral
                .band_fractions
                .get(index)
                .map(|v| v.iter().map(|x| f64::from(*x)).collect())
                .unwrap_or_default(),
            attack_ratio,
            peak_rms,
            decay_50ms,
            decay_150ms,
            band_flux_fractions: spectral
                .band_flux_fractions
                .get(index)
                .map(|v| v.iter().map(|x| f64::from(*x)).collect())
                .unwrap_or_default(),
            spectral_flatness: spectral
                .spectral_flatness
                .get(index)
                .copied()
                .unwrap_or_default() as f64,
            spectral_peak_hz: spectral
                .spectral_peak_hz
                .get(index)
                .copied()
                .unwrap_or_default() as f64,
            spectral_peak_fraction: spectral
                .spectral_peak_fraction
                .get(index)
                .copied()
                .unwrap_or_default() as f64,
            duration_ms,
            attack_time_ms,
        });
        last = index;
    }
    result
}

fn onset_envelope_shape(envelope: &Envelope, time: f64) -> (f64, f64, f64, f64, f64, f64) {
    if envelope.rms.is_empty() || envelope.hop_seconds <= 0.0 {
        return (0.0, 0.0, 1.0, 1.0, 0.0, 0.0);
    }
    let center = (time / envelope.hop_seconds).round() as usize;
    let mean_window = |start_time: f64, end_time: f64| {
        let start = ((start_time / envelope.hop_seconds).floor() as isize).max(0) as usize;
        let end = ((end_time / envelope.hop_seconds).ceil() as isize)
            .max(0)
            .min(envelope.rms.len() as isize) as usize;
        if end <= start {
            0.0
        } else {
            envelope.rms[start..end]
                .iter()
                .map(|v| f64::from(*v))
                .sum::<f64>()
                / (end - start) as f64
        }
    };
    let before = mean_window(time - 0.05, time);
    let after = mean_window(time, time + 0.05);
    let peak_end = ((time + 0.10) / envelope.hop_seconds).ceil() as usize;
    let peak_slice = envelope
        .rms
        .get(center..peak_end.min(envelope.rms.len()))
        .unwrap_or(&[]);
    let peak_rms = peak_slice.iter().map(|v| f64::from(*v)).fold(0.0, f64::max);
    let peak_offset = peak_slice
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(offset, _)| offset)
        .unwrap_or(0);
    let peak_index = center
        .saturating_add(peak_offset)
        .min(envelope.rms.len() - 1);
    let at_offset = |offset: f64| {
        let index = ((time + offset) / envelope.hop_seconds).round() as usize;
        envelope
            .rms
            .get(index)
            .copied()
            .map(f64::from)
            .unwrap_or(0.0)
    };
    let local_peak = peak_rms.max(1e-9);
    let attack_ratio = if before > 1e-9 { after / before } else { 0.0 };

    let rise_span = (peak_rms - before).max(0.0);
    let attack_time_ms = if rise_span > 1e-9 && peak_index > center {
        let low = before + rise_span * 0.1;
        let high = before + rise_span * 0.9;
        let mut low_index = None;
        let mut high_index = None;
        for index in center..=peak_index {
            let value = f64::from(envelope.rms[index]);
            if low_index.is_none() && value >= low {
                low_index = Some(index);
            }
            if value >= high {
                high_index = Some(index);
                break;
            }
        }
        match (low_index, high_index) {
            (Some(low), Some(high)) if high > low => {
                (high - low) as f64 * envelope.hop_seconds * 1000.0
            }
            _ => envelope.hop_seconds * 1000.0,
        }
    } else {
        0.0
    };

    let noise_floor = (before * 1.4).max(1e-6);
    let release_threshold = (peak_rms * 0.35).max(noise_floor);
    let max_duration_frames = (0.30 / envelope.hop_seconds).ceil() as usize;
    let end_limit = (peak_index + max_duration_frames).min(envelope.rms.len().saturating_sub(2));
    let mut duration_frames = max_duration_frames;
    let mut index = peak_index;
    while index <= end_limit {
        if f64::from(envelope.rms[index]) < release_threshold
            && f64::from(envelope.rms[index + 1]) < release_threshold
        {
            duration_frames = index.saturating_sub(peak_index);
            break;
        }
        index += 1;
    }
    let duration_ms = duration_frames as f64 * envelope.hop_seconds * 1000.0;

    (
        attack_ratio,
        peak_rms,
        (at_offset(0.05) / local_peak).min(2.0),
        (at_offset(0.15) / local_peak).min(2.0),
        duration_ms,
        attack_time_ms,
    )
}
fn estimate_tempo(values: &[f32], hop_seconds: f64) -> TempoEstimate {
    if values.len() < 16 {
        return TempoEstimate {
            bpm: 0.0,
            confidence: 0.0,
        };
    }
    let mut best_bpm = 0.0;
    let mut best_score = 0.0f64;
    let mut bpm = 50.0;
    while bpm <= 220.0 {
        let lag = (60.0 / (bpm * hop_seconds)).round().max(1.0) as usize;
        if lag < values.len() / 2 {
            let mut correlation = 0.0f64;
            let mut energy = 0.0f64;
            for index in lag..values.len() {
                correlation += f64::from(values[index] * values[index - lag]);
                energy += f64::from(values[index] * values[index]);
            }
            let normalized = if energy > 1e-9 {
                correlation / energy
            } else {
                0.0
            };
            let octave_weight = (-((bpm / 120.0).log2().powi(2)) / 0.9).exp();
            let score = normalized * octave_weight;
            if score > best_score {
                best_score = score;
                best_bpm = bpm;
            }
        }
        bpm += 0.25;
    }
    // 周期自己相関そのものを confidence に使う。BPM を細かく走査すると
    // runner-up は隣接 bin なので、(best-runner)/best は周期的な素材でもほぼ 0 になる。
    let confidence = best_score.clamp(0.0, 1.0);
    TempoEstimate {
        bpm: best_bpm,
        confidence,
    }
}

fn track_beats_ellis(values: &[f32], hop_seconds: f64, bpm: f64) -> Vec<usize> {
    if values.len() < 4 || bpm <= 0.0 {
        return Vec::new();
    }
    let period = (60.0 / (bpm * hop_seconds)).max(1.0);
    let n = values.len();
    let mut cumulative = vec![f64::NEG_INFINITY; n];
    let mut backlink = vec![usize::MAX; n];
    let tightness = 100.0f64;
    for i in 0..n {
        let mut best_score = 0.0;
        let mut best_previous = usize::MAX;
        let first = (i as f64 - period * 2.0).ceil().max(0.0) as usize;
        let last = (i as f64 - period * 0.5).floor();
        if last >= 0.0 {
            let last = (last as usize).min(i);
            for (offset, previous_score) in cumulative[first..last].iter().enumerate() {
                if !previous_score.is_finite() {
                    continue;
                }
                let previous = first + offset;
                let ratio = ((i - previous) as f64 / period).max(1e-6);
                let score = *previous_score - tightness * ratio.ln().powi(2);
                if score > best_score {
                    best_score = score;
                    best_previous = previous;
                }
            }
        }
        cumulative[i] = f64::from(values[i]) + best_score;
        backlink[i] = best_previous;
    }
    let search_start = n.saturating_sub((period * 1.5).ceil() as usize);
    let mut end = search_start;
    for index in search_start..n {
        if cumulative[index] > cumulative[end] {
            end = index;
        }
    }
    let mut reverse = Vec::new();
    let mut cursor = end;
    let mut guard = 0usize;
    while cursor != usize::MAX && guard < n + 1 {
        reverse.push(cursor);
        cursor = backlink[cursor];
        guard += 1;
    }
    reverse.reverse();
    reverse
}

fn choose_downbeats(beats: &[Beat], values: &[f32], hop_seconds: f64) -> Vec<Beat> {
    if beats.len() < 4 {
        return Vec::new();
    }
    let mut phase_scores = [0.0f64; 4];
    let mut phase_counts = [0usize; 4];
    for (index, beat) in beats.iter().enumerate() {
        let phase = index % 4;
        let frame = (beat.time / hop_seconds).round() as usize;
        phase_scores[phase] += f64::from(values.get(frame).copied().unwrap_or_default());
        phase_counts[phase] += 1;
    }
    let mut best_phase = 0usize;
    let mut best_mean = -1.0;
    for phase in 0..4 {
        let mean = if phase_counts[phase] > 0 {
            phase_scores[phase] / phase_counts[phase] as f64
        } else {
            0.0
        };
        if mean > best_mean {
            best_mean = mean;
            best_phase = phase;
        }
    }
    beats
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 4 == best_phase)
        .map(|(_, beat)| beat.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hl_render::audio::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, synthetic_click_track};

    #[test]
    fn click_track_tempo_is_close_to_known_bpm() {
        let samples = synthetic_click_track(8.0, 128.0);
        let pcm = PcmAudio {
            samples,
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
        };
        let analysis = analyze_pcm(&pcm);
        assert!(
            (analysis.tempo.bpm - 128.0).abs() < 2.0,
            "bpm {} expected 128",
            analysis.tempo.bpm
        );
        assert!(!analysis.beats.is_empty());
        let beat_period = 60.0 / 128.0;
        let mut max_error = 0.0f64;
        for beat in analysis.beats.iter().take(8) {
            // フレーム化による一定遅れは位相として許し、クリック格子の周期から外れないことを見る。
            let mut delta = beat.time % beat_period;
            if delta > beat_period / 2.0 {
                delta -= beat_period;
            }
            max_error = max_error.max(delta.abs());
        }
        assert!(
            max_error < 0.04,
            "beat max error {max_error} beats {:?}",
            analysis.beats.iter().take(8).collect::<Vec<_>>()
        );
    }
}
