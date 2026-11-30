use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use shiguredo_mp4::bitstream::av1::{
    Av1ObuParseContext, Av1ObuType, Av1SampleEntryConfig, build_av01_box_from_config_obus,
    parse_frame_header_prefix, parse_obus, parse_sequence_header,
};
use shiguredo_mp4::bitstream::h265::{
    H265ConstantFrameRate, H265NalUnitType, H265SampleEntryConfig, LengthSize, build_hvc1_box,
    parse_annexb_nal_units,
};
use shiguredo_mp4::boxes::SampleEntry;
use shiguredo_mp4::mux::Mp4FileMuxer;
use shiguredo_mp4::mux::Sample;

use crate::pipeline::avcmux::H264Mp4Muxer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmfCodec {
    H264,
    Hevc,
    Av1,
}

/// Codec-selecting incremental MP4 muxer used by the direct AMF encoder.
pub(crate) enum VideoMp4Muxer {
    H264(H264Mp4Muxer),
    Hevc(HevcMp4Muxer),
    Av1(Av1Mp4Muxer),
}

impl VideoMp4Muxer {
    pub(crate) fn create(path: &Path, codec: AmfCodec, fps_num: u32, fps_den: u32) -> Result<Self> {
        Ok(match codec {
            AmfCodec::H264 => Self::H264(H264Mp4Muxer::create(path, fps_num, fps_den)?),
            AmfCodec::Hevc => Self::Hevc(HevcMp4Muxer::create(path, fps_num, fps_den)?),
            AmfCodec::Av1 => Self::Av1(Av1Mp4Muxer::create(path, fps_num, fps_den)?),
        })
    }

    pub(crate) fn write_access_unit(&mut self, bytes: &[u8]) -> Result<()> {
        match self {
            Self::H264(muxer) => muxer.write_access_unit(bytes),
            Self::Hevc(muxer) => muxer.write_access_unit(bytes),
            Self::Av1(muxer) => muxer.write_access_unit(bytes),
        }
    }

    pub(crate) fn finish(self) -> Result<usize> {
        match self {
            Self::H264(muxer) => muxer.finish(),
            Self::Hevc(muxer) => muxer.finish(),
            Self::Av1(muxer) => muxer.finish(),
        }
    }
}

struct Mp4SampleSink {
    file: File,
    muxer: Mp4FileMuxer,
    position: u64,
    timescale: NonZeroU32,
    frame_duration: u32,
    sample_entry_written: bool,
    samples: usize,
}

impl Mp4SampleSink {
    fn create(path: &Path, fps_num: u32, fps_den: u32, label: &str) -> Result<Self> {
        if fps_num == 0 || fps_den == 0 {
            bail!("invalid zero frame rate for {label} MP4 mux");
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("create direct {label} MP4 {}", path.display()))?;
        let muxer = Mp4FileMuxer::new().map_err(|error| anyhow!("create MP4 muxer: {error}"))?;
        file.write_all(muxer.initial_boxes_bytes())?;
        let position = muxer.initial_boxes_bytes().len() as u64;
        Ok(Self {
            file,
            muxer,
            position,
            timescale: NonZeroU32::new(fps_num).expect("checked nonzero"),
            frame_duration: fps_den,
            sample_entry_written: false,
            samples: 0,
        })
    }

    fn write_payload(
        &mut self,
        payload: &[u8],
        keyframe: bool,
        sample_entry: Option<SampleEntry>,
    ) -> Result<()> {
        let data_offset = self.position;
        self.file.write_all(payload)?;
        self.position = self
            .position
            .checked_add(payload.len() as u64)
            .ok_or_else(|| anyhow!("MP4 position overflow"))?;
        let sample_entry = if self.sample_entry_written {
            None
        } else {
            self.sample_entry_written = true;
            sample_entry
        };
        self.muxer
            .append_sample(&Sample {
                track_kind: shiguredo_mp4::TrackKind::Video,
                sample_entry,
                keyframe,
                timescale: self.timescale,
                duration: self.frame_duration,
                composition_time_offset: None,
                data_offset,
                data_size: payload.len(),
            })
            .map_err(|error| anyhow!("append MP4 sample: {error}"))?;
        self.samples += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<usize> {
        if self.samples == 0 {
            bail!("encoded stream produced no video samples");
        }
        let finalized = self
            .muxer
            .finalize()
            .map_err(|error| anyhow!("finalize MP4 mux: {error}"))?;
        let pairs: Vec<(u64, Vec<u8>)> = finalized
            .offset_and_bytes_pairs()
            .map(|(offset, bytes)| (offset, bytes.to_vec()))
            .collect();
        for (offset, bytes) in pairs {
            self.file.seek(SeekFrom::Start(offset))?;
            self.file.write_all(&bytes)?;
        }
        self.file.flush()?;
        self.file.sync_all()?;
        Ok(self.samples)
    }
}

struct PreparedHevcAccessUnit {
    payload: Vec<u8>,
    keyframe: bool,
    vps: Vec<Vec<u8>>,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
}

pub(crate) struct HevcMp4Muxer {
    sink: Mp4SampleSink,
    sample_entry: Option<SampleEntry>,
    pending: Vec<PreparedHevcAccessUnit>,
    vps: Vec<Vec<u8>>,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
}

impl HevcMp4Muxer {
    fn create(path: &Path, fps_num: u32, fps_den: u32) -> Result<Self> {
        Ok(Self {
            sink: Mp4SampleSink::create(path, fps_num, fps_den, "HEVC")?,
            sample_entry: None,
            pending: Vec::new(),
            vps: Vec::new(),
            sps: Vec::new(),
            pps: Vec::new(),
        })
    }

    fn write_access_unit(&mut self, annexb: &[u8]) -> Result<()> {
        let prepared = prepare_hevc_access_unit(annexb)?;
        if self.sample_entry.is_none() {
            collect_unique(&mut self.vps, &prepared.vps);
            collect_unique(&mut self.sps, &prepared.sps);
            collect_unique(&mut self.pps, &prepared.pps);
            self.pending.push(prepared);
            if self.vps.is_empty() || self.sps.is_empty() || self.pps.is_empty() {
                return Ok(());
            }
            let hvc1 = build_hvc1_box(
                &self.vps,
                &self.sps,
                &self.pps,
                &H265SampleEntryConfig {
                    length_size: LengthSize::FourBytes,
                    avg_frame_rate: H265SampleEntryConfig::AVG_FRAME_RATE_UNSPECIFIED,
                    constant_frame_rate: H265ConstantFrameRate::Constant,
                },
            )
            .map_err(|error| anyhow!("build hvcC from AMF access units: {error}"))?;
            self.sample_entry = Some(SampleEntry::Hvc1(hvc1));
            let pending = std::mem::take(&mut self.pending);
            for prepared in pending {
                self.write_prepared(prepared)?;
            }
            return Ok(());
        }
        self.write_prepared(prepared)
    }

    fn write_prepared(&mut self, prepared: PreparedHevcAccessUnit) -> Result<()> {
        self.sink.write_payload(
            &prepared.payload,
            prepared.keyframe,
            self.sample_entry.clone(),
        )
    }

    fn finish(self) -> Result<usize> {
        if !self.pending.is_empty() {
            bail!(
                "AMF HEVC stream ended before VPS/SPS/PPS became available ({} buffered access units)",
                self.pending.len()
            );
        }
        self.sink.finish()
    }
}

fn collect_unique(dst: &mut Vec<Vec<u8>>, src: &[Vec<u8>]) {
    for nal in src {
        if !dst.contains(nal) {
            dst.push(nal.clone());
        }
    }
}

fn prepare_hevc_access_unit(annexb: &[u8]) -> Result<PreparedHevcAccessUnit> {
    let nals = parse_annexb_nal_units(annexb).context("parse AMF HEVC Annex-B access unit")?;
    let mut payload = Vec::with_capacity(annexb.len());
    let mut keyframe = false;
    let mut vcl_count = 0usize;
    let mut vps = Vec::new();
    let mut sps = Vec::new();
    let mut pps = Vec::new();
    for nal in nals {
        let ty = match nal.nal_unit_type {
            H265NalUnitType::Vps => {
                vps.push(nal.data.to_vec());
                32
            }
            H265NalUnitType::Sps => {
                sps.push(nal.data.to_vec());
                33
            }
            H265NalUnitType::Pps => {
                pps.push(nal.data.to_vec());
                34
            }
            H265NalUnitType::Aud => 35,
            H265NalUnitType::PrefixSei => 39,
            H265NalUnitType::SuffixSei => 40,
            H265NalUnitType::Other(value) => value,
        };
        if ty < 32 {
            vcl_count += 1;
            if (16..=23).contains(&ty) {
                keyframe = true;
            }
        }
        if matches!(ty, 32..=34) {
            continue;
        }
        payload.extend_from_slice(&(nal.data.len() as u32).to_be_bytes());
        payload.extend_from_slice(nal.data);
    }
    if vcl_count == 0 {
        bail!("AMF HEVC access unit has no video coding layer NAL unit");
    }
    if payload.is_empty() {
        bail!("AMF HEVC access unit produced an empty MP4 sample");
    }
    Ok(PreparedHevcAccessUnit {
        payload,
        keyframe,
        vps,
        sps,
        pps,
    })
}

struct PreparedAv1Unit {
    payload: Vec<u8>,
    keyframe: bool,
    sequence_header_obu: Option<Vec<u8>>,
}

pub(crate) struct Av1Mp4Muxer {
    sink: Mp4SampleSink,
    sample_entry: Option<SampleEntry>,
    pending: Vec<PreparedAv1Unit>,
    config_obus: Vec<u8>,
}

impl Av1Mp4Muxer {
    fn create(path: &Path, fps_num: u32, fps_den: u32) -> Result<Self> {
        Ok(Self {
            sink: Mp4SampleSink::create(path, fps_num, fps_den, "AV1")?,
            sample_entry: None,
            pending: Vec::new(),
            config_obus: Vec::new(),
        })
    }

    fn write_access_unit(&mut self, temporal_unit: &[u8]) -> Result<()> {
        let prepared = prepare_av1_unit(temporal_unit)?;
        if self.sample_entry.is_none() {
            if let Some(sequence_header) = &prepared.sequence_header_obu {
                self.config_obus = sequence_header.clone();
            }
            self.pending.push(prepared);
            if self.config_obus.is_empty() {
                return Ok(());
            }
            let av01 = build_av01_box_from_config_obus(
                &self.config_obus,
                &Av1SampleEntryConfig {
                    initial_presentation_delay_minus_one: None,
                },
            )
            .map_err(|error| anyhow!("build av1C from AMF temporal units: {error}"))?;
            self.sample_entry = Some(SampleEntry::Av01(av01));
            let pending = std::mem::take(&mut self.pending);
            for prepared in pending {
                self.write_prepared(prepared)?;
            }
            return Ok(());
        }
        self.write_prepared(prepared)
    }

    fn write_prepared(&mut self, prepared: PreparedAv1Unit) -> Result<()> {
        self.sink.write_payload(
            &prepared.payload,
            prepared.keyframe,
            self.sample_entry.clone(),
        )
    }

    fn finish(self) -> Result<usize> {
        if !self.pending.is_empty() {
            bail!(
                "AMF AV1 stream ended before a sequence header became available ({} buffered temporal units)",
                self.pending.len()
            );
        }
        self.sink.finish()
    }
}

fn prepare_av1_unit(temporal_unit: &[u8]) -> Result<PreparedAv1Unit> {
    let obus = parse_obus(temporal_unit, Av1ObuParseContext::Sample)
        .map_err(|error| anyhow!("parse AMF AV1 temporal unit: {error}"))?;
    let mut payload = Vec::with_capacity(temporal_unit.len());
    let mut sequence_header_obu = None;
    let mut sequence_header = None;
    let mut frame_payload = None;
    let mut saw_frame = false;
    for obu in &obus {
        match obu.obu_type {
            Av1ObuType::TemporalDelimiter | Av1ObuType::Padding => continue,
            Av1ObuType::SequenceHeader => {
                sequence_header_obu = Some(obu.obu.to_vec());
                sequence_header = Some(
                    parse_sequence_header(obu.payload)
                        .map_err(|error| anyhow!("parse AMF AV1 sequence header: {error}"))?,
                );
                // AV1-ISOBMFF §2.4 requires an in-band sequence header
                // before the first frame header of a sync sample.
            }
            Av1ObuType::Frame | Av1ObuType::FrameHeader => {
                saw_frame = true;
                if frame_payload.is_none() {
                    frame_payload = Some(obu.payload);
                }
            }
            _ => {}
        }
        payload.extend_from_slice(obu.obu);
    }
    if !saw_frame || payload.is_empty() {
        bail!("AMF AV1 temporal unit has no frame OBU");
    }
    let keyframe = match (sequence_header, frame_payload) {
        (Some(seq), Some(frame)) => parse_frame_header_prefix(frame, &seq)
            .map_err(|error| anyhow!("parse AMF AV1 frame header: {error}"))?
            .is_rap(),
        _ => false,
    };
    Ok(PreparedAv1Unit {
        payload,
        keyframe,
        sequence_header_obu,
    })
}
