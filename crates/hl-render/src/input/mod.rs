pub mod mp4color;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_media::export::sample_table::{self, Mp4SampleTrack};
use cliptrim_media::native::mp4::{fourcc, handler_type, read_header};
use hl_editlist::{ColorSpace, OutputTransfer};

use shiguredo_mp4::boxes::SampleEntry;

/// Probed or fallback input colorimetry. `bit_depth` is the compressed source
/// bit depth; P010 samples are normalized as MSB-aligned 16-bit texture values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputColorimetry {
    pub space: ColorSpace,
    pub transfer: OutputTransfer,
    pub bit_depth: u8,
}

impl InputColorimetry {
    pub fn sdr(space: ColorSpace) -> Self {
        Self {
            space,
            transfer: OutputTransfer::Sdr,
            bit_depth: 8,
        }
    }
}

#[derive(Clone, Debug)]
pub enum CodecConfig {
    Av1 {
        width: u32,
        height: u32,
        profile: String,
        bit_depth: u8,
    },
    Hevc {
        parameter_sets: Vec<u8>,
        length_size: usize,
        profile: String,
        bit_depth: u8,
    },
    H264 {
        parameter_sets: Vec<u8>,
        length_size: usize,
        profile: String,
        bit_depth: u8,
    },
}

impl CodecConfig {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Av1 { .. } => "av1",
            Self::Hevc { .. } => "hevc",
            Self::H264 { .. } => "h264",
        }
    }

    pub fn parameter_sets(&self) -> &[u8] {
        match self {
            Self::Av1 { .. } => &[],
            Self::Hevc { parameter_sets, .. } | Self::H264 { parameter_sets, .. } => parameter_sets,
        }
    }

    pub fn length_size(&self) -> usize {
        match self {
            Self::Av1 { .. } => 0,
            Self::Hevc { length_size, .. } | Self::H264 { length_size, .. } => *length_size,
        }
    }

    pub fn profile(&self) -> &str {
        match self {
            Self::Av1 { profile, .. } | Self::Hevc { profile, .. } | Self::H264 { profile, .. } => {
                profile
            }
        }
    }

    pub fn bit_depth(&self) -> u8 {
        match self {
            Self::Av1 { bit_depth, .. }
            | Self::Hevc { bit_depth, .. }
            | Self::H264 { bit_depth, .. } => *bit_depth,
        }
    }
}

/// ffprobe-shaped stream metadata already available while the MP4 header is
/// being decoded for playback. Analysis consumes this instead of probing the
/// same moov a second time.
#[derive(Clone, Debug)]
pub struct InputStreamMetadata {
    pub color_range: String,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    pub audio_codec_name: Option<String>,
    pub audio_channels: Option<u32>,
    pub audio_sample_rate: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct VideoInput {
    path: PathBuf,
    pub track: Arc<Mp4SampleTrack>,
    codec: CodecConfig,
    pub width: u32,
    pub height: u32,
    pub frame_count: usize,
    pub duration_seconds: f64,
    pub fps: f64,
    pub bitrate_mbps: f64,
    pub gop_mean_frames: f64,
    pub gop_max_frames: u32,
    pub audio_track_count: usize,
    /// Explicit nclx color metadata when the MP4 carries it.
    color: Option<InputColorimetry>,
    stream_metadata: InputStreamMetadata,
    pub _file_size: u64,
    presentation_to_decode: Vec<usize>,
    decode_to_presentation: Vec<usize>,
}

impl VideoInput {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("input not found: {}", path.display()))?;
        let path_string = path.to_string_lossy().to_string();
        let table = sample_table::try_read(&path_string)
            .ok_or_else(|| anyhow!("sample table is unsupported: {}", path.display()))?;
        let track = table
            .video_tracks()
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("no video track: {}", path.display()))?;
        let header = read_header(&path).map_err(|e| anyhow!(e.to_string()))?;
        let mut codec = None;
        for trak in &header.moov.trak_boxes {
            if fourcc(handler_type(trak)) != "vide" {
                continue;
            }
            if let Some(entry) = trak.mdia_box.minf_box.stbl_box.stsd_box.entries.first() {
                codec = Some(parse_codec(entry)?);
                break;
            }
        }
        let codec = codec.ok_or_else(|| anyhow!("no video sample entry: {}", path.display()))?;
        let nclx = header
            .moov
            .trak_boxes
            .iter()
            .filter(|trak| fourcc(handler_type(trak)) == "vide")
            .find_map(|trak| {
                trak.mdia_box
                    .minf_box
                    .stbl_box
                    .stsd_box
                    .entries
                    .first()
                    .and_then(sample_entry_nclx)
            });
        let color = nclx
            .and_then(nclx_colorimetry)
            .map(|(space, transfer)| InputColorimetry {
                space,
                transfer,
                bit_depth: codec.bit_depth(),
            });
        let audio_sample_entry = header
            .moov
            .trak_boxes
            .iter()
            .filter(|trak| fourcc(handler_type(trak)) == "soun")
            .find_map(|trak| trak.mdia_box.minf_box.stbl_box.stsd_box.entries.first());
        let audio_codec_name = match audio_sample_entry {
            Some(SampleEntry::Mp4a(_)) => Some("aac".to_string()),
            _ => None,
        };
        let stream_metadata = InputStreamMetadata {
            color_range: nclx
                .map(|c| if c.full_range { "pc" } else { "tv" })
                .unwrap_or("unknown")
                .to_string(),
            color_space: nclx
                .map(|c| color_space_name(c.matrix))
                .unwrap_or("unknown")
                .to_string(),
            color_transfer: nclx
                .map(|c| color_transfer_name(c.transfer))
                .unwrap_or("unknown")
                .to_string(),
            color_primaries: nclx
                .map(|c| color_primaries_name(c.primaries))
                .unwrap_or("unknown")
                .to_string(),
            audio_codec_name,
            audio_channels: audio_sample_entry
                .and_then(|entry| entry.audio_channel_count())
                .map(u32::from),
            audio_sample_rate: audio_sample_entry
                .and_then(|entry| entry.audio_sample_rate())
                .map(u32::from),
        };
        let (width, height) = codec_dimensions(&codec)?;
        let frame_count = track.sample_count();
        if frame_count == 0 {
            bail!("video track has no samples");
        }
        let mut end_ticks = 0i64;
        let mut key_ordinals = Vec::new();
        for i in 0..frame_count {
            let s = track.sample_at(i);
            end_ticks = end_ticks.max(s.pts + i64::from(s.duration));
            if s.is_key {
                key_ordinals.push(i as u32);
            }
        }
        let duration_seconds = end_ticks as f64 / track.time_scale as f64;
        if duration_seconds <= 0.0 {
            bail!("video duration is zero");
        }
        let file_size = std::fs::metadata(&path)?.len();
        let mut intervals: Vec<u32> = key_ordinals.windows(2).map(|w| w[1] - w[0]).collect();
        if intervals.is_empty() && frame_count > 1 {
            intervals.push(frame_count as u32);
        }
        let gop_mean_frames = if intervals.is_empty() {
            0.0
        } else {
            intervals.iter().sum::<u32>() as f64 / intervals.len() as f64
        };
        let gop_max_frames = intervals.iter().copied().max().unwrap_or(0);
        let mut presentation_to_decode: Vec<usize> = (0..frame_count).collect();
        presentation_to_decode.sort_by_key(|&decode| track.sample_at(decode).pts);
        let mut decode_to_presentation = vec![0usize; frame_count];
        for (presentation, decode) in presentation_to_decode.iter().copied().enumerate() {
            decode_to_presentation[decode] = presentation;
        }
        Ok(Self {
            path,
            track,
            codec,
            width,
            height,
            frame_count,
            duration_seconds,
            fps: frame_count as f64 / duration_seconds,
            bitrate_mbps: file_size as f64 * 8.0 / duration_seconds / 1_000_000.0,
            gop_mean_frames,
            gop_max_frames,
            audio_track_count: table.audio_tracks().len(),
            color,
            stream_metadata,
            _file_size: file_size,
            presentation_to_decode,
            decode_to_presentation,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn color_space(&self) -> Option<ColorSpace> {
        self.color.map(|color| color.space)
    }

    pub fn colorimetry(&self) -> Option<InputColorimetry> {
        self.color
    }

    pub fn stream_metadata(&self) -> &InputStreamMetadata {
        &self.stream_metadata
    }

    pub fn audio_codec_name(&self) -> Option<&str> {
        self.stream_metadata.audio_codec_name.as_deref()
    }

    pub fn audio_channels(&self) -> Option<u32> {
        self.stream_metadata.audio_channels
    }

    pub fn audio_sample_rate(&self) -> Option<u32> {
        self.stream_metadata.audio_sample_rate
    }

    pub fn codec(&self) -> CodecConfig {
        self.codec.clone()
    }

    /// Keyframe positions in presentation-frame units.
    pub fn keyframe_presentation_ordinals(&self) -> Vec<u64> {
        (0..self.frame_count)
            .filter(|&decode| self.track.is_key_at(decode))
            .map(|decode| self.decode_to_presentation(decode) as u64)
            .collect()
    }

    /// Whether compressed timestamps reorder presentation relative to decode order.
    pub fn has_b_frame_reordering(&self) -> bool {
        (0..self.frame_count).any(|ordinal| {
            let sample = self.track.sample_at(ordinal);
            sample.pts != sample.dts
        }) || self
            .presentation_to_decode
            .iter()
            .copied()
            .enumerate()
            .any(|(presentation, decode)| presentation != decode)
    }

    pub fn presentation_to_decode(&self, presentation: usize) -> usize {
        self.presentation_to_decode
            .get(presentation)
            .copied()
            .unwrap_or(self.frame_count.saturating_sub(1))
    }

    pub fn decode_to_presentation(&self, decode: usize) -> usize {
        self.decode_to_presentation
            .get(decode)
            .copied()
            .unwrap_or(usize::MAX)
    }

    /// Furthest a presentation frame can appear before its decode-order position.
    pub fn max_reorder_ahead(&self) -> usize {
        self.decode_to_presentation
            .iter()
            .copied()
            .enumerate()
            .map(|(decode, presentation)| presentation.saturating_sub(decode))
            .max()
            .unwrap_or(0)
    }

    /// Greatest keyframe at or before `decode_ordinal` in decode order.
    pub fn keyframe_decode_before(&self, decode_ordinal: usize) -> usize {
        let end = decode_ordinal.min(self.frame_count.saturating_sub(1));
        for ordinal in (0..=end).rev() {
            if self.track.is_key_at(ordinal) {
                return ordinal;
            }
        }
        0
    }

    pub fn read_annexb_packet(
        &self,
        file: &mut File,
        ordinal: usize,
        read_buffer: &mut Vec<u8>,
        out: &mut Vec<u8>,
    ) -> Result<(i64, i64)> {
        let sample = self.track.sample_at(ordinal);
        read_buffer.resize(sample.size as usize, 0);
        file.seek(SeekFrom::Start(sample.position as u64))?;
        file.read_exact(read_buffer)?;
        out.clear();
        if !sample.is_key && self.codec.length_size() == 4 {
            length_prefixed_to_annexb_in_place(read_buffer)?;
            std::mem::swap(read_buffer, out);
            return Ok((sample.pts, i64::from(sample.duration)));
        }
        if sample.is_key {
            out.extend_from_slice(self.codec.parameter_sets());
        }
        if matches!(&self.codec, CodecConfig::Av1 { .. }) {
            out.extend_from_slice(read_buffer);
        } else {
            length_prefixed_to_annexb(read_buffer, self.codec.length_size(), out)?;
        }
        Ok((sample.pts, i64::from(sample.duration)))
    }

    pub fn time_to_100ns(&self, ticks: i64) -> i64 {
        ((ticks as i128 * 10_000_000) / self.track.time_scale as i128) as i64
    }
}

#[derive(Clone, Copy)]
struct NclxColor {
    primaries: u16,
    transfer: u16,
    matrix: u16,
    full_range: bool,
}

fn sample_entry_nclx(entry: &SampleEntry) -> Option<NclxColor> {
    let unknowns: &[shiguredo_mp4::boxes::UnknownBox] = match entry {
        SampleEntry::Avc1(b) => &b.unknown_boxes,
        SampleEntry::Hev1(b) => &b.unknown_boxes,
        SampleEntry::Hvc1(b) => &b.unknown_boxes,
        SampleEntry::Av01(b) => &b.unknown_boxes,
        _ => return None,
    };
    for unknown in unknowns {
        if unknown.box_type != shiguredo_mp4::BoxType::Normal(*b"colr")
            || unknown.payload.len() < 11
        {
            continue;
        }
        let payload = &unknown.payload;
        if u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
            != u32::from_be_bytes(*b"nclx")
        {
            continue;
        }
        return Some(NclxColor {
            primaries: u16::from_be_bytes([payload[4], payload[5]]),
            transfer: u16::from_be_bytes([payload[6], payload[7]]),
            matrix: u16::from_be_bytes([payload[8], payload[9]]),
            full_range: payload[10] & 0x80 != 0,
        });
    }
    None
}

fn nclx_colorimetry(color: NclxColor) -> Option<(ColorSpace, OutputTransfer)> {
    let space = match (color.primaries, color.matrix, color.full_range) {
        (1, 1, false) => ColorSpace::Bt709Limited,
        (1, 1, true) => ColorSpace::Bt709Full,
        (9, 9, false) => ColorSpace::Bt2020Limited,
        (9, 9, true) => ColorSpace::Bt2020Full,
        _ => return None,
    };
    let transfer = match color.transfer {
        // BT.709 and BT.2020 SDR share the same transfer curve for this pipeline.
        1 | 13 | 14 => OutputTransfer::Sdr,
        16 => OutputTransfer::Pq,
        18 => OutputTransfer::Hlg,
        _ => return None,
    };
    Some((space, transfer))
}

fn color_space_name(matrix: u16) -> &'static str {
    match matrix {
        0 => "gbr",
        1 => "bt709",
        5 => "bt470bg",
        6 => "smpte170m",
        7 => "smpte240m",
        9 => "bt2020nc",
        10 => "bt2020c",
        _ => "unknown",
    }
}

fn color_transfer_name(transfer: u16) -> &'static str {
    match transfer {
        1 => "bt709",
        6 => "smpte170m",
        7 => "smpte240m",
        8 => "linear",
        13 => "iec61966-2-1",
        16 => "smpte2084",
        17 => "smpte428",
        18 => "arib-std-b67",
        _ => "unknown",
    }
}

fn color_primaries_name(primaries: u16) -> &'static str {
    match primaries {
        1 => "bt709",
        4 => "bt470m",
        5 => "bt470bg",
        6 => "smpte170m",
        7 => "smpte240m",
        8 => "film",
        9 => "bt2020",
        10 => "smpte428",
        11 => "smpte431",
        12 => "smpte432",
        22 => "ebu3213",
        _ => "unknown",
    }
}

fn parse_codec(entry: &SampleEntry) -> Result<CodecConfig> {
    match entry {
        SampleEntry::Hev1(b) => parse_hevc(&b.hvcc_box),
        SampleEntry::Hvc1(b) => parse_hevc(&b.hvcc_box),
        SampleEntry::Avc1(b) => parse_h264(&b.avcc_box),
        SampleEntry::Av01(b) => parse_av1(b),
        other => bail!("unsupported video sample entry: {other:?}"),
    }
}

fn parse_av1(av01: &shiguredo_mp4::boxes::Av01Box) -> Result<CodecConfig> {
    let bit_depth = if av01.av1c_box.high_bitdepth.get() == 0 {
        8
    } else if av01.av1c_box.twelve_bit.get() != 0 {
        12
    } else {
        10
    };
    Ok(CodecConfig::Av1 {
        width: u32::from(av01.visual.width),
        height: u32::from(av01.visual.height),
        profile: format!(
            "profile {} level {}",
            av01.av1c_box.seq_profile.get(),
            av01.av1c_box.seq_level_idx_0.get()
        ),
        bit_depth,
    })
}

fn parse_hevc(hvcc: &shiguredo_mp4::boxes::HvccBox) -> Result<CodecConfig> {
    let mut parameter_sets = Vec::new();
    let mut sps = None;
    for array in &hvcc.nalu_arrays {
        for nalu in &array.nalus {
            parameter_sets.extend_from_slice(&[0, 0, 0, 1]);
            parameter_sets.extend_from_slice(nalu);
            if array.nal_unit_type.get() == 33 && sps.is_none() {
                sps = Some(nalu.clone());
            }
        }
    }
    let sps = sps.ok_or_else(|| anyhow!("hvcC has no SPS"))?;
    let parsed = shiguredo_mp4::bitstream::h265::parse_sps(&sps)
        .map_err(|e| anyhow!("invalid HEVC SPS: {e}"))?;
    Ok(CodecConfig::Hevc {
        parameter_sets,
        length_size: usize::from(hvcc.length_size_minus_one.get()) + 1,
        profile: format!(
            "profile_idc {} level {}",
            parsed.general_profile_idc, parsed.general_level_idc
        ),
        bit_depth: parsed.bit_depth_luma_minus8 + 8,
    })
}

fn parse_h264(avcc: &shiguredo_mp4::boxes::AvccBox) -> Result<CodecConfig> {
    let mut parameter_sets = Vec::new();
    for nalu in avcc.sps_list.iter().chain(avcc.pps_list.iter()) {
        parameter_sets.extend_from_slice(&[0, 0, 0, 1]);
        parameter_sets.extend_from_slice(nalu);
    }
    let sps = avcc
        .sps_list
        .first()
        .ok_or_else(|| anyhow!("avcC has no SPS"))?;
    let parsed = shiguredo_mp4::bitstream::h264::parse_sps(sps)
        .map_err(|e| anyhow!("invalid H.264 SPS: {e}"))?;
    Ok(CodecConfig::H264 {
        parameter_sets,
        length_size: usize::from(avcc.length_size_minus_one.get()) + 1,
        profile: format!(
            "profile_idc {} level {}",
            parsed.profile_level_id.profile_idc, parsed.profile_level_id.level_idc
        ),
        bit_depth: parsed.bit_depth_luma_minus8 + 8,
    })
}

fn codec_dimensions(codec: &CodecConfig) -> Result<(u32, u32)> {
    match codec {
        CodecConfig::Av1 { width, height, .. } => Ok((*width, *height)),
        CodecConfig::Hevc { parameter_sets, .. } => {
            let sps = find_start_code_nal(parameter_sets, 33, true)
                .ok_or_else(|| anyhow!("HEVC parameter sets have no SPS"))?;
            let parsed = shiguredo_mp4::bitstream::h265::parse_sps(sps)
                .map_err(|e| anyhow!("invalid HEVC SPS: {e}"))?;
            Ok((u32::from(parsed.width), u32::from(parsed.height)))
        }
        CodecConfig::H264 { parameter_sets, .. } => {
            let sps = find_start_code_nal(parameter_sets, 7, false)
                .ok_or_else(|| anyhow!("H.264 parameter sets have no SPS"))?;
            let parsed = shiguredo_mp4::bitstream::h264::parse_sps(sps)
                .map_err(|e| anyhow!("invalid H.264 SPS: {e}"))?;
            Ok((u32::from(parsed.width), u32::from(parsed.height)))
        }
    }
}

fn find_start_code_nal(data: &[u8], wanted_type: u8, hevc: bool) -> Option<&[u8]> {
    let mut pos = 0usize;
    while pos + 5 <= data.len() {
        if data[pos] == 0 && data[pos + 1] == 0 && data[pos + 2] == 0 && data[pos + 3] == 1 {
            let start = pos + 4;
            let mut end = data.len();
            for i in start + 1..data.len().saturating_sub(3) {
                if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
                    end = i;
                    break;
                }
            }
            let nal = &data[start..end];
            let nal_type = if hevc {
                (nal.first()? >> 1) & 0x3f
            } else {
                nal.first()? & 0x1f
            };
            if nal_type == wanted_type {
                return Some(nal);
            }
            pos = end;
        } else {
            pos += 1;
        }
    }
    None
}

fn length_prefixed_to_annexb(data: &[u8], length_size: usize, out: &mut Vec<u8>) -> Result<()> {
    if !(1..=4).contains(&length_size) {
        bail!("unsupported NAL length size {length_size}");
    }
    let mut offset = 0usize;
    while offset + length_size <= data.len() {
        let mut length = 0usize;
        for i in 0..length_size {
            length = (length << 8) | usize::from(data[offset + i]);
        }
        offset += length_size;
        if length == 0 || offset + length > data.len() {
            bail!("malformed length-prefixed NAL");
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[offset..offset + length]);
        offset += length;
    }
    if offset != data.len() {
        bail!("trailing bytes in video sample");
    }
    Ok(())
}

fn length_prefixed_to_annexb_in_place(data: &mut [u8]) -> Result<()> {
    let mut offset = 0usize;
    while offset + 4 <= data.len() {
        let length = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        data[offset..offset + 4].copy_from_slice(&[0, 0, 0, 1]);
        offset += 4;
        if length == 0 || offset + length > data.len() {
            bail!("malformed length-prefixed NAL");
        }
        offset += length;
    }
    if offset != data.len() {
        bail!("trailing bytes in video sample");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::length_prefixed_to_annexb_in_place;

    #[test]
    fn annexb_in_place_rewrites_four_byte_lengths() {
        let mut data = [0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 2, 4, 5];
        length_prefixed_to_annexb_in_place(&mut data).unwrap();
        assert_eq!(data, [0, 0, 0, 1, 1, 2, 3, 0, 0, 0, 1, 4, 5]);
    }

    #[test]
    fn annexb_in_place_rejects_truncated_nal() {
        let mut data = [0, 0, 0, 5, 1, 2];
        assert!(length_prefixed_to_annexb_in_place(&mut data).is_err());
    }
}
