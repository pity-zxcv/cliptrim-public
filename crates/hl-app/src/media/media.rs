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

// 2.0 / 0.005。浮動小数の丸めを持ち込まず、chunk 先頭の bucket 番号だけは整数で置く。
const WAVEFORM_CHUNK_BUCKETS: usize = 400;

#[derive(Debug)]
struct WaveformChunk {
    peaks: Vec<f32>,
}

#[derive(Clone, Debug)]
struct WaveformPeaksInner {
    duration_seconds: f64,
    chunks: Vec<Option<Arc<WaveformChunk>>>,
}

/// Fixed-resolution, sparse waveform peak cache. Peaks are filled in
/// source-time chunks; unlike the former 1200-bucket whole-file waveform,
/// both the decode cost and the stored resolution are independent of file length.
/// `with_chunk` shares unchanged chunks instead of copying the whole peak series.
#[derive(Clone, Debug)]
pub struct WaveformPeaks {
    inner: Arc<WaveformPeaksInner>,
}

impl WaveformPeaks {
    pub fn new(duration_seconds: f64) -> Self {
        const MAX_WAVEFORM_DURATION_SECONDS: f64 = 7.0 * 24.0 * 3600.0;
        let duration_seconds = if duration_seconds.is_finite() && duration_seconds > 0.0 {
            duration_seconds.min(MAX_WAVEFORM_DURATION_SECONDS)
        } else {
            0.0
        };
        let chunks = (duration_seconds / WAVEFORM_CHUNK_SECONDS).ceil().max(1.0) as usize;
        Self {
            inner: Arc::new(WaveformPeaksInner {
                duration_seconds,
                chunks: vec![None; chunks],
            }),
        }
    }

    pub fn duration_seconds(&self) -> f64 {
        self.inner.duration_seconds
    }

    pub fn chunk_count(&self) -> usize {
        self.inner.chunks.len()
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
        self.inner
            .chunks
            .get(chunk)
            .and_then(|chunk| chunk.as_ref())
            .is_some_and(|data| data.peaks.len() >= self.chunk_bucket_count(chunk))
    }

    pub fn with_chunk(&self, chunk: usize, peaks: &[f32]) -> Self {
        let mut next = (*self.inner).clone();
        if let Some(slot) = next.chunks.get_mut(chunk) {
            let expected = self.chunk_bucket_count(chunk);
            let mut owned = Vec::with_capacity(expected.min(peaks.len()));
            owned.extend(peaks.iter().copied().take(expected));
            *slot = Some(Arc::new(WaveformChunk { peaks: owned }));
        }
        Self {
            inner: Arc::new(next),
        }
    }

    pub fn peak_range(&self, start_seconds: f64, end_seconds: f64) -> Option<f32> {
        if end_seconds <= start_seconds {
            return None;
        }
        let start = start_seconds.max(0.0).min(self.inner.duration_seconds);
        let end = end_seconds.min(self.inner.duration_seconds);
        if end <= start {
            return None;
        }
        let first_chunk = self.chunk_at_time(start).min(self.chunk_count() - 1);
        let last_chunk = self
            .chunk_at_time((end - 1e-9).max(0.0))
            .min(self.chunk_count() - 1);
        let mut any = false;
        let mut peak = 0.0f32;
        for chunk_index in first_chunk..=last_chunk {
            let Some(chunk) = self.inner.chunks[chunk_index].as_ref() else {
                continue;
            };
            let (chunk_start, chunk_end) = self.chunk_time_range(chunk_index);
            let local_start =
                ((start - chunk_start).max(0.0) / WAVEFORM_BUCKET_SECONDS).floor() as usize;
            let local_end = (((end - 1e-9).min(chunk_end) - chunk_start).max(0.0)
                / WAVEFORM_BUCKET_SECONDS)
                .floor() as usize;
            for value in chunk.peaks.iter().take(local_end + 1).skip(local_start) {
                any = true;
                peak = peak.max(*value);
            }
        }
        any.then_some(peak)
    }

    /// Sparse peak series for the simple fallback onset detector. Analysis
    /// results remain the primary source; this keeps the old fallback working
    /// with progressively loaded chunks.
    pub fn loaded_series(&self) -> Vec<(f64, f32)> {
        let mut series = Vec::new();
        for (chunk_index, chunk) in self.inner.chunks.iter().enumerate() {
            let Some(chunk) = chunk else {
                continue;
            };
            for (offset, peak) in chunk.peaks.iter().enumerate() {
                let bucket = chunk_index * WAVEFORM_CHUNK_BUCKETS + offset;
                series.push(((bucket as f64 + 0.5) * WAVEFORM_BUCKET_SECONDS, *peak));
            }
        }
        series
    }

    fn chunk_bucket_count(&self, chunk: usize) -> usize {
        let (start, end) = self.chunk_time_range(chunk);
        // 1 bucket = 5ms なので 1 秒 200 個。2s chunk が浮動小数の丸めで
        // 401 個扱いにならないよう整数へ丸める。
        ((end - start).max(0.0) * 200.0).round() as usize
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

    #[test]
    fn waveform_chunks_share_unchanged_storage() {
        let values = vec![0.25f32; WAVEFORM_CHUNK_BUCKETS];
        let first = WaveformPeaks::new(6.0).with_chunk(0, &values);
        let second = first.with_chunk(1, &values);
        assert!(Arc::ptr_eq(
            first.inner.chunks[0].as_ref().unwrap(),
            second.inner.chunks[0].as_ref().unwrap()
        ));
        assert!(first.inner.chunks[1].is_none());
        assert!(second.inner.chunks[1].is_some());
    }

    #[test]
    fn waveform_peak_range_crosses_chunk_boundary() {
        let low = vec![0.2f32; WAVEFORM_CHUNK_BUCKETS];
        let high = vec![0.7f32; WAVEFORM_CHUNK_BUCKETS];
        let peaks = WaveformPeaks::new(4.0)
            .with_chunk(0, &low)
            .with_chunk(1, &high);
        assert_eq!(peaks.peak_range(1.999, 2.001), Some(0.7));
        assert_eq!(peaks.peak_range(1.0, 1.5), Some(0.2));
    }
}
