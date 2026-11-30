use std::io::{Read, Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_media::export::sample_table::{self, Mp4SampleTable, Mp4SampleTrack};
use cliptrim_media::native::mp4::{self, Mp4Header};
use shiguredo_mp4::boxes::{
    Brand, Co64Box, CttsBox, CttsEntry, DinfBox, EdtsBox, ElstBox, ElstEntry, FtypBox, HdlrBox,
    Hvc1Box, MdhdBox, MdiaBox, MediaHeader, MinfBox, MoovBox, MvhdBox, SampleEntry, SmhdBox,
    StblBox, StcoBox, StscBox, StscEntry, StsdBox, StssBox, StszBox, SttsBox, TkhdBox, TrakBox,
    UnknownBox, VmhdBox,
};
use shiguredo_mp4::{BoxSize, BoxType, Either, Encode, FixedPointNumber, Mp4FileTime};

const MOVIE_TIMESCALE: u32 = 1000;

/// One MP4 input that donates compressed packets.
pub struct PacketMuxInput {
    path: PathBuf,
    header: Mp4Header,
    table: Mp4SampleTable,
    video_trak: Option<usize>,
    audio_trak: Option<usize>,
}

impl PacketMuxInput {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("packet input not found: {}", path.display()))?;
        let path_string = path.to_string_lossy().to_string();
        let header = mp4::read_header(&path).map_err(|e| anyhow!(e.to_string()))?;
        let table = sample_table::try_read(&path_string)
            .ok_or_else(|| anyhow!("unsupported packet input sample table: {}", path.display()))?;
        let mut video_trak = None;
        let mut audio_trak = None;
        for (index, track) in table.tracks.iter().enumerate() {
            match track.handler_type.as_str() {
                "vide" if video_trak.is_none() => video_trak = Some(index),
                "soun" if audio_trak.is_none() => audio_trak = Some(index),
                _ => {}
            }
        }
        if video_trak.is_none() && audio_trak.is_none() {
            bail!("no video or audio track: {}", path.display());
        }
        Ok(Self {
            path,
            header,
            table,
            video_trak,
            audio_trak,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn video_track(&self) -> &Mp4SampleTrack {
        &self.table.tracks[self.video_trak.expect("packet input has no video track")]
    }

    pub fn audio_track(&self) -> Option<&Mp4SampleTrack> {
        self.audio_trak.map(|index| &*self.table.tracks[index])
    }

    pub fn video_sample_entry(&self) -> &SampleEntry {
        &self.header.moov.trak_boxes[self.video_trak.expect("packet input has no video track")]
            .mdia_box
            .minf_box
            .stbl_box
            .stsd_box
            .entries[0]
    }

    pub fn audio_sample_entry(&self) -> Option<&SampleEntry> {
        self.audio_trak.map(|index| {
            &self.header.moov.trak_boxes[index]
                .mdia_box
                .minf_box
                .stbl_box
                .stsd_box
                .entries[0]
        })
    }

    pub fn h264_parameter_sets(&self) -> Result<Option<H264ParameterSets>> {
        match self.video_parameter_sets()? {
            Some(VideoParameterSets::H264(sets)) => Ok(Some(sets)),
            _ => Ok(None),
        }
    }

    pub fn video_parameter_sets(&self) -> Result<Option<VideoParameterSets>> {
        let Some(video_trak) = self.video_trak else {
            return Ok(None);
        };
        let Some(entry) = self
            .header
            .moov
            .trak_boxes
            .get(video_trak)
            .and_then(|trak| trak.mdia_box.minf_box.stbl_box.stsd_box.entries.first())
        else {
            return Ok(None);
        };
        match entry {
            SampleEntry::Avc1(avc1) => Ok(Some(VideoParameterSets::H264(H264ParameterSets {
                sps: avc1.avcc_box.sps_list.clone(),
                pps: avc1.avcc_box.pps_list.clone(),
                length_size: usize::from(avc1.avcc_box.length_size_minus_one.get()) + 1,
            }))),
            SampleEntry::Hev1(hev1) => Ok(Some(VideoParameterSets::Hevc(
                HevcParameterSets::from_hvcc(&hev1.hvcc_box),
            ))),
            SampleEntry::Hvc1(hvc1) => Ok(Some(VideoParameterSets::Hevc(
                HevcParameterSets::from_hvcc(&hvc1.hvcc_box),
            ))),
            _ => Ok(None),
        }
    }

    pub fn video_profile_name(&self) -> String {
        match self.video_sample_entry() {
            SampleEntry::Avc1(avc1) => format!(
                "profile_idc {} level {}",
                avc1.avcc_box.avc_profile_indication, avc1.avcc_box.avc_level_indication
            ),
            SampleEntry::Hev1(_) | SampleEntry::Hvc1(_) => "hevc".to_string(),
            other => format!("{other:?}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H264ParameterSets {
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
    pub length_size: usize,
}

impl H264ParameterSets {
    pub fn length_prefixed(&self) -> Result<Vec<u8>> {
        if self.length_size != 4 {
            bail!("H.264 parameter injection currently requires 4-byte NAL lengths");
        }
        let mut out = Vec::new();
        for nalu in self.sps.iter().chain(self.pps.iter()) {
            out.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
            out.extend_from_slice(nalu);
        }
        Ok(out)
    }

    pub fn avcc_key(&self) -> Vec<u8> {
        let mut key = Vec::new();
        for nalu in self.sps.iter().chain(self.pps.iter()) {
            key.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
            key.extend_from_slice(nalu);
        }
        key
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HevcParameterSets {
    pub nalus: Vec<Vec<u8>>,
    pub length_size: usize,
}

impl HevcParameterSets {
    fn from_hvcc(hvcc: &shiguredo_mp4::boxes::HvccBox) -> Self {
        let mut nalus = Vec::new();
        for array in &hvcc.nalu_arrays {
            nalus.extend(array.nalus.iter().cloned());
        }
        Self {
            nalus,
            length_size: usize::from(hvcc.length_size_minus_one.get()) + 1,
        }
    }

    pub fn length_prefixed(&self) -> Result<Vec<u8>> {
        if self.length_size != 4 {
            bail!("HEVC parameter injection currently requires 4-byte NAL lengths");
        }
        let mut out = Vec::new();
        for nalu in &self.nalus {
            out.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
            out.extend_from_slice(nalu);
        }
        Ok(out)
    }

    pub fn hvcc_key(&self) -> Vec<u8> {
        let mut key = Vec::new();
        for nalu in &self.nalus {
            key.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
            key.extend_from_slice(nalu);
        }
        key
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoParameterSets {
    H264(H264ParameterSets),
    Hevc(HevcParameterSets),
}

impl VideoParameterSets {
    pub fn length_prefixed(&self) -> Result<Vec<u8>> {
        match self {
            Self::H264(sets) => sets.length_prefixed(),
            Self::Hevc(sets) => sets.length_prefixed(),
        }
    }

    pub fn key(&self) -> Vec<u8> {
        match self {
            Self::H264(sets) => sets.avcc_key(),
            Self::Hevc(sets) => sets.hvcc_key(),
        }
    }
}

/// A contiguous compressed packet range in one input.
#[derive(Clone, Debug)]
pub struct PacketCopySegment {
    pub input: usize,
    pub video_first: usize,
    pub video_count: usize,
    /// Explicit decode-order source packet ordinals. `None` is the contiguous
    /// range `video_first..video_first + video_count`; smart rendering uses an
    /// explicit list so open-GOP leading pictures can be omitted at a copy
    /// start without reordering the output decode sequence.
    pub video_indices: Option<Vec<usize>>,
    pub audio_first: Option<usize>,
    pub audio_count: usize,
    /// Prefix this segment's first packet with its own codec parameter sets.
    /// This is used only for concatenating independently encoded segments,
    /// never for lossless smart-copy verification.
    pub inject_video_parameter_sets: bool,
}

/// A contiguous compressed audio packet range. Unlike [`PacketCopySegment`],
/// this is independent of video segment boundaries, so one continuously encoded
/// AAC stream can accompany a video track assembled from several GOP pieces.
#[derive(Clone, Debug)]
pub struct PacketAudioCopySegment {
    pub input: usize,
    pub audio_first: usize,
    pub audio_count: usize,
    /// Offset from the first copied packet's PTS to the first presented audio
    /// time, in the input audio track's timescale. This carries hidden AAC
    /// preroll packets while letting edit-list entries skip them in playback.
    pub presentation_start_ticks: i64,
    /// Presented duration in the input audio track's timescale. Zero selects
    /// the physically copied span after `presentation_start_ticks`.
    pub presentation_duration_ticks: i64,
}

#[derive(Clone, Debug)]
pub struct PacketMuxReport {
    pub video_samples: usize,
    pub audio_samples: usize,
    pub video_sample_descriptions: usize,
    pub video_timescale: u32,
    pub audio_timescale: Option<u32>,
    pub output_bytes: u64,
}

#[derive(Clone)]
struct EntryRef {
    entry: SampleEntry,
    key: Vec<u8>,
}

struct OutSample {
    input: usize,
    source_position: i64,
    source_size: i32,
    output_size: i32,
    prefix: Vec<u8>,
    duration: i32,
    composition_offset: i64,
    keyframe: bool,
    out_dts: i64,
    description_index: u32,
}

struct TrackOut {
    input: usize,
    trak_index: usize,
    timescale: u32,
    is_video: bool,
    samples: Vec<OutSample>,
    entries: Vec<EntryRef>,
    /// Audio edit-list entries as (media_time, duration) in this track's
    /// output timescale. Empty means one no-op edit over the physical media.
    edit_entries: Vec<(i64, i64)>,
}

impl TrackOut {
    fn total_ticks(&self) -> i64 {
        self.samples.iter().map(|s| i64::from(s.duration)).sum()
    }

    fn presented_ticks(&self) -> i64 {
        if self.edit_entries.is_empty() {
            self.total_ticks()
        } else {
            self.edit_entries
                .iter()
                .map(|(_, duration)| *duration)
                .sum()
        }
    }
}

/// Concatenate compressed packets into a non-fragmented MP4. Video is always
/// present. Audio is present only when every segment supplies it. This is the
/// compatibility form whose audio ranges travel inside each video segment.
pub fn mux_copy_segments(
    inputs: &[PacketMuxInput],
    segments: &[PacketCopySegment],
    output_path: &Path,
    require_single_video_description: bool,
) -> Result<PacketMuxReport> {
    if segments.is_empty() {
        bail!("packet mux needs at least one segment");
    }
    let has_audio = segments[0].audio_first.is_some();
    if segments
        .iter()
        .any(|s| s.audio_first.is_some() != has_audio)
    {
        bail!("packet mux segments disagree about audio presence");
    }
    let audio_segments: Vec<_> = if has_audio {
        segments
            .iter()
            .map(|segment| PacketAudioCopySegment {
                input: segment.input,
                audio_first: segment.audio_first.expect("checked audio presence"),
                audio_count: segment.audio_count,
                presentation_start_ticks: 0,
                presentation_duration_ticks: 0,
            })
            .collect()
    } else {
        Vec::new()
    };
    mux_copy_segments_with_audio(
        inputs,
        segments,
        &audio_segments,
        output_path,
        require_single_video_description,
    )
}

/// Concatenate video packet ranges while taking audio from independent packet
/// ranges. The audio ranges may come from a different input and do not have to
/// align with GOP or video segment boundaries.
pub fn mux_copy_segments_with_audio(
    inputs: &[PacketMuxInput],
    segments: &[PacketCopySegment],
    audio_segments: &[PacketAudioCopySegment],
    output_path: &Path,
    require_single_video_description: bool,
) -> Result<PacketMuxReport> {
    if inputs.is_empty() || segments.is_empty() {
        bail!("packet mux needs at least one input and one segment");
    }
    for segment in segments {
        if segment.input >= inputs.len() {
            bail!("segment references missing input {}", segment.input);
        }
        if segment.video_count == 0 {
            bail!("packet mux video segments must not be empty");
        }
        if let Some(indices) = &segment.video_indices {
            if indices.len() != segment.video_count {
                bail!(
                    "explicit video packet list has {} entries but video_count is {}",
                    indices.len(),
                    segment.video_count
                );
            }
            if indices.first().copied() != Some(segment.video_first) {
                bail!("explicit video packet list does not start at video_first");
            }
            if indices.windows(2).any(|pair| pair[0] >= pair[1]) {
                bail!("explicit video packet ordinals must be strictly increasing decode order");
            }
        }
    }
    for segment in audio_segments {
        if segment.input >= inputs.len() {
            bail!("audio segment references missing input {}", segment.input);
        }
        if segment.audio_count == 0 {
            bail!("packet mux audio segments must not be empty");
        }
    }
    let has_audio = !audio_segments.is_empty();

    let video_entries = collect_entries(inputs, segments, true)?;
    if require_single_video_description && video_entries.len() != 1 {
        bail!(
            "copied and re-encoded video parameter sets differ ({} sample descriptions)",
            video_entries.len()
        );
    }
    let video_timescale = lcm_timescale(
        &segments
            .iter()
            .map(|s| inputs[s.input].video_track().time_scale)
            .collect::<Vec<_>>(),
    )?;
    let video = build_video_track(inputs, segments, video_timescale, &video_entries, has_audio)?;

    let mut tracks = vec![video];
    if has_audio {
        let audio_entries = collect_audio_entries(inputs, audio_segments)?;
        let audio_timescale = lcm_timescale(
            &audio_segments
                .iter()
                .map(|s| {
                    inputs[s.input]
                        .audio_track()
                        .map(|t| t.time_scale)
                        .unwrap_or(0)
                })
                .collect::<Vec<_>>(),
        )?;
        tracks.push(build_audio_track(
            inputs,
            audio_segments,
            audio_timescale,
            &audio_entries,
        )?);
    }

    write_file(inputs, &mut tracks, output_path)?;
    let video_report = &tracks[0];
    Ok(PacketMuxReport {
        video_samples: video_report.samples.len(),
        audio_samples: tracks.get(1).map(|t| t.samples.len()).unwrap_or(0),
        video_sample_descriptions: video_report.entries.len(),
        video_timescale,
        audio_timescale: if has_audio {
            Some(tracks[1].timescale)
        } else {
            None
        },
        output_bytes: std::fs::metadata(output_path)?.len(),
    })
}

/// Build copy segments covering every input file from start to finish.
pub fn whole_file_segments(inputs: &[PacketMuxInput]) -> Vec<PacketCopySegment> {
    inputs
        .iter()
        .enumerate()
        .map(|(index, input)| PacketCopySegment {
            input: index,
            video_first: 0,
            video_count: input.video_track().sample_count(),
            video_indices: None,
            audio_first: input.audio_track().map(|_| 0),
            audio_count: input
                .audio_track()
                .map(|track| track.sample_count())
                .unwrap_or(0),
            inject_video_parameter_sets: false,
        })
        .collect()
}

/// Concatenate complete MP4 files at packet level.
pub fn mux_whole_files(
    inputs: &[PacketMuxInput],
    output_path: &Path,
    require_single_video_description: bool,
) -> Result<PacketMuxReport> {
    let segments = whole_file_segments(inputs);
    mux_copy_segments(
        inputs,
        &segments,
        output_path,
        require_single_video_description,
    )
}

fn canonical_video_sample_entry(entry: &SampleEntry) -> SampleEntry {
    match entry {
        // FFmpeg's MOV demuxer does not reliably expose packets whose sample
        // description alternates between hev1 and hvc1. The two entry layouts
        // are identical; when the source hev1 entry carries a non-empty hvcC,
        // represent it as hvc1 in our output so all HEVC descriptions have the
        // same coding type while retaining their distinct decoder configuration.
        SampleEntry::Hev1(hev1) => SampleEntry::Hvc1(Hvc1Box {
            visual: hev1.visual.clone(),
            hvcc_box: hev1.hvcc_box.clone(),
            unknown_boxes: hev1.unknown_boxes.clone(),
        }),
        other => other.clone(),
    }
}

fn collect_entries(
    inputs: &[PacketMuxInput],
    segments: &[PacketCopySegment],
    video: bool,
) -> Result<Vec<EntryRef>> {
    debug_assert!(video);
    let mut entries: Vec<EntryRef> = Vec::new();
    for segment in segments {
        let input = &inputs[segment.input];
        let entry = canonical_video_sample_entry(input.video_sample_entry());
        let key = entry
            .encode_to_vec()
            .map_err(|e| anyhow!("encode sample entry for comparison: {e}"))?;
        if !entries.iter().any(|existing| existing.key == key) {
            entries.push(EntryRef { entry, key });
        }
    }
    if entries.is_empty() {
        bail!("no sample descriptions collected");
    }
    Ok(entries)
}

fn collect_audio_entries(
    inputs: &[PacketMuxInput],
    segments: &[PacketAudioCopySegment],
) -> Result<Vec<EntryRef>> {
    let mut entries: Vec<EntryRef> = Vec::new();
    for segment in segments {
        let input = &inputs[segment.input];
        let entry = input
            .audio_sample_entry()
            .ok_or_else(|| anyhow!("segment input has no audio sample entry"))?
            .clone();
        let key = entry
            .encode_to_vec()
            .map_err(|e| anyhow!("encode audio sample entry for comparison: {e}"))?;
        if !entries.iter().any(|existing| existing.key == key) {
            entries.push(EntryRef { entry, key });
        }
    }
    if entries.is_empty() {
        bail!("no audio sample descriptions collected");
    }
    Ok(entries)
}

fn lcm_timescale(timescales: &[i64]) -> Result<u32> {
    let mut value = 1u64;
    for &timescale in timescales {
        if timescale <= 0 {
            bail!("invalid non-positive track timescale {timescale}");
        }
        value = lcm(value, timescale as u64);
        if value > u64::from(u32::MAX) {
            bail!("combined track timescale does not fit u32");
        }
    }
    Ok(value as u32)
}

fn lcm(a: u64, b: u64) -> u64 {
    a / gcd(a, b) * b
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

fn scale_ticks(value: i64, from: i64, to: u32) -> Result<i64> {
    let numerator = value as i128 * i128::from(to);
    if numerator % i128::from(from) != 0 {
        bail!("timestamp {value} cannot be represented exactly from timescale {from} to {to}");
    }
    Ok((numerator / i128::from(from)) as i64)
}

fn build_video_track(
    inputs: &[PacketMuxInput],
    segments: &[PacketCopySegment],
    output_timescale: u32,
    entries: &[EntryRef],
    _has_audio: bool,
) -> Result<TrackOut> {
    let mut samples = Vec::new();
    let mut decode_base = 0i64;
    let mut presentation_base = 0i64;
    for segment in segments {
        let input = &inputs[segment.input];
        let track = input.video_track();
        if !input.table.has_no_op_edit_list(track) {
            bail!(
                "input video track has a non-trivial edit list: {}",
                input.path.display()
            );
        }
        let ordinals: Vec<usize> = if let Some(indices) = &segment.video_indices {
            indices.clone()
        } else {
            if segment.video_first + segment.video_count > track.sample_count() {
                bail!("video segment range exceeds input sample count");
            }
            (segment.video_first..segment.video_first + segment.video_count).collect()
        };
        if ordinals.len() != segment.video_count
            || ordinals
                .iter()
                .any(|ordinal| *ordinal >= track.sample_count())
        {
            bail!("video segment packet ordinals exceed input sample count");
        }
        let input_key = canonical_video_sample_entry(input.video_sample_entry())
            .encode_to_vec()
            .map_err(|e| anyhow!("encode video sample entry: {e}"))?;
        let description_index = entries
            .iter()
            .position(|entry| entry.key == input_key)
            .ok_or_else(|| anyhow!("missing canonical video sample description"))?
            as u32
            + 1;
        let range: Vec<_> = ordinals
            .iter()
            .map(|ordinal| track.sample_at(*ordinal))
            .collect();
        if range.first().is_some_and(|sample| !sample.is_key) {
            bail!("video segment does not start on a keyframe");
        }
        let source_timescale = track.time_scale;
        let scaled: Vec<_> = range
            .iter()
            .map(|sample| {
                Ok((
                    scale_ticks(sample.pts, source_timescale, output_timescale)?,
                    scale_ticks(sample.dts, source_timescale, output_timescale)?,
                    scale_ticks(
                        i64::from(sample.duration),
                        source_timescale,
                        output_timescale,
                    )?,
                    *sample,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let min_pts = scaled
            .iter()
            .map(|(pts, _, _, _)| *pts)
            .min()
            .ok_or_else(|| anyhow!("empty video segment"))?;
        let presentation_end = scaled
            .iter()
            .map(|(pts, _, duration, _)| pts + duration)
            .max()
            .unwrap_or(min_pts);
        let presentation_span = presentation_end - min_pts;
        let decode_span: i64 = scaled.iter().map(|(_, _, duration, _)| *duration).sum();
        if presentation_span != decode_span {
            bail!(
                "video segment is not a closed presentation range (presentation {presentation_span}, decode {decode_span})"
            );
        }
        let injection = if segment.inject_video_parameter_sets {
            input
                .video_parameter_sets()?
                .map(|sets| sets.length_prefixed())
                .transpose()?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut segment_dts = decode_base;
        for (index, (pts, _dts, duration, sample)) in scaled.iter().enumerate() {
            let out_pts = presentation_base + (*pts - min_pts);
            let prefix = if index == 0 {
                injection.clone()
            } else {
                Vec::new()
            };
            let output_size = sample
                .size
                .checked_add(i32::try_from(prefix.len()).context("parameter prefix too large")?)
                .ok_or_else(|| anyhow!("sample size overflow"))?;
            samples.push(OutSample {
                input: segment.input,
                source_position: sample.position,
                source_size: sample.size,
                output_size,
                prefix,
                duration: i32::try_from(*duration).context("video duration does not fit i32")?,
                composition_offset: out_pts - segment_dts,
                keyframe: sample.is_key,
                out_dts: segment_dts,
                description_index,
            });
            segment_dts += duration;
        }
        decode_base += decode_span;
        presentation_base += presentation_span;
    }
    if samples.is_empty() {
        bail!("no video samples selected");
    }
    check_ctts_representable(&samples)?;
    // Use the first segment's trak as metadata donor. Resolution/codec equality
    // is a caller-side smart-render prerequisite or a parallel-encode constant.
    let first_input = segments[0].input;
    Ok(TrackOut {
        input: first_input,
        trak_index: inputs[first_input]
            .video_trak
            .expect("video segment input has no video track"),
        timescale: output_timescale,
        is_video: true,
        samples,
        entries: entries.to_vec(),
        edit_entries: Vec::new(),
    })
}

fn build_audio_track(
    inputs: &[PacketMuxInput],
    segments: &[PacketAudioCopySegment],
    output_timescale: u32,
    entries: &[EntryRef],
) -> Result<TrackOut> {
    let mut samples = Vec::new();
    let mut edit_entries = Vec::new();
    let use_edit_entries = segments.iter().any(|segment| {
        let Some(track) = inputs[segment.input].audio_track() else {
            return false;
        };
        if segment.audio_count == 0
            || segment.audio_first + segment.audio_count > track.sample_count()
        {
            return false;
        }
        let first_pts = track.sample_at(segment.audio_first).pts;
        let last = track.sample_at(segment.audio_first + segment.audio_count - 1);
        let physical_span = last.pts + i64::from(last.duration) - first_pts;
        let start = segment.presentation_start_ticks.max(0);
        let duration = if segment.presentation_duration_ticks <= 0 {
            physical_span - start
        } else {
            segment.presentation_duration_ticks
        };
        start > 0 || duration != physical_span - start
    });
    let mut decode_base = 0i64;
    for segment in segments {
        let input = &inputs[segment.input];
        let track = input
            .audio_track()
            .ok_or_else(|| anyhow!("segment input has no audio track"))?;
        if !input.table.has_no_op_edit_list(track) {
            bail!(
                "input audio track has a non-trivial edit list: {}",
                input.path.display()
            );
        }
        let first = segment.audio_first;
        if first + segment.audio_count > track.sample_count() {
            bail!("audio segment range exceeds input sample count");
        }
        if segment.audio_count == 0 {
            bail!("audio segments must not be empty when audio is present");
        }
        let input_key = input
            .audio_sample_entry()
            .unwrap()
            .encode_to_vec()
            .map_err(|e| anyhow!("encode audio sample entry: {e}"))?;
        let description_index = entries
            .iter()
            .position(|entry| entry.key == input_key)
            .ok_or_else(|| anyhow!("missing canonical audio sample description"))?
            as u32
            + 1;
        let first_source_pts = track.sample_at(first).pts;
        let last = track.sample_at(first + segment.audio_count - 1);
        let physical_span = last.pts + i64::from(last.duration) - first_source_pts;
        let presentation_start = segment.presentation_start_ticks.max(0);
        if presentation_start >= physical_span {
            bail!(
                "audio presentation start {presentation_start} exceeds physical span {physical_span}"
            );
        }
        let requested_duration = if segment.presentation_duration_ticks <= 0 {
            physical_span - presentation_start
        } else {
            segment.presentation_duration_ticks
        };
        let presentation_duration = requested_duration.min(physical_span - presentation_start);
        if presentation_duration <= 0 {
            bail!("audio segment has no presented duration");
        }
        let media_time =
            decode_base + scale_ticks(presentation_start, track.time_scale, output_timescale)?;
        let edit_duration = scale_ticks(presentation_duration, track.time_scale, output_timescale)?;
        if use_edit_entries {
            edit_entries.push((media_time, edit_duration));
        }

        for i in 0..segment.audio_count {
            let sample = track.sample_at(first + i);
            if sample.pts != sample.dts {
                bail!("audio sample reordering is unsupported in packet mux");
            }
            let pts = scale_ticks(sample.pts, track.time_scale, output_timescale)?;
            let duration = scale_ticks(
                i64::from(sample.duration),
                track.time_scale,
                output_timescale,
            )?;
            // Rebase every segment's first audio PTS to the continuous physical
            // output base. Presentation starts are represented separately in
            // edit_entries so hidden AAC preroll remains decodable.
            let first_pts = scale_ticks(first_source_pts, track.time_scale, output_timescale)?;
            let out_time = decode_base + (pts - first_pts);
            samples.push(OutSample {
                input: segment.input,
                source_position: sample.position,
                source_size: sample.size,
                output_size: sample.size,
                prefix: Vec::new(),
                duration: i32::try_from(duration).context("audio duration does not fit i32")?,
                composition_offset: 0,
                keyframe: true,
                out_dts: out_time,
                description_index,
            });
        }
        let first_pts = scale_ticks(first_source_pts, track.time_scale, output_timescale)?;
        let last_end = scale_ticks(
            last.pts + i64::from(last.duration),
            track.time_scale,
            output_timescale,
        )?;
        decode_base += last_end - first_pts;
    }
    let first_input = segments[0].input;
    Ok(TrackOut {
        input: first_input,
        trak_index: inputs[first_input]
            .audio_trak
            .ok_or_else(|| anyhow!("first input has no audio track"))?,
        timescale: output_timescale,
        is_video: false,
        samples,
        entries: entries.to_vec(),
        edit_entries,
    })
}

/// Validate a concatenated MP4 which may contain several H.264 sample
/// descriptions. ClipTrim's fail-closed sample-table reader intentionally
/// rejects that shape, so packet concatenation validation uses ffprobe here.
pub(crate) fn validate_packet_output(
    path: &Path,
    expected_frames: usize,
    fps: f64,
    expect_audio: bool,
) -> Result<()> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_packets",
            "-count_frames",
            "-show_entries",
            "stream=codec_type,nb_read_packets,nb_read_frames,duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .context("run ffprobe for parallel output validation")?;
    if !output.status.success() {
        bail!(
            "ffprobe cannot read parallel output: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let streams = json
        .get("streams")
        .and_then(|value| value.as_array())
        .ok_or_else(|| anyhow!("ffprobe output has no streams array"))?;
    let videos: Vec<_> = streams
        .iter()
        .filter(|stream| stream.get("codec_type").and_then(|v| v.as_str()) == Some("video"))
        .collect();
    let audios: Vec<_> = streams
        .iter()
        .filter(|stream| stream.get("codec_type").and_then(|v| v.as_str()) == Some("audio"))
        .collect();
    if videos.len() != 1 {
        bail!("parallel output has {} video streams", videos.len());
    }
    if audios.len() != usize::from(expect_audio) {
        bail!(
            "parallel output has {} audio streams, expected {}",
            audios.len(),
            usize::from(expect_audio)
        );
    }
    let packets = videos[0]
        .get("nb_read_packets")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| anyhow!("ffprobe did not report a video packet count"))?;
    if packets != expected_frames {
        bail!("parallel output video packet count {packets} != expected {expected_frames}");
    }
    let decoded_frames = videos[0]
        .get("nb_read_frames")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| anyhow!("ffprobe did not report a decoded video frame count"))?;
    if decoded_frames != expected_frames {
        bail!(
            "parallel output decoded video frame count {decoded_frames} != expected {expected_frames}"
        );
    }
    let duration = videos[0]
        .get("duration")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .ok_or_else(|| anyhow!("ffprobe did not report a video duration"))?;
    let expected_duration = expected_frames as f64 / fps;
    if (duration - expected_duration).abs() > 0.12 {
        bail!("parallel output duration {duration:.6}s != expected {expected_duration:.6}s");
    }
    if expect_audio {
        let audio_duration = audios[0]
            .get("duration")
            .and_then(|value| value.as_str())
            .and_then(|value| value.parse::<f64>().ok())
            .ok_or_else(|| anyhow!("ffprobe did not report an audio duration"))?;
        if (audio_duration - expected_duration).abs() > 0.12 {
            bail!(
                "parallel output audio duration {audio_duration:.6}s != expected {expected_duration:.6}s"
            );
        }
    }
    // `ffprobe -count_frames` is already a full decoder pass over the
    // output. Do not pay for a second ffmpeg decode here: GOP-bridge outputs
    // are validated end-to-end, but validation must not dominate the time saved
    // by packet copying.
    Ok(())
}

fn check_ctts_representable(samples: &[OutSample]) -> Result<()> {
    let any_negative = samples.iter().any(|s| s.composition_offset < 0);
    for sample in samples {
        let offset = sample.composition_offset;
        if any_negative {
            if offset < i64::from(i32::MIN) || offset > i64::from(i32::MAX) {
                bail!("composition offset {offset} does not fit ctts v1");
            }
        } else if offset < 0 || offset > i64::from(u32::MAX) {
            bail!("composition offset {offset} does not fit ctts v0");
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ScheduleItem {
    track: usize,
    sample: usize,
}

fn build_schedule(tracks: &[TrackOut]) -> Vec<ScheduleItem> {
    let total: usize = tracks.iter().map(|t| t.samples.len()).sum();
    let mut schedule = Vec::with_capacity(total);
    let mut cursors = vec![0usize; tracks.len()];
    loop {
        let mut best: Option<usize> = None;
        for (index, track) in tracks.iter().enumerate() {
            let cursor = cursors[index];
            if cursor >= track.samples.len() {
                continue;
            }
            best = Some(match best {
                None => index,
                Some(current) => {
                    let a = &track.samples[cursor];
                    let b = &tracks[current].samples[cursors[current]];
                    let left = a.out_dts as i128 * i128::from(tracks[current].timescale);
                    let right = b.out_dts as i128 * i128::from(track.timescale);
                    if (left, index) < (right, current) {
                        index
                    } else {
                        current
                    }
                }
            });
        }
        let Some(next) = best else { break };
        schedule.push(ScheduleItem {
            track: next,
            sample: cursors[next],
        });
        cursors[next] += 1;
    }
    schedule
}

fn write_file(
    inputs: &[PacketMuxInput],
    tracks: &mut [TrackOut],
    output_path: &Path,
) -> Result<()> {
    let total_payload: i64 = tracks
        .iter()
        .flat_map(|track| track.samples.iter())
        .map(|sample| i64::from(sample.output_size))
        .sum();
    if total_payload <= 0 {
        bail!("packet mux has no payload");
    }
    let schedule = build_schedule(tracks);
    let mut files = inputs
        .iter()
        .map(|input| {
            std::fs::File::open(input.path())
                .with_context(|| format!("open packet input {}", input.path().display()))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)
        .with_context(|| format!("create packet mux output {}", output_path.display()))?;

    let mut compatible_brands = vec![Brand::ISOM, Brand::ISO2, Brand::MP41];
    if tracks
        .iter()
        .flat_map(|track| &track.entries)
        .any(|entry| matches!(entry.entry, SampleEntry::Av01(_)))
    {
        // AV1-ISOBMFF §2.1 requires this brand even after adding audio.
        compatible_brands.push(Brand::AV01);
    }
    let ftyp = FtypBox {
        major_brand: Brand::ISOM,
        minor_version: 512,
        compatible_brands,
    };
    let ftyp_bytes = ftyp
        .encode_to_vec()
        .map_err(|e| anyhow!("encode ftyp: {e}"))?;
    output.write_all(&ftyp_bytes)?;

    let payload_u64 = total_payload as u64;
    let mut mdat_header = Vec::with_capacity(16);
    let header_len: u64 = if payload_u64 + 8 <= u64::from(u32::MAX) {
        mdat_header.extend_from_slice(&((payload_u64 + 8) as u32).to_be_bytes());
        mdat_header.extend_from_slice(b"mdat");
        8
    } else {
        mdat_header.extend_from_slice(&1u32.to_be_bytes());
        mdat_header.extend_from_slice(b"mdat");
        mdat_header.extend_from_slice(&(payload_u64 + 16).to_be_bytes());
        16
    };
    output.write_all(&mdat_header)?;

    let mut position = ftyp_bytes.len() as u64 + header_len;
    let mut chunk_list: Vec<Vec<(u64, u32, u32)>> = tracks.iter().map(|_| Vec::new()).collect();
    let mut last_track = None;
    let mut last_description = vec![None::<u32>; tracks.len()];
    let mut buffer = vec![0u8; 256 * 1024];
    for item in &schedule {
        let track_index = item.track;
        let sample = &tracks[track_index].samples[item.sample];
        if sample.output_size <= 0 || sample.source_size < 0 {
            bail!("packet mux encountered a non-positive sample size");
        }
        if last_track != Some(track_index)
            || last_description[track_index] != Some(sample.description_index)
        {
            chunk_list[track_index].push((position, 0, sample.description_index));
            last_track = Some(track_index);
            last_description[track_index] = Some(sample.description_index);
        }
        if !sample.prefix.is_empty() {
            output.write_all(&sample.prefix)?;
        }
        files[sample.input].seek(SeekFrom::Start(sample.source_position as u64))?;
        let mut remaining = sample.source_size as usize;
        while remaining > 0 {
            let piece = remaining.min(buffer.len());
            files[sample.input].read_exact(&mut buffer[..piece])?;
            output.write_all(&buffer[..piece])?;
            remaining -= piece;
        }
        if let Some(chunk) = chunk_list[track_index].last_mut() {
            chunk.1 += 1;
        }
        position += u64::from(sample.output_size as u32);
    }
    output.flush()?;

    let moov = build_moov(inputs, tracks, &chunk_list)?;
    let moov_bytes = moov
        .encode_to_vec()
        .map_err(|e| anyhow!("encode moov: {e}"))?;
    output.write_all(&moov_bytes)?;
    output.flush()?;
    output.sync_all()?;
    Ok(())
}

fn build_moov(
    inputs: &[PacketMuxInput],
    tracks: &[TrackOut],
    chunk_list: &[Vec<(u64, u32, u32)>],
) -> Result<MoovBox> {
    let now = Mp4FileTime::from_unix_time(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default(),
    );
    let mut trak_boxes = Vec::new();
    let mut movie_duration = 0u64;
    for (index, track) in tracks.iter().enumerate() {
        let trak = build_trak(
            &inputs[track.input].header.moov.trak_boxes[track.trak_index],
            track,
            &chunk_list[index],
            index as u32 + 1,
            now,
        )?;
        movie_duration = movie_duration.max(presented_movie_duration(track));
        trak_boxes.push(trak);
    }
    Ok(MoovBox {
        mvhd_box: MvhdBox {
            creation_time: now,
            modification_time: now,
            timescale: NonZeroU32::new(MOVIE_TIMESCALE).expect("nonzero"),
            duration: movie_duration,
            rate: MvhdBox::DEFAULT_RATE,
            volume: MvhdBox::DEFAULT_VOLUME,
            matrix: MvhdBox::DEFAULT_MATRIX,
            next_track_id: tracks.len() as u32 + 1,
        },
        trak_boxes,
        mvex_box: None,
        unknown_boxes: Vec::new(),
    })
}

fn presented_movie_duration(track: &TrackOut) -> u64 {
    let presented = track.presented_ticks();
    if presented <= 0 {
        return 0;
    }
    ((presented as i128 * i128::from(MOVIE_TIMESCALE) + i128::from(track.timescale) / 2)
        / i128::from(track.timescale)) as u64
}

fn movie_duration_from_track_ticks(ticks: i64, timescale: u32) -> u64 {
    if ticks <= 0 {
        return 0;
    }
    ((ticks as i128 * i128::from(MOVIE_TIMESCALE) + i128::from(timescale) / 2)
        / i128::from(timescale)) as u64
}

/// no-op の編集情報（1 件・media_time=0）はトラック全体を覆う必要がある。
/// 最寄りに丸めると端数分だけ末尾が提示範囲から外れ、自分が書いた MP4 を
/// 再入力したとき `has_no_op_edit_list` に non-trivial と判定されてしまうため、
/// ここだけ切り上げで変換する。
fn covering_movie_duration_from_track_ticks(ticks: i64, timescale: u32) -> u64 {
    if ticks <= 0 {
        return 0;
    }
    ((ticks as i128 * i128::from(MOVIE_TIMESCALE) + i128::from(timescale) - 1)
        / i128::from(timescale)) as u64
}

fn build_trak(
    source_trak: &TrakBox,
    track: &TrackOut,
    chunks: &[(u64, u32, u32)],
    track_id: u32,
    now: Mp4FileTime,
) -> Result<TrakBox> {
    let presented = presented_movie_duration(track);
    let source_tkhd = &source_trak.tkhd_box;
    let tkhd_box = TkhdBox {
        flag_track_enabled: true,
        flag_track_in_movie: true,
        flag_track_in_preview: false,
        flag_track_size_is_aspect_ratio: source_tkhd.flag_track_size_is_aspect_ratio,
        creation_time: now,
        modification_time: now,
        track_id,
        duration: presented,
        layer: source_tkhd.layer,
        alternate_group: source_tkhd.alternate_group,
        volume: source_tkhd.volume,
        matrix: source_tkhd.matrix,
        width: source_tkhd.width,
        height: source_tkhd.height,
    };
    let edit_entries = if track.edit_entries.is_empty() {
        vec![ElstEntry {
            edit_duration: covering_movie_duration_from_track_ticks(
                track.presented_ticks(),
                track.timescale,
            ),
            media_time: 0,
            media_rate: FixedPointNumber::new(1i16, 0i16),
        }]
    } else {
        track
            .edit_entries
            .iter()
            .map(|(media_time, duration)| ElstEntry {
                edit_duration: movie_duration_from_track_ticks(*duration, track.timescale),
                media_time: *media_time,
                media_rate: FixedPointNumber::new(1i16, 0i16),
            })
            .collect()
    };
    let edts_box = Some(EdtsBox {
        elst_box: Some(ElstBox {
            entries: edit_entries,
        }),
        unknown_boxes: Vec::new(),
    });
    let mdhd_box = MdhdBox {
        creation_time: now,
        modification_time: now,
        timescale: NonZeroU32::new(track.timescale).ok_or_else(|| anyhow!("zero timescale"))?,
        duration: track.total_ticks().max(0) as u64,
        language: source_trak.mdia_box.mdhd_box.language,
    };
    let hdlr_box: HdlrBox = source_trak.mdia_box.hdlr_box.clone();
    let media_header = if track.is_video {
        MediaHeader::Vmhd(VmhdBox::default())
    } else {
        MediaHeader::Smhd(SmhdBox::default())
    };
    let stbl_box = build_stbl(track, chunks)?;
    Ok(TrakBox {
        tkhd_box,
        edts_box,
        mdia_box: MdiaBox {
            mdhd_box,
            hdlr_box,
            minf_box: MinfBox {
                media_header: Some(media_header),
                dinf_box: DinfBox::LOCAL_FILE,
                stbl_box,
                unknown_boxes: Vec::new(),
            },
            unknown_boxes: Vec::new(),
        },
        unknown_boxes: Vec::new(),
    })
}

fn build_stbl(track: &TrackOut, chunks: &[(u64, u32, u32)]) -> Result<StblBox> {
    let stsd_box = StsdBox {
        entries: track
            .entries
            .iter()
            .map(|entry| entry.entry.clone())
            .collect(),
    };
    let stts_box = SttsBox::from_sample_deltas(
        track
            .samples
            .iter()
            .map(|sample| u32::try_from(sample.duration).expect("positive duration")),
    )
    .map_err(|e| anyhow!("stts: {e}"))?;
    let ctts_box = if track.is_video && track.samples.iter().any(|s| s.composition_offset != 0) {
        let any_negative = track.samples.iter().any(|s| s.composition_offset < 0);
        let mut entries: Vec<CttsEntry> = Vec::new();
        for sample in &track.samples {
            if let Some(last) = entries.last_mut()
                && last.sample_offset == sample.composition_offset
            {
                last.sample_count += 1;
                continue;
            }
            entries.push(CttsEntry {
                sample_count: 1,
                sample_offset: sample.composition_offset,
            });
        }
        Some(CttsBox {
            version: if any_negative { 1 } else { 0 },
            entries,
        })
    } else {
        None
    };

    let mut stsc_entries: Vec<StscEntry> = Vec::new();
    for (index, &(_, per_chunk, description_index)) in chunks.iter().enumerate() {
        let first_chunk =
            NonZeroU32::new(index as u32 + 1).ok_or_else(|| anyhow!("too many chunks"))?;
        let entry = StscEntry {
            first_chunk,
            sample_per_chunk: per_chunk,
            sample_description_index: NonZeroU32::new(description_index)
                .ok_or_else(|| anyhow!("invalid sample description index"))?,
        };
        if let Some(last) = stsc_entries.last()
            && last.sample_per_chunk == entry.sample_per_chunk
            && last.sample_description_index == entry.sample_description_index
        {
            continue;
        }
        stsc_entries.push(entry);
    }
    let stsc_box = StscBox {
        entries: stsc_entries,
    };
    let stsz_box = StszBox::Variable {
        entry_sizes: track
            .samples
            .iter()
            .map(|sample| u32::try_from(sample.output_size).expect("positive output sample size"))
            .collect(),
    };
    let max_offset = chunks
        .iter()
        .map(|(offset, _, _)| *offset)
        .max()
        .unwrap_or(0);
    let stco_or_co64_box = if max_offset > u64::from(u32::MAX) {
        Either::B(Co64Box {
            chunk_offsets: chunks.iter().map(|(offset, _, _)| *offset).collect(),
        })
    } else {
        Either::A(StcoBox {
            chunk_offsets: chunks.iter().map(|(offset, _, _)| *offset as u32).collect(),
        })
    };
    let stss_box = if track.is_video && track.samples.iter().any(|sample| !sample.keyframe) {
        let numbers: Vec<_> = track
            .samples
            .iter()
            .enumerate()
            .filter(|(_, sample)| sample.keyframe)
            .filter_map(|(index, _)| NonZeroU32::new(index as u32 + 1))
            .collect();
        if numbers.is_empty() {
            bail!("video output has no sync samples");
        }
        Some(StssBox {
            sample_numbers: numbers,
        })
    } else {
        None
    };
    let mut unknown_boxes = Vec::new();
    if !track.is_video {
        unknown_boxes.push(roll_sgpd_box());
        unknown_boxes.push(roll_sbgp_box(track.samples.len() as u32));
    }
    Ok(StblBox {
        stsd_box,
        stts_box,
        ctts_box,
        cslg_box: None,
        stsc_box,
        stsz_box,
        stco_or_co64_box,
        stss_box,
        sdtp_box: None,
        unknown_boxes,
    })
}

fn roll_sgpd_box() -> UnknownBox {
    let mut payload = Vec::with_capacity(18);
    payload.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
    payload.extend_from_slice(b"roll");
    payload.extend_from_slice(&2u32.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&(-1i16).to_be_bytes());
    UnknownBox {
        box_type: BoxType::Normal(*b"sgpd"),
        box_size: BoxSize::U32(8 + payload.len() as u32),
        payload,
    }
}

fn roll_sbgp_box(sample_count: u32) -> UnknownBox {
    let mut payload = Vec::with_capacity(20);
    payload.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    payload.extend_from_slice(b"roll");
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&sample_count.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    UnknownBox {
        box_type: BoxType::Normal(*b"sbgp"),
        box_size: BoxSize::U32(8 + payload.len() as u32),
        payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcm_combines_timescales_exactly() {
        assert_eq!(lcm_timescale(&[15360, 60000]).unwrap(), 1_920_000);
        assert_eq!(scale_ticks(256, 15360, 1_920_000).unwrap(), 32_000);
    }
}
