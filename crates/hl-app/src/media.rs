//! メディアの probe と波形生成（GUI の裏側。どちらも失敗しても編集を止めない）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use cliptrim_media::CancelToken;
use cliptrim_media::imaging::SymphoniaWaveformService;
use hl_render::input::VideoInput;

use crate::model::SourceMeta;

pub const WAVEFORM_BUCKET_SECONDS: f64 = 0.005;
pub const WAVEFORM_CHUNK_SECONDS: f64 = 2.0;

#[derive(Clone, Debug)]
struct WaveformPeaksInner {
    duration_seconds: f64,
    peaks: Vec<f32>,
    loaded: Vec<bool>,
}

/// Fixed-resolution, sparse waveform peak cache. Peaks are filled in
/// source-time chunks; unlike the former 1200-bucket whole-file waveform,
/// both the decode cost and the stored resolution are independent of file length.
#[derive(Clone, Debug)]
pub struct WaveformPeaks {
    inner: Arc<WaveformPeaksInner>,
}

impl WaveformPeaks {
    pub fn new(duration_seconds: f64) -> Self {
        let buckets = (duration_seconds / WAVEFORM_BUCKET_SECONDS).ceil().max(1.0) as usize;
        Self {
            inner: Arc::new(WaveformPeaksInner {
                duration_seconds,
                peaks: vec![0.0; buckets],
                loaded: vec![false; buckets],
            }),
        }
    }

    pub fn duration_seconds(&self) -> f64 {
        self.inner.duration_seconds
    }

    pub fn chunk_count(&self) -> usize {
        (self.inner.duration_seconds / WAVEFORM_CHUNK_SECONDS)
            .ceil()
            .max(1.0) as usize
    }

    pub fn chunk_time_range(&self, chunk: usize) -> (f64, f64) {
        let start = chunk as f64 * WAVEFORM_CHUNK_SECONDS;
        (
            start,
            (start + WAVEFORM_CHUNK_SECONDS).min(self.inner.duration_seconds),
        )
    }

    pub fn chunk_at_time(&self, seconds: f64) -> usize {
        (seconds / WAVEFORM_CHUNK_SECONDS).floor().max(0.0) as usize
    }

    pub fn chunk_loaded(&self, chunk: usize) -> bool {
        let (start, end) = self.chunk_time_range(chunk);
        if end <= start {
            return false;
        }
        let first = self.bucket_at(start);
        let last = self.bucket_at(end - 1e-9);
        (first..=last).all(|bucket| self.inner.loaded[bucket])
    }

    pub fn with_chunk(&self, chunk: usize, peaks: &[f32]) -> Self {
        let mut next = (*self.inner).clone();
        let (start, _) = self.chunk_time_range(chunk);
        let first = self.bucket_at(start);
        for (offset, peak) in peaks.iter().copied().enumerate() {
            let bucket = first + offset;
            if bucket >= next.peaks.len() {
                break;
            }
            next.peaks[bucket] = peak;
            next.loaded[bucket] = true;
        }
        Self {
            inner: Arc::new(next),
        }
    }

    pub fn peak_range(&self, start_seconds: f64, end_seconds: f64) -> Option<f32> {
        if end_seconds <= start_seconds {
            return None;
        }
        let first = self.bucket_at(start_seconds.max(0.0));
        let last = self.bucket_at((end_seconds - 1e-9).max(0.0));
        let mut any = false;
        let mut peak = 0.0f32;
        for bucket in first..=last.min(self.inner.peaks.len().saturating_sub(1)) {
            if self.inner.loaded[bucket] {
                any = true;
                peak = peak.max(self.inner.peaks[bucket]);
            }
        }
        any.then_some(peak)
    }

    /// Sparse peak series for the simple fallback onset detector. Analysis
    /// results remain the primary source; this keeps the old fallback working
    /// with progressively loaded chunks.
    pub fn loaded_series(&self) -> Vec<(f64, f32)> {
        self.inner
            .loaded
            .iter()
            .enumerate()
            .filter(|(_, loaded)| **loaded)
            .map(|(index, _)| {
                (
                    (index as f64 + 0.5) * WAVEFORM_BUCKET_SECONDS,
                    self.inner.peaks[index],
                )
            })
            .collect()
    }

    fn bucket_at(&self, seconds: f64) -> usize {
        ((seconds / WAVEFORM_BUCKET_SECONDS).floor() as isize)
            .clamp(0, self.inner.peaks.len().saturating_sub(1) as isize) as usize
    }
}

pub fn waveform_onset_candidates(peaks: &WaveformPeaks) -> Vec<f64> {
    let series = peaks.loaded_series();
    if series.len() < 3 {
        return Vec::new();
    }
    let mean = series.iter().map(|(_, peak)| *peak).sum::<f32>() / series.len() as f32;
    let threshold = (mean * 1.35).max(0.16);
    let mut out = Vec::new();
    for index in 1..series.len() - 1 {
        let (time, peak) = series[index];
        if peak < threshold || peak <= series[index - 1].1 || peak < series[index + 1].1 {
            continue;
        }
        if out.last().is_some_and(|last: &f64| time - *last < 0.08) {
            continue;
        }
        out.push(time);
    }
    out
}

pub fn probe_source(path: &Path) -> Result<SourceMeta> {
    let input =
        VideoInput::open(path).with_context(|| format!("MP4 を読めません: {}", path.display()))?;
    Ok(SourceMeta {
        path: input.path(),
        fps: input.fps,
        width: input.width,
        height: input.height,
        duration_seconds: input.duration_seconds,
    })
}

/// 新しい順に mp4 を返す。巨大なフォルダーで UI を止めないため上限を付ける。
pub fn scan_mp4s(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_file()
            || !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((modified, path));
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().take(limit).map(|(_, p)| p).collect()
}

/// Decode one cache chunk through hl-render's ranged Media Foundation reader.
pub fn decode_waveform_chunk(
    path: &Path,
    start_seconds: f64,
    end_seconds: f64,
) -> Option<Vec<f32>> {
    hl_render::audio::decode_audio_peaks_range(
        path,
        start_seconds,
        end_seconds,
        WAVEFORM_BUCKET_SECONDS,
    )
    .ok()
    .map(|batch| batch.peaks)
}

pub fn probe_audio_duration(path: &Path) -> Option<f64> {
    hl_render::audio::probe_audio_duration_seconds(path).ok()
}

/// Legacy whole-file waveform kept only as the before/after measurement
/// baseline. Production timeline rendering uses progressive chunks instead.
pub fn waveform_peaks_full_legacy(path: &Path) -> Option<Arc<[f32]>> {
    let text = path.to_string_lossy().into_owned();
    let wave = SymphoniaWaveformService::new()
        .get(&text, 1200, CancelToken::none())
        .ok()??;
    Some(wave.peaks.into())
}

/// Legacy whole-file audio-bed decode kept only as a measurement baseline.
pub fn audio_peaks_and_duration_legacy(path: &Path) -> Option<(Arc<[f32]>, f64)> {
    let pcm = hl_render::audio::decode_audio_file(path).ok()?;
    let channels = pcm.channels.max(1) as usize;
    let frames = pcm.frame_count();
    if frames == 0 {
        return None;
    }
    let buckets = 1200usize;
    let mut peaks = vec![0.0f32; buckets];
    for frame in 0..frames {
        let bucket = (frame * buckets / frames).min(buckets - 1);
        let base = frame * channels;
        let mut amp = 0.0f32;
        for channel in 0..channels {
            amp = amp.max((pcm.samples[base + channel] as f32 / 32768.0).abs());
        }
        peaks[bucket] = peaks[bucket].max(amp);
    }
    Some((peaks.into(), pcm.duration_seconds()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_waveform_fills_and_queries_only_loaded_chunks() {
        let empty = WaveformPeaks::new(5.0);
        assert_eq!(empty.chunk_count(), 3);
        assert_eq!(empty.peak_range(0.0, 1.0), None);
        let peaks = vec![0.25; (WAVEFORM_CHUNK_SECONDS / WAVEFORM_BUCKET_SECONDS) as usize];
        let filled = empty.with_chunk(1, &peaks);
        assert!(filled.chunk_loaded(1));
        assert!(!filled.chunk_loaded(0));
        assert_eq!(filled.peak_range(2.1, 2.4), Some(0.25));
        assert_eq!(filled.peak_range(0.1, 0.4), None);
    }

    #[test]
    fn sparse_onset_fallback_uses_loaded_peak_series() {
        let mut values = vec![0.0f32; 400];
        values[100] = 0.8;
        let empty = WaveformPeaks::new(2.0);
        let filled = empty.with_chunk(0, &values);
        let onsets = waveform_onset_candidates(&filled);
        assert!(onsets.iter().any(|time| (*time - 0.5025).abs() < 0.006));
    }
}
