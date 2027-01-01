//! shiguredo_mp4 によるネイティブ索引構築（`PacketIndexer` の別実装）。
//!
//! `FfprobePacketIndexer` と同じ `PacketIndexBuildResult` を作る:
//! - パケット = サンプルテーブル展開（stts/stsc/stco/stsz/ctts/stss）
//! - 安全境界 = 映像のキーフレーム PTS（HEVC では先頭の VCL NAL を読んで
//!   IRAP を確認する。stss にあっても NAL 上 IRAP でないものは境界にしない、
//!   という fail-closed）
//! - 映像なし・切り詰め・stss 不在は `crate::native::fail_closed`

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

use cliptrim_core::{IndexProgress, PacketEntry, PacketFlags, PacketIndex, PacketTrack};
use shiguredo_mp4::bitstream::h265::{
    H265NalUnitType, LengthSize, parse_length_prefixed_nal_units,
};
use shiguredo_mp4::boxes::{SampleEntry, TrakBox};

use crate::error::{MediaError, MediaResult};
use crate::index::PacketIndexBuildResult;
use crate::native::fail_closed;
use crate::native::mp4::{expand_samples, first_sample_entry, read_header};
use crate::native::probe::{TOOL_NAME, TOOL_VERSION, build_document};
use crate::probe::ProbeOutcome;
use crate::probe::ffprobe::{self, map_stream, resolve_input_path};

/// 進行報告のパケット間隔（ffprobe 経路と同じ）。
const PROGRESS_INTERVAL_PACKETS: i32 = 2048;
/// 進行報告の時間間隔（ffprobe 経路と同じ）。
const PROGRESS_INTERVAL_TIME: Duration = Duration::from_millis(100);

/// shiguredo_mp4 による索引構築。キャッシュは持たない（初版）。
#[derive(Debug, Default)]
pub struct NativePacketIndexer;

impl NativePacketIndexer {
    pub fn new() -> Self {
        Self
    }

    /// `BuildAsync` 相当。
    pub fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndex> {
        Ok(self.build_detailed(path, progress)?.index)
    }

    /// `BuildValidatedAsync` 相当。
    pub fn build_validated(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<cliptrim_core::PacketIndexBuildOutcome> {
        let result = self.build_detailed(path, progress)?;
        let eligibility = result.eligibility();
        Ok(cliptrim_core::PacketIndexBuildOutcome {
            index: result.index,
            eligibility,
        })
    }

    /// `BuildDetailedAsync` 相当。
    pub fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndexBuildResult> {
        if path.trim().is_empty() {
            return Err(MediaError::input("パスが空です"));
        }
        let full_path = resolve_input_path(path)?;
        let stopwatch = Instant::now();

        let header = read_header(std::path::Path::new(&full_path))?;
        let mut file = std::fs::File::open(&full_path).map_err(|error| {
            MediaError::input(format!(
                "ファイルを開けませんでした: {full_path}（{error}）"
            ))
        })?;

        // fail-closed 判定（elst・サンプル表の整合）は build_document /
        // expand_samples の中で行う。

        // probe 側と同じ事実を共有するため、文書→結果は共通の build_document /
        // build_outcome を通す（適格性・movie_time_base・codec_config_hash が一致する）。
        let document = build_document(&header)?;
        let probe: ProbeOutcome = ffprobe::build_outcome(
            &full_path,
            document.clone(),
            TOOL_NAME.to_string(),
            TOOL_VERSION.to_string(),
            String::new(),
        )?;

        let total_bytes = header.file_size as i64;
        let mut tracks: Vec<PacketTrack> = Vec::new();
        let mut diagnostics: Vec<String> = Vec::new();
        let mut packets_read = 0i32;
        let mut payload_bytes = 0i64;
        let mut non_monotonic_dts = 0i32;
        let mut reported = 0i32;
        let mut progress_clock = Instant::now();

        for stream in &document.streams {
            let Some(trak) = header.moov.trak_boxes.get(stream.index as usize) else {
                continue;
            };
            let samples = expand_samples(
                trak,
                header.file_size,
                u64::from(header.moov.mvhd_box.timescale.get()),
            )?;
            if samples.is_empty() {
                diagnostics.push(format!(
                    "ストリーム {}（{}）にパケットがありません。索引から除外しました。",
                    stream.index, stream.codec_type
                ));
                continue;
            }

            let mut packets = Vec::with_capacity(samples.len());
            let mut previous_dts: Option<i64> = None;
            for (ordinal, sample) in samples.iter().enumerate() {
                if let Some(previous) = previous_dts
                    && sample.dts < previous
                {
                    non_monotonic_dts += 1;
                }
                previous_dts = Some(sample.dts);

                packets.push(PacketEntry {
                    ordinal: ordinal as i32,
                    pts: sample.pts,
                    dts: sample.dts,
                    duration: sample.duration,
                    file_offset: sample.offset,
                    size: i32::try_from(sample.size)
                        .map_err(|_| fail_closed("サンプルサイズが i32 を超えます"))?,
                    flags: (if sample.is_key {
                        PacketFlags::KEY.bits()
                    } else {
                        0
                    }) | (if sample.discard {
                        PacketFlags::DISCARD.bits()
                    } else {
                        0
                    }),
                });
                packets_read += 1;
                payload_bytes += sample.size;

                reported += 1;
                if reported >= PROGRESS_INTERVAL_PACKETS
                    && progress_clock.elapsed() >= PROGRESS_INTERVAL_TIME
                {
                    if let Some(report) = progress {
                        report(IndexProgress {
                            packets_read,
                            bytes_read: sample.offset + sample.size,
                            total_bytes,
                        });
                    }
                    reported = 0;
                    progress_clock = Instant::now();
                }
            }

            let descriptor = map_stream(stream);
            tracks.push(PacketTrack::new(descriptor, packets));
        }

        let Some(video_position) = tracks.iter().position(|t| t.descriptor().is_video()) else {
            return Err(MediaError::input(
                "映像パケットが1件も取得できませんでした。",
            ));
        };

        // 映像トラック（trak 側の添字は stream.index と一致する）。
        let video_trak_index = document
            .streams
            .iter()
            .find(|stream| stream.is_video())
            .map(|stream| stream.index as usize);
        let video_trak = video_trak_index.and_then(|i| header.moov.trak_boxes.get(i));
        let is_hevc = video_trak
            .and_then(first_sample_entry)
            .map(|entry| matches!(entry, SampleEntry::Hev1(_) | SampleEntry::Hvc1(_)))
            .unwrap_or(false);
        let avc = matches!(
            video_trak.and_then(first_sample_entry),
            Some(SampleEntry::Avc1(_))
        );
        if is_hevc || avc {
            let stbl = &video_trak.expect("checked").mdia_box.minf_box.stbl_box;
            if stbl.stss_box.is_none() {
                return Err(fail_closed(
                    "映像トラックに stss（同期サンプル表）がありません",
                ));
            }
        }

        let video_track = &tracks[video_position];

        // 安全境界の候補: 映像のキーフレーム PTS。HEVC では先頭の VCL NAL を読んで
        // IRAP（IDR/BLA/CRA 系）かを確認する。stss があっても NAL 上 IRAP でない場合は
        // 境界にしない（C# 版より厳しい fail-closed）。
        let mut boundaries = Vec::new();
        let mut seen = HashSet::new();
        let mut first_nal_is_random_access = false;
        if is_hevc || avc {
            let length_size = nal_length_size(video_trak.expect("checked"))?;
            for (index, packet) in video_track.packets().iter().enumerate() {
                if !packet.is_key() {
                    continue;
                }
                let mut data = vec![0u8; packet.size as usize];
                file.seek(SeekFrom::Start(packet.file_offset as u64))
                    .map_err(MediaError::Io)?;
                file.read_exact(&mut data).map_err(|error| {
                    fail_closed(format!(
                        "キーフレームの読み取りに失敗しました（書き込み中か切り詰め）: {error}"
                    ))
                })?;
                let inspect = if avc { is_avc_idr } else { is_hevc_irap };
                let is_irap = inspect(&data, length_size).map_err(|message| {
                    fail_closed(format!("キーフレームの NAL 解析に失敗しました: {message}"))
                })?;
                if is_irap {
                    if index == 0 {
                        first_nal_is_random_access = true;
                    }
                    if seen.insert(packet.pts) {
                        boundaries.push(packet.pts);
                    }
                } else {
                    diagnostics.push(format!(
                        "PTS {} は stss でキーフレームとされていますが、先頭の VCL NAL が IRAP ではありませんでした。境界から除外しました。",
                        packet.pts
                    ));
                }
            }
        } else {
            for packet in video_track.packets() {
                if packet.is_key() && seen.insert(packet.pts) {
                    boundaries.push(packet.pts);
                }
            }
        }
        boundaries.sort();

        let checked_nal = is_hevc || avc;
        let first_video_packet_is_key = if checked_nal {
            first_nal_is_random_access
        } else {
            video_track.packets()[0].is_key()
        };
        let mut head_fallback = false;
        if !first_video_packet_is_key {
            diagnostics.push(format!(
                "先頭の映像パケット（PTS {}）にキーフレームの印がありません。この位置からの独立復号は未確認です。",
                video_track.packets()[0].pts
            ));
        }
        if boundaries.is_empty() {
            // K フラグが1つも無い素材。ffprobe 経路と同じく先頭を表示用フォールバックにする。
            boundaries.push(video_track.packets()[0].pts);
            head_fallback = true;
            diagnostics.push(
                "K フラグ付きの映像パケットが無いため、先頭パケットを表示用の境界にした。保存は不可。"
                    .to_string(),
            );
        }

        if non_monotonic_dts > 0 {
            diagnostics.push(format!(
                "DTS が逆行するパケットが {} 件ありました。",
                non_monotonic_dts
            ));
        }

        if let Some(report) = progress {
            report(IndexProgress {
                packets_read,
                bytes_read: payload_bytes,
                total_bytes,
            });
        }

        let index = PacketIndex::new(
            probe.result.identity.clone(),
            tracks,
            boundaries,
            probe.result.movie_time_base,
        )
        .map_err(MediaError::Core)?;

        Ok(PacketIndexBuildResult {
            index,
            probe,
            elapsed: stopwatch.elapsed(),
            packets_read,
            packet_payload_bytes: payload_bytes,
            non_monotonic_dts_packets: non_monotonic_dts,
            unknown_stream_packets: 0,
            first_video_packet_is_key,
            head_frame_boundary_fallback: head_fallback,
            diagnostics,
            from_cache: false,
            from_disk_cache: false,
        })
    }
}

#[test]
fn avc_requires_idr_slices() {
    let length = LengthSize::from_length_size_minus_one(3).unwrap();
    let idr = [0, 0, 0, 2, 0x65, 0x88];
    let inter = [0, 0, 0, 2, 0x41, 0x88];
    assert!(is_avc_idr(&idr, length).unwrap());
    assert!(!is_avc_idr(&inter, length).unwrap());
    assert!(!is_avc_idr(&[idr, inter].concat(), length).unwrap());
    assert!(is_avc_idr(&idr[..5], length).is_err());
}

fn is_avc_idr(data: &[u8], length_size: LengthSize) -> Result<bool, String> {
    use shiguredo_mp4::bitstream::h264::{H264NalUnitType, parse_length_prefixed_nal_units};
    let mut idr = false;
    for nal in parse_length_prefixed_nal_units(data, length_size).map_err(|e| e.to_string())? {
        match nal.nal_unit_type {
            H264NalUnitType::IdrSlice if nal.data.len() > 1 && nal.data[0] & 0x60 != 0 => {
                idr = true
            }
            H264NalUnitType::IdrSlice
            | H264NalUnitType::NonIdrSlice
            | H264NalUnitType::Other(2..=4 | 19..=21) => return Ok(false),
            _ => {}
        }
    }
    Ok(idr)
}

/// avcC または hvcC から NAL 長フィールドの幅を取る。
fn nal_length_size(trak: &TrakBox) -> MediaResult<LengthSize> {
    let hvcc = match first_sample_entry(trak) {
        Some(SampleEntry::Avc1(entry)) => {
            return LengthSize::from_length_size_minus_one(
                entry.avcc_box.length_size_minus_one.get(),
            )
            .map_err(|_| fail_closed("avcC の lengthSizeMinusOne が不正です"));
        }
        Some(SampleEntry::Hev1(entry)) => &entry.hvcc_box,
        Some(SampleEntry::Hvc1(entry)) => &entry.hvcc_box,
        _ => return Err(fail_closed("hvcC がありません")),
    };
    LengthSize::from_length_size_minus_one(hvcc.length_size_minus_one.get())
        .map_err(|_| fail_closed("hvcC の lengthSizeMinusOne が不正です"))
}

/// length-prefixed NAL 列の中で、先頭の VCL NAL が IRAP かを判定する。
/// IRAP = nal_unit_type 16..=23（BLA 系 / IDR 系 / CRA）。先頭 VCL が
/// IRAP でなければ false（例: 後続 P/B フレーム）。
fn is_hevc_irap(data: &[u8], length_size: LengthSize) -> Result<bool, String> {
    let units =
        parse_length_prefixed_nal_units(data, length_size).map_err(|error| error.to_string())?;
    for nal in units {
        // VCL は nal_unit_type < 32（この enum では Other(v) に入る）。
        if let H265NalUnitType::Other(value) = nal.nal_unit_type
            && value < 32
        {
            return Ok((16..=23).contains(&value));
        }
    }
    Ok(false)
}

/// キーフレームのペイロードがランダムアクセス開始点（IRAP / IDR）かを
/// サンプル記述の形式に合わせて NAL 解析で確認する。ffprobe 経路でも使う。
pub(crate) fn keyframe_is_random_access(trak: &TrakBox, data: &[u8]) -> MediaResult<bool> {
    let length_size = nal_length_size(trak)?;
    let checked = match first_sample_entry(trak) {
        Some(SampleEntry::Avc1(_)) => is_avc_idr(data, length_size),
        Some(SampleEntry::Hev1(_)) | Some(SampleEntry::Hvc1(_)) => is_hevc_irap(data, length_size),
        _ => return Err(fail_closed("映像サンプル記述の形式を確認できません")),
    };
    checked.map_err(|message| fail_closed(format!("先頭 VCL NAL の解析に失敗しました: {message}")))
}
