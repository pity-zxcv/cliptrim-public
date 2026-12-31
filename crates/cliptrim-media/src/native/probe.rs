//! shiguredo_mp4 によるネイティブ probe（`MediaProbe` の別実装）。
//!
//! 生成する `FfprobeDocument` / `ProbeResult` は ffprobe 経路と同じフィールド構造で、
//! 同じ `build_outcome`（適格性判定・movie_time_base・codec_config_hash）を通す。
//! 差分試験で ffprobe 出力とキー単位で突き合わせられるよう、値は ffprobe の
//! 命名（"Main"、"yuv420p"、"bt709"、"mov,mp4,m4a,3gp,3g2,mj2" など）に揃える。

use shiguredo_mp4::Encode;
use shiguredo_mp4::boxes::{Mp4aBox, SampleEntry, TrakBox};

use crate::error::MediaResult;
use crate::native::mp4::{
    Mp4Header, expand_samples, first_sample_entry, fourcc, handler_type, read_colr, read_header,
    sample_count,
};
use crate::probe::ProbeOutcome;
use crate::probe::document::{FfprobeDocument, FfprobeFormatInfo, FfprobeStreamInfo};
use crate::probe::ffprobe::{self, resolve_input_path};
use cliptrim_core::TimeBase;

/// ツール名（`ProbeResult.tool_name`）。ffprobe 経路と区別できるようにする。
pub const TOOL_NAME: &str = "shiguredo_mp4";
/// 使っている shiguredo_mp4 の版（crates.io のカレンダー版）。
pub const TOOL_VERSION: &str = "2026.5.0";

/// shiguredo_mp4 による基本解析。elst 付き・書き込み中・壊れた moov は fail-closed。
#[derive(Debug, Default)]
pub struct NativeProbe;

impl NativeProbe {
    pub fn new() -> Self {
        Self
    }

    /// `ProbeDocumentAsync` 相当。
    pub fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome> {
        let full_path = resolve_input_path(path)?;
        let header = read_header(std::path::Path::new(&full_path))?;
        let document = build_document(&header)?;
        ffprobe::build_outcome(
            &full_path,
            document,
            TOOL_NAME.to_string(),
            shiguredo_mp4_version(),
            String::new(),
        )
    }
}

fn shiguredo_mp4_version() -> String {
    TOOL_VERSION.to_string()
}

/// moov から `FfprobeDocument` 相当を組み立てる。
pub(crate) fn build_document(header: &Mp4Header) -> MediaResult<FfprobeDocument> {
    let mvhd = &header.moov.mvhd_box;
    let mut streams = Vec::new();
    for (index, trak) in header.moov.trak_boxes.iter().enumerate() {
        streams.push(map_trak(header, trak, index as i32)?);
    }

    let duration_seconds = if mvhd.timescale.get() > 0 {
        mvhd.duration as f64 / f64::from(mvhd.timescale.get())
    } else {
        0.0
    };

    let format = FfprobeFormatInfo {
        format_name: "mov,mp4,m4a,3gp,3g2,mj2".to_string(),
        format_long_name: "QuickTime / MOV".to_string(),
        duration: Some(format!("{duration_seconds:.6}")),
        start_time: Some("0.000000".to_string()),
        size: Some(header.file_size as i64),
        bit_rate: (duration_seconds > 0.0)
            .then(|| (header.file_size as f64 * 8.0 / duration_seconds) as i64),
        major_brand: header.ftyp.as_ref().map(|f| fourcc(f.major_brand.get())),
        compatible_brands: header.ftyp.as_ref().map(|f| {
            f.compatible_brands
                .iter()
                .map(|b| fourcc(b.get()))
                .collect::<Vec<_>>()
                .join(",")
        }),
        encoder: None,
    };

    Ok(FfprobeDocument { format, streams })
}

/// trak を `FfprobeStreamInfo` 相当へ写す。
fn map_trak(header: &Mp4Header, trak: &TrakBox, index: i32) -> MediaResult<FfprobeStreamInfo> {
    let mdhd = &trak.mdia_box.mdhd_box;
    let stbl = &trak.mdia_box.minf_box.stbl_box;
    let timescale = i64::from(mdhd.timescale.get());
    let time_base = TimeBase::new_unchecked(1, timescale.max(1));
    let count = sample_count(&stbl.stsz_box) as i64;
    let is_default = trak.tkhd_box.flag_track_enabled;
    let language = String::from_utf8_lossy(&mdhd.language.as_bytes()).into_owned();
    // hdlr.name は Pascal 文字列（先頭 1 バイトが長さ）か終端 NUL 付きのことがある。
    let name_bytes = &trak.mdia_box.hdlr_box.name;
    let name_start = usize::from(!name_bytes.is_empty() && name_bytes[0] < 0x20);
    let name_end = name_bytes
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(name_bytes.len());
    let handler_name = {
        let name =
            String::from_utf8_lossy(&name_bytes[name_start..name_end.max(name_start)]).into_owned();
        (!name.is_empty()).then_some(name)
    };
    let samples = expand_samples(
        trak,
        header.file_size,
        u64::from(header.moov.mvhd_box.timescale.get()),
    )?;
    let start_pts = samples.first().map(|s| s.pts);
    let stts_total: i64 = samples.iter().map(|s| s.duration).sum();
    let duration_ticks = if mdhd.duration > 0 {
        i64::try_from(mdhd.duration).ok()
    } else {
        Some(stts_total)
    };

    // フレームレート（ffprobe の "n/d" 形式に揃える）。
    let frame_rate = if count > 0 && stts_total > 0 {
        let num = count.saturating_mul(timescale);
        let g = cliptrim_core::gcd(num, stts_total);
        format!("{}/{}", num / g, stts_total / g)
    } else {
        "0/0".to_string()
    };

    let mut info = blank_stream_info(index, time_base);
    info.codec_tag_string = sample_entry_tag(trak);
    info.codec_tag = format!("0x{:08x}", codec_tag_value(&info.codec_tag_string));
    info.codec_type = codec_type_string(trak).to_string();
    info.time_base_text = format!("1/{timescale}");
    info.time_base = time_base;
    info.start_pts = start_pts;
    info.duration_ticks = duration_ticks;
    info.frame_count = Some(count);
    info.language = Some(language);
    info.handler_name = handler_name;
    info.is_default = is_default;
    info.r_frame_rate = frame_rate.clone();
    info.average_frame_rate = frame_rate;

    match first_sample_entry(trak) {
        Some(SampleEntry::Hev1(entry)) => {
            fill_hevc(&mut info, &entry.hvcc_box, &entry.visual, trak, stbl)?;
            info.codec_tag_string = "hev1".to_string();
        }
        Some(SampleEntry::Hvc1(entry)) => {
            fill_hevc(&mut info, &entry.hvcc_box, &entry.visual, trak, stbl)?;
            info.codec_tag_string = "hvc1".to_string();
        }
        Some(SampleEntry::Avc1(entry)) => {
            let avcc = &entry.avcc_box;
            info.codec_name = "h264".into();
            info.codec_tag_string = "avc1".into();
            info.codec_long_name = "H.264 / AVC".into();
            info.extradata_size = encode_len(avcc).saturating_sub(8) as i32;
            info.level = Some(i32::from(avcc.avc_level_indication));
            if let Some(bytes) = avcc.sps_list.first()
                && let Ok(sps) = shiguredo_mp4::bitstream::h264::parse_sps(bytes)
                && sps.profile_level_id.profile_idc == avcc.avc_profile_indication
                && !avcc.pps_list.is_empty()
            {
                info.profile = match avcc.avc_profile_indication {
                    66 if avcc.profile_compatibility & 64 != 0 => "Constrained Baseline",
                    66 => "Baseline",
                    77 => "Main",
                    100 => "High",
                    _ => "unknown",
                }
                .into();
                info.width = i32::from(sps.width);
                info.height = i32::from(sps.height);
                info.coded_width = info.width;
                info.coded_height = info.height;
                if sps.chroma_format_idc == 1
                    && sps.bit_depth_luma_minus8 == 0
                    && sps.bit_depth_chroma_minus8 == 0
                {
                    info.pixel_format = "yuv420p".into();
                }
            }
            fill_video_metadata(&mut info, trak, stbl)?;
        }
        Some(SampleEntry::Mp4a(entry)) => {
            fill_aac(&mut info, entry, trak);
        }
        _ => {}
    }

    Ok(info)
}

/// 未設定フィールドを ffprobe の既定（空文字・0）に揃えた空の `FfprobeStreamInfo`。
fn blank_stream_info(index: i32, time_base: TimeBase) -> FfprobeStreamInfo {
    FfprobeStreamInfo {
        index,
        codec_type: String::new(),
        codec_name: String::new(),
        codec_long_name: String::new(),
        profile: String::new(),
        codec_tag_string: String::new(),
        codec_tag: String::new(),
        width: 0,
        height: 0,
        coded_width: 0,
        coded_height: 0,
        has_b_frames: 0,
        pixel_format: String::new(),
        level: None,
        color_range: String::new(),
        color_space: String::new(),
        color_transfer: String::new(),
        color_primaries: String::new(),
        sample_aspect_ratio: String::new(),
        display_aspect_ratio: String::new(),
        r_frame_rate: String::new(),
        average_frame_rate: String::new(),
        time_base,
        time_base_text: String::new(),
        start_pts: None,
        duration_ticks: None,
        bit_rate: None,
        frame_count: None,
        extradata_size: 0,
        sample_rate: 0,
        channels: 0,
        channel_layout: String::new(),
        initial_padding: None,
        language: None,
        handler_name: None,
        track_name: None,
        is_default: false,
    }
}

fn codec_type_string(trak: &TrakBox) -> &'static str {
    match handler_type(trak) {
        [b'v', b'i', b'd', b'e'] => "video",
        [b's', b'o', b'u', b'n'] => "audio",
        [b's', b'u', b'b', b't'] | [b't', b'e', b'x', b't'] => "subtitle",
        _ => "unknown",
    }
}

fn sample_entry_tag(trak: &TrakBox) -> String {
    match first_sample_entry(trak) {
        Some(SampleEntry::Hev1(_)) => "hev1".to_string(),
        Some(SampleEntry::Hvc1(_)) => "hvc1".to_string(),
        Some(SampleEntry::Mp4a(_)) => "mp4a".to_string(),
        Some(SampleEntry::Avc1(_)) => "avc1".to_string(),
        _ => String::new(),
    }
}

fn codec_tag_value(tag: &str) -> u32 {
    let bytes = tag.as_bytes();
    if bytes.len() == 4 {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
        0
    }
}

/// hev1/hvc1 のフィールドを埋める。
fn fill_hevc(
    info: &mut FfprobeStreamInfo,
    hvcc: &shiguredo_mp4::boxes::HvccBox,
    visual: &shiguredo_mp4::boxes::VisualSampleEntryFields,
    trak: &TrakBox,
    stbl: &shiguredo_mp4::boxes::StblBox,
) -> MediaResult<()> {
    info.codec_name = "hevc".to_string();
    info.codec_long_name = "H.265 / HEVC (High Efficiency Video Coding)".to_string();
    info.profile = hevc_profile_name(hvcc.general_profile_idc.get()).to_string();
    info.level = Some(i32::from(hvcc.general_level_idc));
    info.extradata_size = encode_len(hvcc).saturating_sub(8) as i32;

    // SPS から画素情報を取る（VUI は shiguredo_mp4 の parse_sps が返さないため
    // 色関連は colr ボックス経由）。
    if let Some(sps) = hvcc
        .nalu_arrays
        .iter()
        .find(|array| array.nal_unit_type.get() == 33)
        .and_then(|array| array.nalus.first())
    {
        match shiguredo_mp4::bitstream::h265::parse_sps(sps) {
            Ok(sps) => {
                info.width = i32::from(sps.width);
                info.height = i32::from(sps.height);
                info.coded_width = i32::from(sps.width);
                info.coded_height = i32::from(sps.height);
                info.pixel_format = hevc_pixel_format(&sps).to_string();
            }
            Err(_) => {
                info.width = i32::from(visual.width);
                info.height = i32::from(visual.height);
                info.coded_width = i32::from(visual.width);
                info.coded_height = i32::from(visual.height);
            }
        }
    } else {
        info.width = i32::from(visual.width);
        info.height = i32::from(visual.height);
        info.coded_width = i32::from(visual.width);
        info.coded_height = i32::from(visual.height);
    }

    fill_video_metadata(info, trak, stbl)
}

fn fill_video_metadata(
    info: &mut FfprobeStreamInfo,
    trak: &TrakBox,
    stbl: &shiguredo_mp4::boxes::StblBox,
) -> MediaResult<()> {
    let has_b_frames = stbl
        .ctts_box
        .as_ref()
        .map(|ctts| ctts.entries.iter().any(|e| e.sample_offset > 0))
        .unwrap_or(false);
    info.has_b_frames = i32::from(has_b_frames);

    // 色関連: colr（nclx）があればそれを使い、無ければ "unknown"（ffprobe の未指定表現）。
    let colr = read_colr(trak);
    info.color_range = colr
        .map(|c| if c.full_range { "pc" } else { "tv" })
        .unwrap_or("unknown")
        .to_string();
    info.color_space = colr
        .map(|c| color_space_name(c.matrix))
        .unwrap_or("unknown")
        .to_string();
    info.color_transfer = colr
        .map(|c| color_transfer_name(c.transfer))
        .unwrap_or("unknown")
        .to_string();
    info.color_primaries = colr
        .map(|c| color_primaries_name(c.primaries))
        .unwrap_or("unknown")
        .to_string();

    info.sample_aspect_ratio = "N/A".to_string();
    info.display_aspect_ratio = "N/A".to_string();
    Ok(())
}

/// mp4a（AAC）のフィールドを埋める。
fn fill_aac(info: &mut FfprobeStreamInfo, entry: &Mp4aBox, _trak: &TrakBox) {
    info.codec_name = "aac".to_string();
    info.codec_long_name = "AAC (Advanced Audio Coding)".to_string();
    info.profile = aac_profile_name(&entry.esds_box).to_string();
    info.sample_rate = i32::from(entry.audio.samplerate.integer);
    info.channels = i32::from(entry.audio.channelcount);
    info.channel_layout = aac_channel_layout(entry.audio.channelcount).to_string();
    info.extradata_size = entry
        .esds_box
        .es
        .dec_config_descr
        .dec_specific_info
        .as_ref()
        .map(|info_| info_.payload.len() as i32)
        .unwrap_or(0);
    let avg = entry.esds_box.es.dec_config_descr.avg_bitrate;
    info.bit_rate = (avg > 0).then(|| i64::from(avg));
}

/// hvcC のエンコード長（`extradata_size` の近似。box ヘッダー 8 バイトを除く）。
fn encode_len<T: Encode>(value: &T) -> usize {
    let mut buffer = vec![0u8; 16 * 1024];
    value.encode(&mut buffer).unwrap_or(0)
}

fn hevc_profile_name(profile_idc: u8) -> &'static str {
    match profile_idc {
        1 => "Main",
        2 => "Main 10",
        3 => "Main Still Picture",
        _ => "unknown",
    }
}

fn hevc_pixel_format(sps: &shiguredo_mp4::bitstream::h265::H265Sps) -> &'static str {
    let luma = sps.bit_depth_luma_minus8 + 8;
    match (sps.chroma_format_idc, luma) {
        (1, 8) => "yuv420p",
        (1, 10) => "yuv420p10le",
        (1, 12) => "yuv420p12le",
        (2, 8) => "yuv422p",
        (2, 10) => "yuv422p10le",
        (2, 12) => "yuv422p12le",
        (3, 8) => "yuv444p",
        (3, 10) => "yuv444p10le",
        (3, 12) => "yuv444p12le",
        (0, _) => "gray",
        _ => "unknown",
    }
}

fn aac_profile_name(esds: &shiguredo_mp4::boxes::EsdsBox) -> &'static str {
    let Some(info) = &esds.es.dec_config_descr.dec_specific_info else {
        return "unknown";
    };
    let Some(&first) = info.payload.first() else {
        return "unknown";
    };
    // AudioSpecificConfig の先頭 5 ビットが audioObjectType。
    let object_type = first >> 3;
    match object_type {
        1 => "Main",
        2 => "LC",
        3 => "SSR",
        4 => "LTP",
        5 => "HE-AAC",
        29 => "HE-AACv2",
        _ => "unknown",
    }
}

fn aac_channel_layout(channels: u16) -> &'static str {
    match channels {
        1 => "mono",
        2 => "stereo",
        3 => "2.1",
        4 => "4.0",
        5 => "5.0",
        6 => "5.1",
        7 => "6.1",
        8 => "7.1",
        _ => "unknown",
    }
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
