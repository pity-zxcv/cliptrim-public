use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{AudioPolicy, AudioTrack, EditList, Effect, SfxEvent, SfxKind, clip_start_times};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::Interface;

use crate::audio_mastering::{AudioMasteringOptions, apply_mastering};
use crate::mf::MediaFoundationLease;

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u32 = 2;
pub const AAC_BITRATE: u32 = 192_000;

const AAC_FRAME_SAMPLES: usize = 1024;
/// AAC decoding needs the previous access unit for overlap-add. Decode four
/// access units before a requested cut and discard them; this is deliberately
/// wider than the mathematical one-frame minimum so decoder seek rounding and
/// encoder priming cannot leak into the first presented sample.
const AAC_DECODE_PREROLL_SECONDS: f64 = 4.0 * AAC_FRAME_SAMPLES as f64 / AUDIO_SAMPLE_RATE as f64;
const GAME_AUDIO_MIN_RESAMPLE_SPEED: f64 = 0.85;
const GAME_AUDIO_MAX_RESAMPLE_SPEED: f64 = 1.15;
const GAME_AUDIO_FADE_SECONDS: f64 = 0.015;
const KILL_ONESHOT_PRE_SECONDS: f64 = 0.08;
const KILL_ONESHOT_POST_SECONDS: f64 = 1.20;
const DUCK_ATTACK_SECONDS: f64 = 0.020;
const DUCK_RELEASE_SECONDS: f64 = 0.080;

/// Interleaved signed 16-bit stereo PCM at [`AUDIO_SAMPLE_RATE`].
#[derive(Clone, Debug)]
pub struct PcmAudio {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u32,
}

impl PcmAudio {
    pub fn frame_count(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate as f64
    }

    fn frame(&self, index: usize) -> Option<(f32, f32)> {
        if index >= self.frame_count() {
            return None;
        }
        let base = index * self.channels as usize;
        Some((
            self.samples[base] as f32 / 32768.0,
            self.samples[base + 1] as f32 / 32768.0,
        ))
    }
}

trait PcmSource {
    fn frame(&self, index: usize) -> Option<(f32, f32)>;
    fn duration_seconds(&self) -> f64;
}

impl PcmSource for PcmAudio {
    fn frame(&self, index: usize) -> Option<(f32, f32)> {
        self.frame(index)
    }

    fn duration_seconds(&self) -> f64 {
        self.duration_seconds()
    }
}

impl<T: PcmSource + ?Sized> PcmSource for Arc<T> {
    fn frame(&self, index: usize) -> Option<(f32, f32)> {
        (**self).frame(index)
    }

    fn duration_seconds(&self) -> f64 {
        (**self).duration_seconds()
    }
}

#[derive(Clone, Debug)]
struct PcmSegment {
    start_frame: usize,
    samples: Vec<i16>,
}

/// Sparse source-time PCM. `PcmAudio` is contiguous from zero for whole-file
/// decoding and analysis; edit rendering only needs the clip/music ranges, so
/// this stores each decoded range at its absolute source frame offset without
/// materializing the unused head or middle of a long recording.
#[derive(Clone, Debug)]
pub(crate) struct SparsePcmAudio {
    segments: Vec<PcmSegment>,
    sample_rate: u32,
    channels: u32,
    end_frame: usize,
}

impl SparsePcmAudio {
    fn new() -> Self {
        Self {
            segments: Vec::new(),
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
            end_frame: 0,
        }
    }

    fn push_segment(&mut self, start_seconds: f64, pcm: PcmAudio) {
        let start_frame = (start_seconds * AUDIO_SAMPLE_RATE as f64).round() as usize;
        self.end_frame = self.end_frame.max(start_frame + pcm.frame_count());
        self.segments.push(PcmSegment {
            start_frame,
            samples: pcm.samples,
        });
    }
}

impl PcmSource for SparsePcmAudio {
    fn frame(&self, index: usize) -> Option<(f32, f32)> {
        for segment in &self.segments {
            let frame_count = segment.samples.len() / self.channels as usize;
            if index < segment.start_frame || index >= segment.start_frame + frame_count {
                continue;
            }
            let base = (index - segment.start_frame) * self.channels as usize;
            return Some((
                segment.samples[base] as f32 / 32768.0,
                segment.samples[base + 1] as f32 / 32768.0,
            ));
        }
        None
    }

    fn duration_seconds(&self) -> f64 {
        self.end_frame as f64 / self.sample_rate as f64
    }
}

/// Decoded and mixed output audio. Samples are output-timeline PCM.
pub struct AudioTimeline {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u32,
}

impl AudioTimeline {
    pub fn frame_count(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate as f64
    }
}

/// Media Foundation's URL reader does not accept Windows verbatim paths
/// (`\\?\C:\...`) produced by `Path::canonicalize`. Open the equivalent
/// ordinary path instead; UNC verbatim paths become ordinary UNC paths.
fn media_foundation_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', "\\");
    if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
        return PathBuf::from(format!("\\\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn open_pcm_reader(path: &Path) -> Result<IMFSourceReader> {
    let open_path = media_foundation_path(path);
    unsafe {
        let wide: Vec<u16> = open_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let reader =
            MFCreateSourceReaderFromURL(windows::core::PCWSTR::from_raw(wide.as_ptr()), None)
                .with_context(|| format!("MFCreateSourceReaderFromURL {}", open_path.display()))?;
        reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .context("deselect source-reader streams")?;
        reader
            .SetStreamSelection(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, true)
            .context("select first audio stream")?;

        let requested = MFCreateMediaType().context("create requested PCM media type")?;
        requested.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        requested.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        requested.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS)?;
        requested.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)?;
        requested.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        let block_align = AUDIO_CHANNELS * 2;
        requested.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
        requested.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            AUDIO_SAMPLE_RATE * block_align,
        )?;
        reader
            .SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                None,
                &requested,
            )
            .context("request PCM16 stereo 48 kHz from source reader")?;
        let current = reader
            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
            .context("read current audio media type")?;
        let subtype = current.GetGUID(&MF_MT_SUBTYPE)?;
        if subtype != MFAudioFormat_PCM {
            bail!("source reader did not output PCM audio");
        }
        let channels = current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
        let rate = current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
        let bits = current.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
        if channels != AUDIO_CHANNELS || rate != AUDIO_SAMPLE_RATE || bits != 16 {
            bail!(
                "unsupported converted audio format {rate} Hz/{channels} ch/{bits} bit; expected 48000 Hz stereo PCM16"
            );
        }
        Ok(reader)
    }
}

fn read_pcm_sample(sample: &IMFSample) -> Result<Vec<i16>> {
    unsafe {
        let buffer = sample
            .ConvertToContiguousBuffer()
            .context("audio sample has no contiguous buffer")?;
        let mut ptr = std::ptr::null_mut();
        let mut length = 0u32;
        buffer.Lock(&mut ptr, None, Some(&mut length))?;
        let bytes = std::slice::from_raw_parts(ptr, length as usize);
        let frame_count = bytes.len() / (AUDIO_CHANNELS as usize * 2);
        let mut decoded = vec![0i16; frame_count * AUDIO_CHANNELS as usize];
        for (dst, src) in decoded.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *dst = i16::from_le_bytes(*src);
        }
        buffer.Unlock()?;
        Ok(decoded)
    }
}

fn timestamp_to_frame(timestamp: i64) -> usize {
    if timestamp <= 0 {
        0
    } else {
        ((timestamp as u128 * AUDIO_SAMPLE_RATE as u128 + 5_000_000) / 10_000_000) as usize
    }
}

/// Decode the first audio stream of a media file through Media Foundation's
/// source reader. The reader inserts the platform AAC decoder and conversion
/// transforms needed to produce 48 kHz stereo PCM16.
pub fn decode_audio_file(path: &Path) -> Result<PcmAudio> {
    let _media_foundation = MediaFoundationLease::acquire()?;
    let reader = open_pcm_reader(path)?;
    unsafe {
        let mut samples = Vec::new();
        let mut first_timestamp = None;
        let mut written_frames = 0usize;
        loop {
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample = None;
            reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .context("read decoded audio sample")?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                bail!("source reader reported an audio stream error");
            }
            let Some(sample) = sample else {
                continue;
            };
            let first = *first_timestamp.get_or_insert(timestamp);
            let decoded = read_pcm_sample(&sample)?;
            let frame_count = decoded.len() / AUDIO_CHANNELS as usize;

            let relative_100ns = timestamp - first;
            let start_frame = timestamp_to_frame(relative_100ns);
            if start_frame > written_frames {
                samples.resize(
                    samples.len() + (start_frame - written_frames) * AUDIO_CHANNELS as usize,
                    0,
                );
            }
            let start_sample = start_frame * AUDIO_CHANNELS as usize;
            if samples.len() < start_sample + decoded.len() {
                samples.resize(start_sample + decoded.len(), 0);
            }
            samples[start_sample..start_sample + decoded.len()].copy_from_slice(&decoded);
            written_frames = start_frame + frame_count;
        }
        if samples.is_empty() {
            bail!("{} has no decodable audio samples", path.display());
        }
        Ok(PcmAudio {
            samples,
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
        })
    }
}

/// Decode only `[start_seconds, end_seconds)` of the first audio stream.
///
/// The source-reader seek is moved back by four AAC access units and those
/// samples are discarded. One access unit is enough for AAC overlap-add in
/// steady state; the wider preroll absorbs seek-to-frame rounding and encoder
/// priming at stream starts. Output sample zero is the 48 kHz frame nearest to
/// `start_seconds`, so callers can use absolute source-frame indices without
/// allocating or decoding the unused head of a long recording.
/// Reusable source reader for progressive waveform/range decoding.
///
/// Keep the MF lease and reader together. `SetCurrentPosition` flushes the
/// decoder chain for every range, so a file owner can decode many small chunks
/// without paying MFStartup and source-reader construction each time.
pub struct AudioRangeReader {
    reader: IMFSourceReader,
    path: PathBuf,
    // Interleaved PCM after the first valid output frame of the current
    // continuous decode. Keeping the small overlap tail lets adjacent waveform
    // chunks continue forward instead of paying a backward MF seek per chunk.
    history_start: usize,
    history: Vec<i16>,
    reader_position: usize,
    continuous: bool,
    _media_foundation: MediaFoundationLease,
}

// SAFETY: shared waveform access is serialized by the mutex around this
// reader. MF source readers are not concurrently callable, but they may be
// consumed on another thread when ownership is transferred and no concurrent
// use is possible.
unsafe impl Send for AudioRangeReader {}

impl AudioRangeReader {
    pub fn open(path: &Path) -> Result<Self> {
        let media_foundation = MediaFoundationLease::acquire()?;
        let reader = open_pcm_reader(path)?;
        Ok(Self {
            reader,
            path: path.to_path_buf(),
            history_start: 0,
            history: Vec::new(),
            reader_position: 0,
            continuous: false,
            _media_foundation: media_foundation,
        })
    }

    fn history_frames(&self) -> usize {
        self.history.len() / AUDIO_CHANNELS as usize
    }

    fn clear_history(&mut self) {
        self.history.clear();
        self.history_start = 0;
        self.reader_position = 0;
        self.continuous = false;
    }

    fn append_history(&mut self, sample_first: usize, decoded: &[i16], valid_first: usize) {
        self.continuous = true;
        let channels = AUDIO_CHANNELS as usize;
        let decoded_frames = decoded.len() / channels;
        let sample_end = sample_first + decoded_frames;
        let mut begin = sample_first.max(valid_first);
        if begin >= sample_end {
            self.reader_position = self.reader_position.max(sample_end);
            return;
        }
        if self.history.is_empty() {
            self.history_start = begin;
        } else {
            let history_end = self.history_start + self.history_frames();
            if begin < history_end {
                begin = history_end;
            }
            if begin != history_end {
                self.history.clear();
                self.history_start = 0;
                self.continuous = false;
                self.reader_position = self.reader_position.max(sample_end);
                return;
            }
        }
        let first_sample = (begin - sample_first) * channels;
        self.history.extend_from_slice(&decoded[first_sample..]);
        self.reader_position = self.reader_position.max(sample_end);
        let max_history_frames = AUDIO_SAMPLE_RATE as usize * 4;
        let extra_frames = self.history_frames().saturating_sub(max_history_frames);
        if extra_frames > 0 {
            let extra_samples = extra_frames * channels;
            self.history.drain(..extra_samples);
            self.history_start += extra_frames;
        }
    }

    fn copy_history(
        &self,
        first_frame: usize,
        end_frame: usize,
        output: &mut [i16],
        output_first: usize,
    ) {
        let channels = AUDIO_CHANNELS as usize;
        let copy_end = end_frame.min(self.history_start + self.history_frames());
        if first_frame < self.history_start || first_frame >= copy_end {
            return;
        }
        for frame in first_frame..copy_end {
            let src = (frame - self.history_start) * channels;
            let dst = (frame - output_first) * channels;
            output[dst..dst + channels].copy_from_slice(&self.history[src..src + channels]);
        }
    }

    pub fn decode_range(&mut self, start_seconds: f64, end_seconds: f64) -> Result<PcmAudio> {
        if !start_seconds.is_finite()
            || !end_seconds.is_finite()
            || start_seconds < 0.0
            || end_seconds <= start_seconds
        {
            bail!(
                "invalid audio decode range {start_seconds}..{end_seconds} for {}",
                self.path.display()
            );
        }
        let first_frame = (start_seconds * AUDIO_SAMPLE_RATE as f64).round() as usize;
        let end_frame = (end_seconds * AUDIO_SAMPLE_RATE as f64)
            .round()
            .max(first_frame as f64 + 1.0) as usize;
        let output_frames = end_frame - first_frame;
        let channels = AUDIO_CHANNELS as usize;
        let mut samples = vec![0i16; output_frames * channels];

        let max_continuous_gap = AUDIO_SAMPLE_RATE as usize * 2;
        let can_continue = self.continuous
            && ((first_frame >= self.reader_position
                && first_frame - self.reader_position <= max_continuous_gap)
                || (first_frame < self.reader_position && first_frame >= self.history_start));
        if can_continue {
            self.copy_history(first_frame, end_frame, &mut samples, first_frame);
        } else {
            let decode_start = (start_seconds - AAC_DECODE_PREROLL_SECONDS).max(0.0);
            let position_100ns = (decode_start * 10_000_000.0).round() as i64;
            let position = PROPVARIANT::from(position_100ns);
            unsafe {
                self.reader
                    .SetCurrentPosition(&windows::core::GUID::zeroed(), &position)
                    .context("seek audio source reader to range preroll")?;
            }
            self.clear_history();
        }

        if !can_continue || end_frame > self.reader_position {
            unsafe {
                loop {
                    let mut flags = 0u32;
                    let mut timestamp = 0i64;
                    let mut sample = None;
                    self.reader
                        .ReadSample(
                            MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                            0,
                            None,
                            Some(&mut flags),
                            Some(&mut timestamp),
                            Some(&mut sample),
                        )
                        .context("read ranged decoded audio sample")?;
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        break;
                    }
                    if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                        bail!("source reader reported an audio stream error");
                    }
                    let Some(sample) = sample else {
                        continue;
                    };
                    let decoded = read_pcm_sample(&sample)?;
                    let decoded_frames = decoded.len() / channels;
                    if decoded_frames == 0 {
                        continue;
                    }
                    let sample_first = timestamp_to_frame(timestamp);
                    let sample_end = sample_first + decoded_frames;
                    self.append_history(sample_first, &decoded, first_frame);
                    if sample_end <= first_frame {
                        continue;
                    }
                    if sample_first >= end_frame {
                        break;
                    }
                    let copy_first = sample_first.max(first_frame);
                    let copy_end = sample_end.min(end_frame);
                    for frame in copy_first..copy_end {
                        let src = (frame - sample_first) * channels;
                        let dst = (frame - first_frame) * channels;
                        samples[dst..dst + channels].copy_from_slice(&decoded[src..src + channels]);
                    }
                    if sample_end >= end_frame {
                        break;
                    }
                }
            }
        }
        Ok(PcmAudio {
            samples,
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
        })
    }

    pub fn decode_peaks_range(
        &mut self,
        start_seconds: f64,
        end_seconds: f64,
        bucket_seconds: f64,
    ) -> Result<AudioPeakBatch> {
        if bucket_seconds <= 0.0 || !bucket_seconds.is_finite() {
            bail!("invalid waveform bucket seconds {bucket_seconds}");
        }
        let pcm = self.decode_range(start_seconds, end_seconds)?;
        Ok(AudioPeakBatch {
            start_seconds,
            end_seconds,
            bucket_seconds,
            peaks: peaks_from_pcm(&pcm, bucket_seconds),
        })
    }
}

pub fn decode_audio_file_range(
    path: &Path,
    start_seconds: f64,
    end_seconds: f64,
) -> Result<PcmAudio> {
    AudioRangeReader::open(path)?.decode_range(start_seconds, end_seconds)
}

/// Peak amplitudes decoded from one source-time range. Buckets are relative to
/// `start_seconds`; each value is the maximum absolute sample in that bucket.
#[derive(Clone, Debug)]
pub struct AudioPeakBatch {
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub bucket_seconds: f64,
    pub peaks: Vec<f32>,
}

fn peaks_from_pcm(pcm: &PcmAudio, bucket_seconds: f64) -> Vec<f32> {
    if pcm.samples.is_empty() || bucket_seconds <= 0.0 || !bucket_seconds.is_finite() {
        return Vec::new();
    }
    let channels = pcm.channels.max(1) as usize;
    let frames = pcm.frame_count();
    let bucket_frames = (bucket_seconds * pcm.sample_rate as f64).round().max(1.0) as usize;
    let buckets = frames.div_ceil(bucket_frames);
    let mut peaks = vec![0.0f32; buckets];
    for frame in 0..frames {
        let bucket = (frame / bucket_frames).min(buckets - 1);
        let base = frame * channels;
        let mut amplitude = 0.0f32;
        for channel in 0..channels {
            amplitude = amplitude.max((pcm.samples[base + channel] as f32 / 32768.0).abs());
        }
        peaks[bucket] = peaks[bucket].max(amplitude);
    }
    peaks
}

type SharedPeakReader = Arc<Mutex<AudioRangeReader>>;

fn shared_peak_readers() -> &'static Mutex<HashMap<PathBuf, SharedPeakReader>> {
    static READERS: OnceLock<Mutex<HashMap<PathBuf, SharedPeakReader>>> = OnceLock::new();
    READERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn shared_peak_reader(path: &Path) -> Result<SharedPeakReader> {
    let key = path.to_path_buf();
    let mut readers = shared_peak_readers().lock().unwrap();
    if let Some(reader) = readers.get(&key) {
        return Ok(Arc::clone(reader));
    }
    // The waveform path is deliberately per-file serial: one owner reuses one
    // source reader instead of parallel chunk workers reopening the same MF
    // chain. Keep only a small working set so browsing many files cannot grow
    // the cache without bound.
    if readers.len() >= 4 {
        readers.clear();
    }
    let reader = Arc::new(Mutex::new(AudioRangeReader::open(path)?));
    readers.insert(key, Arc::clone(&reader));
    Ok(reader)
}

/// Decode only a source-time range and fold it directly into display peaks.
/// Waveform callers use this so the cost of opening a long recording follows
/// the visible source range instead of the file length. Repeated calls for one
/// file share a bounded, serialized source reader rather than reopening the MF
/// decoder chain for every chunk.
pub fn decode_audio_peaks_range(
    path: &Path,
    start_seconds: f64,
    end_seconds: f64,
    bucket_seconds: f64,
) -> Result<AudioPeakBatch> {
    if bucket_seconds <= 0.0 || !bucket_seconds.is_finite() {
        bail!("invalid waveform bucket seconds {bucket_seconds}");
    }
    let reader = shared_peak_reader(path)?;
    reader
        .lock()
        .unwrap()
        .decode_peaks_range(start_seconds, end_seconds, bucket_seconds)
}

/// Read the media duration without decoding the stream. This is used to size
/// progressive waveform caches for audio-only files whose duration is not in
/// the video probe metadata.
pub fn probe_audio_duration_seconds(path: &Path) -> Result<f64> {
    let _media_foundation = MediaFoundationLease::acquire()?;
    unsafe {
        let open_path = media_foundation_path(path);
        let wide: Vec<u16> = open_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let resolver = MFCreateSourceResolver().context("MFCreateSourceResolver")?;
        let mut object_type = MF_OBJECT_TYPE::default();
        let mut object = None;
        resolver
            .CreateObjectFromURL(
                windows::core::PCWSTR::from_raw(wide.as_ptr()),
                MF_RESOLUTION_MEDIASOURCE.0 as u32,
                None,
                &mut object_type,
                &mut object,
            )
            .with_context(|| format!("open media source {}", path.display()))?;
        let object = object.ok_or_else(|| anyhow!("media source resolver returned no object"))?;
        let source = object
            .cast::<IMFMediaSource>()
            .context("resolved object is not an IMFMediaSource")?;
        let descriptor = source
            .CreatePresentationDescriptor()
            .context("create audio presentation descriptor")?;
        let duration_100ns = descriptor
            .GetUINT64(&MF_PD_DURATION)
            .context("read audio presentation duration")?;
        let _ = source.Shutdown();
        if duration_100ns == 0 {
            bail!("{} has no positive audio duration", path.display());
        }
        Ok(duration_100ns as f64 / 10_000_000.0)
    }
}

struct ClipAudioRange<'a> {
    clip: &'a hl_editlist::Clip,
    output_start: f64,
    output_end: f64,
    transition_in: f64,
    transition_out: f64,
}

struct GameOneShot {
    output_start: f64,
    output_end: f64,
    source_start: f64,
}

fn speed_keeps_game_audio(speed: f64) -> bool {
    (GAME_AUDIO_MIN_RESAMPLE_SPEED..=GAME_AUDIO_MAX_RESAMPLE_SPEED).contains(&speed)
}

fn kill_oneshots_for_range(range: &ClipAudioRange<'_>) -> Vec<GameOneShot> {
    let mut result = Vec::new();
    for effect in &range.clip.effects {
        let Effect::Impact { at, .. } = effect;
        let clip_time = at.seconds();
        if speed_keeps_game_audio(range.clip.time_map.speed_at(clip_time)) {
            continue;
        }
        let output_event = range.output_start + clip_time;
        let output_start = (output_event - KILL_ONESHOT_PRE_SECONDS).max(range.output_start);
        let output_end = (output_event + KILL_ONESHOT_POST_SECONDS).min(range.output_end);
        if output_end <= output_start {
            continue;
        }
        let source_event = range.clip.source_range.start.seconds()
            + range.clip.time_map.map_output_time(clip_time);
        result.push(GameOneShot {
            output_start,
            output_end,
            source_start: source_event - (output_event - output_start),
        });
    }
    result
}

fn pcm_frame_linear<P: PcmSource + ?Sized>(pcm: &P, seconds: f64) -> Option<(f32, f32)> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let position = seconds * AUDIO_SAMPLE_RATE as f64;
    let base = position.floor() as usize;
    let fraction = (position - base as f64) as f32;
    let (l0, r0) = pcm.frame(base)?;
    if fraction <= f32::EPSILON {
        return Some((l0, r0));
    }
    let (l1, r1) = pcm.frame(base + 1).unwrap_or((l0, r0));
    Some((l0 + (l1 - l0) * fraction, r0 + (r1 - r0) * fraction))
}

fn smoothstep01(value: f64) -> f64 {
    let x = value.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn smooth_duck_gain(t: f64, start: f64, end: f64, gain: f64) -> f64 {
    if t < start {
        return 1.0;
    }
    if t < end {
        let attack = smoothstep01((t - start) / DUCK_ATTACK_SECONDS);
        return 1.0 + (gain - 1.0) * attack;
    }
    let release = 1.0 - smoothstep01((t - end) / DUCK_RELEASE_SECONDS);
    1.0 + (gain - 1.0) * release
}

/// Build the output mix in output time. Game audio follows the timeMap by
/// resampling in the beat-alignment range (0.85x through 1.15x). Strong slow
/// sections stay silent except for original-speed one-shot windows anchored
/// at authored impact events, preserving gunshot and kill-sound transients.
/// Music beds are then added with smooth fades and ducking ramps.
pub fn build_audio_timeline(
    edit: &EditList,
    game_audio: &HashMap<String, PcmAudio>,
    music_audio: &HashMap<String, PcmAudio>,
    output_duration: f64,
) -> Result<AudioTimeline> {
    build_audio_timeline_impl(
        edit,
        game_audio,
        music_audio,
        output_duration,
        AudioMasteringOptions::default(),
        0.0,
    )
}

fn build_audio_timeline_impl<G: PcmSource, M: PcmSource>(
    edit: &EditList,
    game_audio: &HashMap<String, G>,
    music_audio: &HashMap<String, M>,
    output_duration: f64,
    mastering: AudioMasteringOptions,
    output_time_offset: f64,
) -> Result<AudioTimeline> {
    if output_duration <= 0.0 || !output_duration.is_finite() {
        bail!("output duration must be positive to build audio");
    }
    let frame_count = (output_duration * AUDIO_SAMPLE_RATE as f64).round() as usize;
    let mut mix = vec![0.0f32; frame_count * AUDIO_CHANNELS as usize];
    let mut ranges = Vec::new();
    let starts = clip_start_times(edit);
    // クリップの終端と重なりは映像と同じフレーム格子から秒へ直す
    // （監査 hl#16。端数の秒を累積すると映像とゲーム音がずれた）。
    let fps = edit.project.output.fps.fps();
    let layout = hl_editlist::timeline_frame_layout(edit);
    for (clip_index, clip) in edit.tracks[0].clips.iter().enumerate() {
        let duration = layout
            .clip_frames
            .get(clip_index)
            .map(|frames| *frames as f64 / fps)
            .unwrap_or_else(|| {
                clip.time_map
                    .output_duration_for_source_duration(clip.source_range.duration.seconds())
            });
        let output_start = starts.get(clip_index).copied().unwrap_or(0.0);
        let overlap_seconds = |index: usize| {
            layout
                .overlap_frames
                .get(index)
                .map(|frames| *frames as f64 / fps)
                .unwrap_or(0.0)
        };
        let transition_in = if clip_index > 0 {
            overlap_seconds(clip_index - 1)
        } else {
            0.0
        };
        let transition_out = overlap_seconds(clip_index);
        ranges.push(ClipAudioRange {
            clip,
            output_start,
            output_end: output_start + duration,
            transition_in,
            transition_out,
        });
    }

    if edit.project.audio_policy == AudioPolicy::Keep {
        let oneshots = ranges
            .iter()
            .map(kill_oneshots_for_range)
            .collect::<Vec<_>>();
        let mut gain_states = vec![0.0f64; ranges.len()];
        let fade_step = 1.0 / (GAME_AUDIO_FADE_SECONDS * AUDIO_SAMPLE_RATE as f64);
        // 区間ごとに準備済みの写像・PCM 参照を持ち、その区間のサンプルだけを
        // 走査する（監査 hl#12）。重なる区間は従来どおり区間番号順に加算
        // される（外側が区間のループなので標本ごとの加算順は変わらない）。
        for (range_index, range) in ranges.iter().enumerate() {
            let prepared = range.clip.time_map.prepare();
            let Some(pcm) = game_audio.get(&range.clip.source_id) else {
                // PCM がなくても速度状態機械は進める必要はない
                //（従来も lookup 失敗で加算されないだけで状態は進んでいたが、
                // 出力には寄与しないため結果は同じ）。
                continue;
            };
            // 所属判定は標本ごとに従来どおり行うため、走査幅は包含するだけ
            // 広く取ればよい。
            let first_frame = ((range.output_start * AUDIO_SAMPLE_RATE as f64).floor() as isize - 1)
                .max(0) as usize;
            let last_frame = ((range.output_end * AUDIO_SAMPLE_RATE as f64).ceil() as usize + 1)
                .min(frame_count);
            for frame in first_frame..last_frame {
                let t = frame as f64 / AUDIO_SAMPLE_RATE as f64;
                if t < range.output_start || t >= range.output_end {
                    continue;
                }
                let out = frame * AUDIO_CHANNELS as usize;
                let clip_time = t - range.output_start;
                let speed = prepared.speed_at(clip_time);
                let oneshot = oneshots[range_index]
                    .iter()
                    .find(|oneshot| t >= oneshot.output_start && t < oneshot.output_end);
                let speed_keeps_audio = speed_keeps_game_audio(speed);
                let target = if speed_keeps_audio || oneshot.is_some() {
                    1.0
                } else {
                    0.0
                };
                let state = &mut gain_states[range_index];
                if target > *state {
                    *state = (*state + fade_step).min(target);
                } else {
                    *state = (*state - fade_step).max(target);
                }
                let clip_edge_gain = (clip_time / GAME_AUDIO_FADE_SECONDS)
                    .min((range.output_end - t) / GAME_AUDIO_FADE_SECONDS)
                    .clamp(0.0, 1.0);
                let mut gain = *state * clip_edge_gain;
                if range.transition_in > 0.0 && t < range.output_start + range.transition_in {
                    gain *= ((t - range.output_start) / range.transition_in).clamp(0.0, 1.0);
                }
                if range.transition_out > 0.0 && t > range.output_end - range.transition_out {
                    gain *= ((range.output_end - t) / range.transition_out).clamp(0.0, 1.0);
                }
                let source_time = if let Some(oneshot) = oneshot {
                    gain *= ((t - oneshot.output_start) / GAME_AUDIO_FADE_SECONDS)
                        .min((oneshot.output_end - t) / GAME_AUDIO_FADE_SECONDS)
                        .clamp(0.0, 1.0);
                    oneshot.source_start + (t - oneshot.output_start)
                } else {
                    let mapped = prepared.map_output_time(clip_time);
                    range.clip.source_range.start.seconds() + mapped
                };
                if gain <= 0.0 {
                    continue;
                }
                if let Some((left, right)) = pcm_frame_linear(pcm, source_time) {
                    mix[out] += left * gain as f32;
                    mix[out + 1] += right * gain as f32;
                }
            }
        }
    }

    for track in &edit.audio_tracks {
        let Some(pcm) = music_audio.get(&track.id) else {
            continue;
        };
        mix_music_track(track, pcm, output_duration, output_time_offset, &mut mix);
    }
    for event in &edit.sfx_events {
        mix_sfx_event(event, output_duration, &mut mix);
    }

    apply_mastering(&mut mix, mastering);
    let mut samples = vec![0i16; mix.len()];
    for (dst, value) in samples.iter_mut().zip(mix) {
        *dst = (value.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    }
    Ok(AudioTimeline {
        samples,
        sample_rate: AUDIO_SAMPLE_RATE,
        channels: AUDIO_CHANNELS,
    })
}

fn mix_music_track<P: PcmSource + ?Sized>(
    track: &AudioTrack,
    pcm: &P,
    output_duration: f64,
    output_time_offset: f64,
    mix: &mut [f32],
) {
    // 区間プロキシでは音声床の時刻は元の出力時間軸のまま保持され、
    // 描画で offset 分だけ戻す（監査 hl#21）。負の start はセグメント開始前から
    // 鳴っていることを意味し、フェードの経過時間が正しく再現される。
    let output_start = track.start.seconds() - output_time_offset;
    let source_start = track.source_start.seconds();
    if output_start >= output_duration || source_start >= pcm.duration_seconds() {
        return;
    }
    let file_available = pcm.duration_seconds() - source_start;
    // duration 省略時は「ファイル終端または出力終端まで」。出力終端は全体
    // タイムラインの長さなので、全体出力ではここで確定する。区間プロキシでは
    // 抽出側が元の終端で duration を確定済みなのでこの分岐には入らない（監査 hl#21）。
    let available = match track.duration {
        Some(duration) => duration.seconds().min(file_available),
        None => file_available.min(output_duration - output_start),
    };
    // フェードアウトは実効終端に対して評価する。区間プロキシでは実効終端が
    // 区間の外にありうるため出力長では切らない。ループの打ち切りだけ出力長で行う。
    let fade_end = output_start + available;
    let effective_end = fade_end.min(output_duration);
    if effective_end <= output_start {
        return;
    }
    let fade_in = track.fade_in.seconds();
    let fade_out = track.fade_out.seconds();
    let frame_count = mix.len() / AUDIO_CHANNELS as usize;
    let first = (output_start * AUDIO_SAMPLE_RATE as f64).ceil().max(0.0) as usize;
    let last = (effective_end * AUDIO_SAMPLE_RATE as f64)
        .ceil()
        .min(frame_count as f64) as usize;
    for frame in first..last {
        let t = frame as f64 / AUDIO_SAMPLE_RATE as f64;
        let elapsed = t - output_start;
        if elapsed < 0.0 {
            continue;
        }
        let source_frame = ((source_start + elapsed) * AUDIO_SAMPLE_RATE as f64).floor() as usize;
        let Some((left, right)) = pcm.frame(source_frame) else {
            continue;
        };
        let mut gain = track.volume;
        if fade_in > 0.0 {
            gain *= (elapsed / fade_in).clamp(0.0, 1.0);
        }
        if fade_out > 0.0 {
            gain *= ((fade_end - t) / fade_out).clamp(0.0, 1.0);
        }
        for duck in &track.ducking {
            let start = duck.start.seconds() - output_time_offset;
            let end = start + duck.duration.seconds();
            gain *= smooth_duck_gain(t, start, end, duck.gain);
        }
        let out = frame * AUDIO_CHANNELS as usize;
        mix[out] += left * gain as f32;
        mix[out + 1] += right * gain as f32;
    }
}

fn sfx_default_duration(kind: SfxKind) -> f64 {
    match kind {
        SfxKind::BassDrop => 0.55,
        SfxKind::Whoosh => 0.38,
    }
}

fn sfx_noise(index: usize, channel: u64) -> f64 {
    let mut z = (index as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(channel.wrapping_mul(0xbf58_476d_1ce4_e5b9));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    ((z >> 11) as f64 / ((1u64 << 53) as f64)) * 2.0 - 1.0
}

fn synth_sfx_frame(kind: SfxKind, t: f64, duration: f64, index: usize) -> (f64, f64) {
    if t < 0.0 || t >= duration {
        return (0.0, 0.0);
    }
    match kind {
        SfxKind::BassDrop => {
            // Exponential sweep from a small transient-rich low thump into the
            // sub region. The phase is the analytic integral of the sweep so
            // the oscillator is click-free apart from the intentional impact.
            let end_freq = 42.0;
            let sweep_start = 130.0 - end_freq;
            let rate = 5.0 / duration;
            let phase = std::f64::consts::TAU
                * (end_freq * t + sweep_start * (1.0 - (-rate * t).exp()) / rate);
            let attack = smoothstep01(t / 0.012);
            let release = (1.0 - t / duration).powf(1.45);
            let click = (std::f64::consts::TAU * 1050.0 * t).sin() * (-t * 95.0).exp() * 0.22;
            let body = phase.sin() + 0.35 * (phase * 2.0).sin();
            let value = (body * 0.82 + click).tanh() * attack * release;
            (value, value)
        }
        SfxKind::Whoosh => {
            // Deterministic stereo noise burst with a swept amplitude contour.
            // High-pass differentiation keeps it light instead of turning into
            // a rumble; the two channels use independent hashes for width.
            let envelope = (std::f64::consts::PI * t / duration).sin().powf(1.35);
            let sweep = 0.45 + 0.55 * (t / duration);
            let left_noise = sfx_noise(index, 0) - sfx_noise(index.saturating_sub(1), 0) * 0.72;
            let right_noise = sfx_noise(index, 1) - sfx_noise(index.saturating_sub(1), 1) * 0.72;
            let shimmer = (std::f64::consts::TAU * (550.0 + 1600.0 * sweep) * t).sin() * 0.12;
            (
                (left_noise * 0.34 + shimmer) * envelope,
                (right_noise * 0.34 + shimmer * 0.8) * envelope,
            )
        }
    }
}

fn mix_sfx_event(event: &SfxEvent, output_duration: f64, mix: &mut [f32]) {
    let start_seconds = event.at.seconds();
    let duration = event
        .duration
        .map(|duration| duration.seconds())
        .unwrap_or_else(|| sfx_default_duration(event.kind));
    if duration <= 0.0 || start_seconds >= output_duration || event.gain <= 0.0 {
        return;
    }
    let end_seconds = (start_seconds + duration).min(output_duration);
    let frame_count = mix.len() / AUDIO_CHANNELS as usize;
    let first = (start_seconds * AUDIO_SAMPLE_RATE as f64).ceil().max(0.0) as usize;
    let last = (end_seconds * AUDIO_SAMPLE_RATE as f64)
        .ceil()
        .min(frame_count as f64) as usize;
    for frame in first..last {
        let t = frame as f64 / AUDIO_SAMPLE_RATE as f64 - start_seconds;
        let local_index = frame.saturating_sub(first);
        let (left, right) = synth_sfx_frame(event.kind, t, duration, local_index);
        let gain = event.gain as f32;
        let out = frame * AUDIO_CHANNELS as usize;
        mix[out] += left as f32 * gain;
        mix[out + 1] += right as f32 * gain;
    }
}

/// Write a PCM16 stereo WAV. This is test/demo infrastructure for generating
/// copyright-free synthetic music beds without invoking an external encoder.
pub fn write_wav_pcm16(
    path: &Path,
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * channels as u32 * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, out).with_context(|| format!("write WAV {}", path.display()))?;
    Ok(())
}

/// Deterministic click/pluck-like synthetic bed used by tests and the Phase 1b
/// demo. It is generated locally and carries no external copyright.
pub fn synthetic_click_track(duration_seconds: f64, bpm: f64) -> Vec<i16> {
    let frames = (duration_seconds * AUDIO_SAMPLE_RATE as f64).round() as usize;
    let mut samples = vec![0i16; frames * AUDIO_CHANNELS as usize];
    let beat = 60.0 / bpm;
    let mut onset = 0.0;
    while onset < duration_seconds {
        let start = (onset * AUDIO_SAMPLE_RATE as f64).round() as usize;
        let length = (0.09 * AUDIO_SAMPLE_RATE as f64) as usize;
        for i in 0..length.min(frames.saturating_sub(start)) {
            let t = i as f64 / AUDIO_SAMPLE_RATE as f64;
            let envelope = (-t * 55.0).exp();
            let value = (2.0 * std::f64::consts::PI * 880.0 * t).sin()
                + 0.35 * (2.0 * std::f64::consts::PI * 1760.0 * t).sin();
            let sample = (value * envelope * 0.32 * 32767.0) as i16;
            let base = (start + i) * AUDIO_CHANNELS as usize;
            samples[base] = samples[base].saturating_add(sample);
            samples[base + 1] = samples[base + 1].saturating_add(sample);
        }
        onset += beat;
    }
    samples
}

/// Decode source/music audio and build the complete output-time audio timeline.
/// This lives outside `render` so smart rendering can use the same timeline
/// without creating a pipeline/render module cycle.
///
/// Only source ranges that can appear in the output are decoded. Ranges are
/// keyed by canonical path before role assignment, so a replay used both as
/// game audio and as a music bed is decoded once; the sparse PCM keeps absolute
/// source-time indices without allocating the unused portions of the file.
pub(crate) fn prepare_audio(
    edit: &EditList,
    base_dir: &Path,
    output_duration: f64,
    mastering: AudioMasteringOptions,
    output_time_offset: f64,
) -> Result<Option<AudioTimeline>> {
    if !hl_editlist::editlist_has_audio(edit) {
        return Ok(None);
    }

    let mut ranges_by_path: HashMap<PathBuf, Vec<(f64, f64)>> = HashMap::new();
    let mut open_paths: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut source_paths = HashMap::new();
    let mut music_paths = HashMap::new();
    if edit.project.audio_policy == AudioPolicy::Keep {
        for clip in &edit.tracks[0].clips {
            let Some(source) = edit
                .sources
                .iter()
                .find(|source| source.id == clip.source_id)
            else {
                continue;
            };
            let path = resolve_path(base_dir, &source.path);
            let key = path_key(&path);
            source_paths.insert(source.id.clone(), key.clone());
            open_paths.entry(key.clone()).or_insert(path);
            let clip_start = clip.source_range.start.seconds();
            let start = (clip_start - KILL_ONESHOT_PRE_SECONDS).max(0.0);
            let end = clip_start + clip.source_range.duration.seconds() + KILL_ONESHOT_POST_SECONDS;
            ranges_by_path.entry(key).or_default().push((start, end));
        }
    }
    for track in &edit.audio_tracks {
        let Some((start, end)) = music_source_range(track, output_duration, output_time_offset)
        else {
            continue;
        };
        let path = resolve_path(base_dir, &track.path);
        let key = path_key(&path);
        music_paths.insert(track.id.clone(), key.clone());
        open_paths.entry(key.clone()).or_insert(path);
        ranges_by_path.entry(key).or_default().push((start, end));
    }

    let mut decoded_by_path: HashMap<PathBuf, Arc<SparsePcmAudio>> = HashMap::new();
    for (path, ranges) in ranges_by_path {
        let open_path = open_paths.get(&path).unwrap_or(&path).clone();
        let mut sparse = SparsePcmAudio::new();
        for (start, end) in merge_ranges(ranges) {
            let pcm = decode_audio_file_range(&open_path, start, end).with_context(|| {
                format!(
                    "decode audio range {start:.6}..{end:.6} in {}",
                    open_path.display()
                )
            })?;
            sparse.push_segment(start, pcm);
        }
        decoded_by_path.insert(path, Arc::new(sparse));
    }

    let mut game_audio = HashMap::new();
    for (source_id, path) in source_paths {
        if let Some(pcm) = decoded_by_path.get(&path) {
            game_audio.insert(source_id, pcm.clone());
        }
    }
    let mut music_audio = HashMap::new();
    for (track_id, path) in music_paths {
        if let Some(pcm) = decoded_by_path.get(&path) {
            music_audio.insert(track_id, pcm.clone());
        }
    }
    Ok(Some(build_audio_timeline_impl(
        edit,
        &game_audio,
        &music_audio,
        output_duration,
        mastering,
        output_time_offset,
    )?))
}

fn path_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn merge_ranges(mut ranges: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    ranges.retain(|(start, end)| end > start && *start >= 0.0);
    ranges.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1 + AAC_DECODE_PREROLL_SECONDS
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
    }
    merged
}

fn music_source_range(
    track: &AudioTrack,
    output_duration: f64,
    output_time_offset: f64,
) -> Option<(f64, f64)> {
    // 出力の窓はローカル [0, output_duration)、トラックの時刻は offset を引いた
    // ローカル時間軸で評価する。セグメント開始時点で既に経過した分だけ
    // ソースの読み始めも進む（監査 hl#21）。
    let output_start = track.start.seconds() - output_time_offset;
    if output_start >= output_duration {
        return None;
    }
    let output_end = track
        .duration
        .map(|duration| output_start + duration.seconds())
        .unwrap_or(f64::INFINITY)
        .min(output_duration);
    if output_end <= 0.0 || output_end <= output_start {
        return None;
    }
    let elapsed_start = (0.0 - output_start).max(0.0);
    let elapsed_end = output_end - output_start;
    if elapsed_end <= elapsed_start {
        return None;
    }
    let source_start = track.source_start.seconds();
    Some((source_start + elapsed_start, source_start + elapsed_end))
}

fn resolve_path(base_dir: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hl_editlist::{
        Clip, Codec, ColorSpace, DuckingRegion, EncoderKind, FrameSynthesis, OutputSettings,
        Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange, Track,
        TrackKind,
    };

    fn pcm_constant(frames: usize, value: i16) -> PcmAudio {
        let mut samples = vec![0i16; frames * 2];
        for frame in 0..frames {
            samples[frame * 2] = value;
            samples[frame * 2 + 1] = value;
        }
        PcmAudio {
            samples,
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
        }
    }

    fn base_edit(speed: f64) -> EditList {
        EditList {
            schema_version: 1,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 12_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: AudioPolicy::Keep,
                lut: None,
            },
            sources: vec![Source {
                id: "src".into(),
                path: "src.mp4".into(),
                fps: 60.0,
                width: 320,
                height: 192,
                duration: RationalTime::new(2, 1),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::LiveRecording,
            }],
            markers: Vec::new(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: vec![Clip {
                    id: "clip".into(),
                    source_id: "src".into(),
                    source_range: TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(1, 1),
                    },
                    time_map: TimeMap::constant(speed),
                    frame_synthesis: FrameSynthesis::Nearest,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                }],
            }],
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn synthesized_sfx_is_deterministic_and_placed_on_output_timeline() {
        let mut edit = base_edit(1.0);
        edit.sfx_events.push(SfxEvent {
            id: "drop".into(),
            at: RationalTime::new(1, 4),
            kind: SfxKind::BassDrop,
            gain: 0.8,
            duration: Some(RationalTime::new(2, 5)),
        });
        let game = HashMap::new();
        let music = HashMap::new();
        let a = build_audio_timeline(&edit, &game, &music, 1.0).unwrap();
        let b = build_audio_timeline(&edit, &game, &music, 1.0).unwrap();
        assert_eq!(a.samples, b.samples);
        let before = &a.samples[..AUDIO_SAMPLE_RATE as usize / 4];
        assert!(before.iter().all(|sample| *sample == 0));
        assert!(a.samples.iter().any(|sample| sample.abs() > 1_000));
    }

    #[test]
    fn keep_copies_unit_speed_audio_and_mutes_unanchored_strong_slow() {
        let mut game = HashMap::new();
        game.insert(
            "src".to_string(),
            pcm_constant(AUDIO_SAMPLE_RATE as usize * 2, 10_000),
        );
        let music = HashMap::new();

        let edit = base_edit(1.0);
        let timeline = build_audio_timeline(&edit, &game, &music, 1.0).unwrap();
        let middle = &timeline.samples[AUDIO_SAMPLE_RATE as usize / 2..AUDIO_SAMPLE_RATE as usize];
        assert!(middle.iter().all(|v| *v != 0));
        assert_eq!(timeline.samples[0], 0, "clip entry uses a short ramp");

        let edit = base_edit(0.5);
        let timeline = build_audio_timeline(&edit, &game, &music, 2.0).unwrap();
        assert!(timeline.samples.iter().all(|v| *v == 0));
    }

    #[test]
    fn keep_resamples_moderate_beat_alignment_speed_instead_of_muting() {
        let mut game = HashMap::new();
        game.insert(
            "src".to_string(),
            pcm_constant(AUDIO_SAMPLE_RATE as usize * 2, 10_000),
        );
        let music = HashMap::new();
        let edit = base_edit(1.03);
        let output_duration = 1.0 / 1.03;
        let timeline = build_audio_timeline(&edit, &game, &music, output_duration).unwrap();
        let middle = (output_duration * 0.5 * AUDIO_SAMPLE_RATE as f64) as usize * 2;
        assert!(timeline.samples[middle].abs() > 5_000);
    }

    #[test]
    fn strong_slow_keeps_original_rate_impact_one_shot() {
        let mut edit = base_edit(0.25);
        edit.tracks[0].clips[0].effects.push(Effect::Impact {
            at: RationalTime::new(1, 1),
            punch: 1.0,
            punch_kind: hl_editlist::PunchKind::Impact,
            shake: 0.0,
            shake_params: None,
            flash: 0.0,
            intensity: 1.0,
            radial_blur: 0.0,
            chromatic_aberration: 0.0,
        });
        let mut game = HashMap::new();
        game.insert(
            "src".to_string(),
            pcm_constant(AUDIO_SAMPLE_RATE as usize * 2, 10_000),
        );
        let music = HashMap::new();
        let timeline = build_audio_timeline(&edit, &game, &music, 4.0).unwrap();
        let at = |seconds: f64| timeline.samples[(seconds * AUDIO_SAMPLE_RATE as f64) as usize * 2];
        assert!(at(1.5).abs() > 5_000, "impact one-shot should be audible");
        assert_eq!(at(3.0), 0, "unanchored strong slow remains silent");
    }

    #[test]
    fn ducking_uses_attack_and_release_ramps() {
        assert_eq!(smooth_duck_gain(0.24, 0.25, 0.5, 0.25), 1.0);
        let early = smooth_duck_gain(0.255, 0.25, 0.5, 0.25);
        assert!(early > 0.25 && early < 1.0, "early gain {early}");
        assert!((smooth_duck_gain(0.4, 0.25, 0.5, 0.25) - 0.25).abs() < 1e-9);
        let release = smooth_duck_gain(0.54, 0.25, 0.5, 0.25);
        assert!(release > 0.25 && release < 1.0, "release gain {release}");
        assert_eq!(smooth_duck_gain(0.59, 0.25, 0.5, 0.25), 1.0);
    }

    #[test]
    fn music_duration_trim_silences_samples_after_effective_end() {
        let mut edit = base_edit(1.0);
        edit.audio_tracks.push(AudioTrack {
            id: "bgm".into(),
            path: "bgm.wav".into(),
            start: RationalTime::ZERO,
            source_start: RationalTime::ZERO,
            duration: Some(RationalTime::new(1, 4)),
            volume: 1.0,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: Vec::new(),
        });
        let game = HashMap::new();
        let mut music = HashMap::new();
        music.insert(
            "bgm".to_string(),
            pcm_constant(AUDIO_SAMPLE_RATE as usize * 2, 10_000),
        );
        let timeline = build_audio_timeline(&edit, &game, &music, 1.0).unwrap();
        let at = |seconds: f64| timeline.samples[(seconds * AUDIO_SAMPLE_RATE as f64) as usize * 2];
        assert_ne!(at(0.2), 0);
        assert_eq!(at(0.3), 0);
    }

    #[test]
    fn music_fades_and_ducking_change_gain() {
        let mut edit = base_edit(1.0);
        edit.audio_tracks.push(AudioTrack {
            id: "bgm".into(),
            path: "bgm.wav".into(),
            start: RationalTime::ZERO,
            source_start: RationalTime::ZERO,
            duration: None,
            volume: 1.0,
            fade_in: RationalTime::new(1, 2),
            fade_out: RationalTime::ZERO,
            ducking: vec![DuckingRegion {
                start: RationalTime::new(1, 4),
                duration: RationalTime::new(1, 4),
                gain: 0.25,
            }],
        });
        let game = HashMap::new();
        let mut music = HashMap::new();
        music.insert(
            "bgm".to_string(),
            pcm_constant(AUDIO_SAMPLE_RATE as usize * 2, 10_000),
        );
        let timeline = build_audio_timeline(&edit, &game, &music, 1.0).unwrap();
        let at = |seconds: f64| timeline.samples[(seconds * AUDIO_SAMPLE_RATE as f64) as usize * 2];
        assert!(
            at(0.1).abs() < at(0.2).abs(),
            "fade-in should grow: {} vs {}",
            at(0.1),
            at(0.2)
        );
        assert!(
            at(0.3).abs() < at(0.9).abs(),
            "ducking should lower gain: {} vs {}",
            at(0.3),
            at(0.9)
        );
    }

    #[test]
    fn pcm_peaks_use_max_absolute_sample_per_bucket() {
        let mut pcm = pcm_constant(AUDIO_SAMPLE_RATE as usize, 0);
        pcm.samples[0] = 1_000;
        pcm.samples[2 * (AUDIO_SAMPLE_RATE as usize / 2) + 1] = -2_000;
        let peaks = peaks_from_pcm(&pcm, 0.5);
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0] - 1_000.0 / 32768.0).abs() < 1e-6);
        assert!((peaks[1] - 2_000.0 / 32768.0).abs() < 1e-6);
    }

    #[test]
    fn wav_duration_probe_does_not_decode() {
        let dir = std::env::temp_dir().join(format!("hl-audio-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("duration.wav");
        let pcm = pcm_constant(AUDIO_SAMPLE_RATE as usize / 2, 1_000);
        write_wav_pcm16(&wav, &pcm.samples, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u16).unwrap();
        let duration = probe_audio_duration_seconds(&wav).unwrap();
        assert!((duration - 0.5).abs() < 0.03, "duration {duration}");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn pcm_varying(frames: usize) -> PcmAudio {
        // 位置のずれを検出できるよう、時間で変化する値を入れる。
        let mut samples = vec![0i16; frames * 2];
        for frame in 0..frames {
            let value = ((frame / 7) % 1800) as i16 - 900;
            samples[frame * 2] = value;
            samples[frame * 2 + 1] = value;
        }
        PcmAudio {
            samples,
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
        }
    }

    fn mastering_off() -> AudioMasteringOptions {
        AudioMasteringOptions {
            enabled: false,
            ..AudioMasteringOptions::default()
        }
    }

    #[test]
    fn segment_offset_mixing_matches_full_timeline_sample_for_sample() {
        // 監査 hl#21: 区間プロキシの音声は、全体出力の同時刻と一致しなければ
        // ならない。フェード途中・ダッキング跨ぎ・ソース位置のずれを確かめる。
        let track = |duration: Option<RationalTime>| AudioTrack {
            id: "bgm".into(),
            path: "bgm.wav".into(),
            start: RationalTime::new(1, 2),
            source_start: RationalTime::new(1, 1),
            duration,
            volume: 1.0,
            fade_in: RationalTime::new(5, 2),
            fade_out: RationalTime::new(3, 2),
            ducking: vec![DuckingRegion {
                start: RationalTime::new(11, 5),
                duration: RationalTime::new(2, 5),
                gain: 0.3,
            }],
        };
        let mut full_edit = base_edit(1.0);
        full_edit.audio_tracks.push(track(None));
        // 抽出後の区間: 音声は元の時間軸のまま、duration は元の終端(4.0)で確定。
        let mut segment_edit = base_edit(1.0);
        segment_edit
            .audio_tracks
            .push(track(Some(RationalTime::new(7, 2))));

        let game: HashMap<String, PcmAudio> = HashMap::new();
        let mut music = HashMap::new();
        music.insert(
            "bgm".to_string(),
            pcm_varying(AUDIO_SAMPLE_RATE as usize * 8),
        );

        let full = build_audio_timeline_impl(&full_edit, &game, &music, 4.0, mastering_off(), 0.0)
            .unwrap();
        // 区間 [2.0, 3.0)。ダッキング(2.2-2.6)とフェードイン残りを跨ぐ。
        let segment =
            build_audio_timeline_impl(&segment_edit, &game, &music, 1.0, mastering_off(), 2.0)
                .unwrap();

        let offset_frames = (2.0 * AUDIO_SAMPLE_RATE as f64) as usize;
        let mut compared = 0usize;
        for frame in 1000..(AUDIO_SAMPLE_RATE as usize - 1000) {
            let local = segment.samples[frame * 2];
            let reference = full.samples[(frame + offset_frames) * 2];
            assert!(
                (local as i32 - reference as i32).abs() <= 2,
                "frame {frame}: segment {local} != full {reference}"
            );
            compared += 1;
        }
        assert!(compared > 40_000);
    }
}
