//! Incremental H.264 access-unit to MP4 muxing for the direct AMF encoder.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use shiguredo_mp4::TrackKind;
use shiguredo_mp4::bitstream::h264::{
    H264NalUnitType, H264SampleEntryConfig, LengthSize, build_avc1_box, parse_annexb_nal_units,
};
use shiguredo_mp4::boxes::SampleEntry;
use shiguredo_mp4::mux::{Mp4FileMuxer, Sample};

struct PreparedAccessUnit {
    payload: Vec<u8>,
    keyframe: bool,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
}

/// Write one-frame Annex-B access units as length-prefixed H.264 MP4 samples.
/// The muxer owns the output file for the whole encode and finalizes `moov`
/// only after the encoder output thread observes drain completion.
pub(crate) struct H264Mp4Muxer {
    file: File,
    muxer: Mp4FileMuxer,
    position: u64,
    timescale: NonZeroU32,
    frame_duration: u32,
    sample_entry: Option<SampleEntry>,
    sample_entry_written: bool,
    pending: Vec<PreparedAccessUnit>,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
    samples: usize,
}

impl H264Mp4Muxer {
    pub(crate) fn create(path: &Path, fps_num: u32, fps_den: u32) -> Result<Self> {
        if fps_num == 0 || fps_den == 0 {
            bail!("invalid zero frame rate for H.264 MP4 mux");
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("create direct H.264 MP4 {}", path.display()))?;
        let muxer = Mp4FileMuxer::new().map_err(|error| anyhow!("create MP4 muxer: {error}"))?;
        file.write_all(muxer.initial_boxes_bytes())?;
        let position = muxer.initial_boxes_bytes().len() as u64;
        Ok(Self {
            file,
            muxer,
            position,
            timescale: NonZeroU32::new(fps_num).expect("checked nonzero"),
            frame_duration: fps_den,
            sample_entry: None,
            sample_entry_written: false,
            pending: Vec::new(),
            sps: Vec::new(),
            pps: Vec::new(),
            samples: 0,
        })
    }

    pub(crate) fn write_access_unit(&mut self, annexb: &[u8]) -> Result<()> {
        let prepared = prepare_access_unit(annexb)?;
        if self.sample_entry.is_none() {
            for sps in &prepared.sps {
                if !self.sps.contains(sps) {
                    self.sps.push(sps.clone());
                }
            }
            for pps in &prepared.pps {
                if !self.pps.contains(pps) {
                    self.pps.push(pps.clone());
                }
            }
            self.pending.push(prepared);
            if self.sps.is_empty() || self.pps.is_empty() {
                return Ok(());
            }
            let avc1 = build_avc1_box(
                &self.sps,
                &self.pps,
                &H264SampleEntryConfig {
                    length_size: LengthSize::FourBytes,
                },
            )
            .map_err(|error| anyhow!("build avcC from AMF access units: {error}"))?;
            self.sample_entry = Some(SampleEntry::Avc1(avc1));
            let pending = std::mem::take(&mut self.pending);
            for prepared in pending {
                self.write_prepared(prepared)?;
            }
            return Ok(());
        }
        self.write_prepared(prepared)
    }

    fn write_prepared(&mut self, prepared: PreparedAccessUnit) -> Result<()> {
        let data_offset = self.position;
        self.file.write_all(&prepared.payload)?;
        self.position = self
            .position
            .checked_add(prepared.payload.len() as u64)
            .ok_or_else(|| anyhow!("H.264 MP4 position overflow"))?;
        let sample_entry = if self.sample_entry_written {
            None
        } else {
            self.sample_entry_written = true;
            Some(
                self.sample_entry
                    .clone()
                    .ok_or_else(|| anyhow!("missing H.264 sample entry"))?,
            )
        };
        self.muxer
            .append_sample(&Sample {
                track_kind: TrackKind::Video,
                sample_entry,
                keyframe: prepared.keyframe,
                timescale: self.timescale,
                duration: self.frame_duration,
                composition_time_offset: None,
                data_offset,
                data_size: prepared.payload.len(),
            })
            .map_err(|error| anyhow!("append H.264 MP4 sample: {error}"))?;
        self.samples += 1;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<usize> {
        if !self.pending.is_empty() {
            bail!(
                "AMF H.264 stream ended before SPS/PPS became available ({} buffered access units)",
                self.pending.len()
            );
        }
        if self.samples == 0 {
            bail!("AMF H.264 stream produced no access units");
        }
        let finalized = self
            .muxer
            .finalize()
            .map_err(|error| anyhow!("finalize H.264 MP4 mux: {error}"))?;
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

fn prepare_access_unit(annexb: &[u8]) -> Result<PreparedAccessUnit> {
    let nals = parse_annexb_nal_units(annexb).context("parse AMF Annex-B access unit")?;
    let mut payload = Vec::with_capacity(annexb.len());
    let mut keyframe = false;
    let mut vcl_count = 0usize;
    let mut sps = Vec::new();
    let mut pps = Vec::new();
    for nal in nals {
        match nal.nal_unit_type {
            H264NalUnitType::Sps => {
                sps.push(nal.data.to_vec());
                continue;
            }
            H264NalUnitType::Pps => {
                pps.push(nal.data.to_vec());
                continue;
            }
            H264NalUnitType::IdrSlice => {
                keyframe = true;
                vcl_count += 1;
            }
            H264NalUnitType::NonIdrSlice => {
                vcl_count += 1;
            }
            _ => {}
        }
        payload.extend_from_slice(&(nal.data.len() as u32).to_be_bytes());
        payload.extend_from_slice(nal.data);
    }
    if vcl_count == 0 {
        bail!("AMF access unit has no video coding layer NAL unit");
    }
    if payload.is_empty() {
        bail!("AMF access unit produced an empty MP4 sample");
    }
    Ok(PreparedAccessUnit {
        payload,
        keyframe,
        sps,
        pps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cliptrim_media::export::sample_table;

    const SPS: &[u8] = &[
        0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xa0, 0x3d, 0xb0, 0x11, 0x00, 0x00, 0x03, 0x00,
        0x01, 0x00, 0x00, 0x03, 0x00, 0x32, 0x0f, 0x16, 0x2d, 0x96,
    ];
    const PPS: &[u8] = &[0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&[0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    }

    fn test_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hl-render-avcmux-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn access_units_become_length_prefixed_mp4_samples() {
        let path = test_path("out.mp4");
        let idr = [0x65, 0x88, 0x84, 0x21];
        let non_idr = [0x41, 0x9a, 0x22];
        let mut muxer = H264Mp4Muxer::create(&path, 60, 1).unwrap();
        muxer.write_access_unit(&annexb(&[SPS, PPS, &idr])).unwrap();
        muxer.write_access_unit(&annexb(&[&non_idr])).unwrap();
        assert_eq!(muxer.finish().unwrap(), 2);

        let table = sample_table::try_read(&path.to_string_lossy()).unwrap();
        let video = table.video_tracks().pop().unwrap();
        assert_eq!(video.sample_count(), 2);
        assert_eq!(video.time_scale, 60);
        assert!(video.sample_at(0).is_key);
        assert!(!video.sample_at(1).is_key);
        assert_eq!(video.sample_at(0).duration, 1);
        assert_eq!(video.sample_at(0).pts, video.sample_at(0).dts);

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(4).any(|window| window == b"avcC"));
        let first_position = video.sample_at(0).position as usize;
        assert_eq!(
            u32::from_be_bytes(
                bytes[first_position..first_position + 4]
                    .try_into()
                    .unwrap()
            ),
            idr.len() as u32
        );
        assert_ne!(&bytes[first_position..first_position + 3], [0, 0, 1]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_parameter_sets_fail_closed() {
        let path = test_path("missing.mp4");
        let idr = [0x65, 0x88, 0x84, 0x21];
        let mut muxer = H264Mp4Muxer::create(&path, 60, 1).unwrap();
        muxer.write_access_unit(&annexb(&[&idr])).unwrap();
        let error = muxer.finish().unwrap_err().to_string();
        assert!(error.contains("SPS/PPS"), "{error}");
        let _ = std::fs::remove_file(&path);
    }
}
