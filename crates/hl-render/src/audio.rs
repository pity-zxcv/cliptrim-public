use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use hl_editlist::{AudioPolicy, AudioTrack, EditList};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u32 = 2;
pub const AAC_BITRATE: u32 = 192_000;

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

fn ensure_media_foundation() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, 0).context("MFStartup for audio decoding")?;
    }
    Ok(())
}

/// Decode the first audio stream of a media file through Media Foundation's
/// source reader. The reader inserts the platform AAC decoder and conversion
/// transforms needed to produce 48 kHz stereo PCM16.
pub fn decode_audio_file(path: &Path) -> Result<PcmAudio> {
    ensure_media_foundation()?;
    unsafe {
        let wide: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let reader =
            MFCreateSourceReaderFromURL(windows::core::PCWSTR::from_raw(wide.as_ptr()), None)
                .with_context(|| format!("MFCreateSourceReaderFromURL {}", path.display()))?;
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
            let buffer = sample
                .ConvertToContiguousBuffer()
                .context("audio sample has no contiguous buffer")?;
            let mut ptr = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(ptr, length as usize);
            let frame_bytes = AUDIO_CHANNELS as usize * 2;
            let frame_count = bytes.len() / frame_bytes;
            let mut decoded = vec![0i16; frame_count * AUDIO_CHANNELS as usize];
            for (dst, src) in decoded.iter_mut().zip(bytes.as_chunks::<2>().0) {
                *dst = i16::from_le_bytes(*src);
            }
            buffer.Unlock()?;

            let relative_100ns = timestamp - first;
            let start_frame = if relative_100ns <= 0 {
                0usize
            } else {
                ((relative_100ns as u128 * AUDIO_SAMPLE_RATE as u128 + 5_000_000) / 10_000_000)
                    as usize
            };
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

struct ClipAudioRange<'a> {
    clip: &'a hl_editlist::Clip,
    output_start: f64,
    output_end: f64,
}

/// Build the output mix in output time. Game audio is sampled only where the
/// instantaneous timeMap speed is exactly 1.0; all speed-altered portions are
/// silence. Music beds are then added with fades and simple ducking regions.
pub fn build_audio_timeline(
    edit: &EditList,
    game_audio: &HashMap<String, PcmAudio>,
    music_audio: &HashMap<String, PcmAudio>,
    output_duration: f64,
) -> Result<AudioTimeline> {
    if output_duration <= 0.0 || !output_duration.is_finite() {
        bail!("output duration must be positive to build audio");
    }
    let frame_count = (output_duration * AUDIO_SAMPLE_RATE as f64).round() as usize;
    let mut mix = vec![0.0f32; frame_count * AUDIO_CHANNELS as usize];
    let mut ranges = Vec::new();
    let mut output_start = 0.0;
    for clip in &edit.tracks[0].clips {
        let duration = clip
            .time_map
            .output_duration_for_source_duration(clip.source_range.duration.seconds());
        ranges.push(ClipAudioRange {
            clip,
            output_start,
            output_end: output_start + duration,
        });
        output_start += duration;
    }

    if edit.project.audio_policy == AudioPolicy::Keep {
        let mut range_index = 0usize;
        for frame in 0..frame_count {
            let t = frame as f64 / AUDIO_SAMPLE_RATE as f64;
            while range_index + 1 < ranges.len() && t >= ranges[range_index].output_end {
                range_index += 1;
            }
            let Some(range) = ranges.get(range_index) else {
                break;
            };
            if t >= range.output_end {
                continue;
            }
            let clip_time = t - range.output_start;
            let speed = range.clip.time_map.speed_at(clip_time);
            if (speed - 1.0).abs() > 1e-9 {
                continue;
            }
            let mapped = range.clip.time_map.map_output_time(clip_time);
            let source_time = range.clip.source_range.start.seconds() + mapped;
            let Some(pcm) = game_audio.get(&range.clip.source_id) else {
                continue;
            };
            let source_frame = (source_time * AUDIO_SAMPLE_RATE as f64).round() as usize;
            if let Some((left, right)) = pcm.frame(source_frame) {
                let out = frame * AUDIO_CHANNELS as usize;
                mix[out] += left;
                mix[out + 1] += right;
            }
        }
    }

    for track in &edit.audio_tracks {
        let Some(pcm) = music_audio.get(&track.id) else {
            continue;
        };
        mix_music_track(track, pcm, output_duration, &mut mix);
    }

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

fn mix_music_track(track: &AudioTrack, pcm: &PcmAudio, output_duration: f64, mix: &mut [f32]) {
    let output_start = track.start.seconds();
    let source_start = track.source_start.seconds();
    if output_start >= output_duration || source_start >= pcm.duration_seconds() {
        return;
    }
    let file_available = pcm.duration_seconds() - source_start;
    let available = track
        .duration
        .map(|duration| duration.seconds().min(file_available))
        .unwrap_or(file_available);
    let effective_end = (output_start + available).min(output_duration);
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
            gain *= ((effective_end - t) / fade_out).clamp(0.0, 1.0);
        }
        for duck in &track.ducking {
            let start = duck.start.seconds();
            let end = start + duck.duration.seconds();
            if t >= start && t < end {
                gain *= duck.gain;
            }
        }
        let out = frame * AUDIO_CHANNELS as usize;
        mix[out] += left * gain as f32;
        mix[out + 1] += right * gain as f32;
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
pub(crate) fn prepare_audio(
    edit: &EditList,
    base_dir: &Path,
    output_duration: f64,
) -> Result<Option<AudioTimeline>> {
    if edit.project.audio_policy != AudioPolicy::Keep && edit.audio_tracks.is_empty() {
        return Ok(None);
    }
    let mut game_audio = HashMap::new();
    if edit.project.audio_policy == AudioPolicy::Keep {
        for source in &edit.sources {
            if !edit.tracks[0]
                .clips
                .iter()
                .any(|clip| clip.source_id == source.id)
            {
                continue;
            }
            let path = resolve_path(base_dir, &source.path);
            let pcm = decode_audio_file(&path)
                .with_context(|| format!("decode game audio for source '{}'", source.id))?;
            game_audio.insert(source.id.clone(), pcm);
        }
    }
    let mut music_audio = HashMap::new();
    for track in &edit.audio_tracks {
        let path = resolve_path(base_dir, &track.path);
        let pcm = decode_audio_file(&path)
            .with_context(|| format!("decode audio track '{}' {}", track.id, path.display()))?;
        music_audio.insert(track.id.clone(), pcm);
    }
    Ok(Some(build_audio_timeline(
        edit,
        &game_audio,
        &music_audio,
        output_duration,
    )?))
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
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn keep_copies_audio_at_unit_speed_and_mutes_other_speeds() {
        let mut game = HashMap::new();
        game.insert(
            "src".to_string(),
            pcm_constant(AUDIO_SAMPLE_RATE as usize * 2, 10_000),
        );
        let music = HashMap::new();

        let edit = base_edit(1.0);
        let timeline = build_audio_timeline(&edit, &game, &music, 1.0).unwrap();
        assert!(timeline.samples.iter().all(|v| *v != 0));

        let edit = base_edit(0.5);
        let timeline = build_audio_timeline(&edit, &game, &music, 2.0).unwrap();
        assert!(timeline.samples.iter().all(|v| *v == 0));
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
            at(0.3).abs() < at(0.75).abs(),
            "ducking should lower gain: {} vs {}",
            at(0.3),
            at(0.75)
        );
    }
}
