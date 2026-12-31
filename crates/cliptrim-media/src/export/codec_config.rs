//! MP4 の stsd を読み、映像の hvcC / avcC・音声の esds（AudioSpecificConfig）の
//! 実バイト列を取り出す（C# `Mp4CodecConfigReader.cs` の移植）。
//!
//! ffprobe は extradata のバイト列を返さないため、codec config の維持を
//! 最終確認するにはコンテナーを直接読む必要がある（technical-spec §6）。
//! 読み取り専用で、元動画も出力も変更しない。
//!
//! moov のデコードは R3 の native（shiguredo_mp4）を使う。hvcC の比較バイトは
//! デコード済みボックスを再エンコードして取る（encode は元バイトを忠実に往復する
//! 前提。往復しない壊れた構造は比較で不一致になり fail-closed）。

use std::path::Path;

use shiguredo_mp4::boxes::SampleEntry;
use shiguredo_mp4::{BoxType, Encode};

use crate::native::mp4::{fourcc, handler_type, read_header};

/// MP4 のサンプルエントリーから読んだ codec config（C# `Mp4CodecConfig`）。
#[derive(Debug, Clone)]
pub struct Mp4CodecConfig {
    /// サンプルエントリーの形式（"hev1" / "mp4a" など）。
    pub format: String,
    /// 比較対象の実バイト。映像は hvcC / avcC の payload、音声は esds 内の
    /// AudioSpecificConfig（DecoderSpecificInfo の実バイト）。
    pub config_bytes: Vec<u8>,
    /// `config_bytes` の長さ。
    pub config_size: i32,
    /// トラックの handler 種別（"vide" / "soun" / "hint" など）。
    pub handler_type: String,
    /// 同じ handler 種別の中でのトラックの並び番号。
    /// 照合を添字ではなくトラックで対応させるために使う。
    pub track_ordinal: i32,
    /// 実バイトを取り出せたか。false のまま照合すると「空 vs 空」で必ず一致するため、
    /// 検証側では不一致として扱う（取り出せなかったことを隠さない）。
    pub parsed: bool,
}

/// MP4 のトラック種類ごとの codec config スナップショット（C# `Mp4CodecConfigSnapshot`）。
#[derive(Debug, Clone)]
pub struct Mp4CodecConfigSnapshot {
    pub videos: Vec<Mp4CodecConfig>,
    pub audios: Vec<Mp4CodecConfig>,
}

const VIDEO_FORMATS: &[&str] = &["hvc1", "hev1", "hvc2", "hev2", "avc1"];

/// SampleEntry の固定部（reserved 6 バイト + data_reference_index 2 バイト）。
const SAMPLE_ENTRY_FIXED_BYTES: usize = 8;

/// VisualSampleEntry の固定部（子ボックスの前）。
const VISUAL_SAMPLE_ENTRY_FIXED_BYTES: usize = 70;

/// MP4 の stsd を読む。ファイル自体が開けない場合のみ `None`
/// （構造が読めない場合は空のスナップショット。C# と同じ）。
pub fn try_read(path: &str) -> Option<Mp4CodecConfigSnapshot> {
    // C# は FileStream 構築・読み取りの失敗（IO / Unauthorized）だけを null にする。
    if std::fs::metadata(path).is_err() {
        return None;
    }
    let mut snapshot = Mp4CodecConfigSnapshot {
        videos: Vec::new(),
        audios: Vec::new(),
    };
    let Ok(header) = read_header(Path::new(path)) else {
        // moov を読めない → 空のスナップショット（C# の ScanBoxes 未到達と同等）。
        return Some(snapshot);
    };

    for trak in &header.moov.trak_boxes {
        let handler = fourcc(handler_type(trak));
        for entry in &trak.mdia_box.minf_box.stbl_box.stsd_box.entries {
            let (format, config) = entry_config(entry);
            match format.as_str() {
                f if VIDEO_FORMATS.contains(&f) => {
                    let parsed = config.is_some();
                    let bytes = config.unwrap_or_default();
                    snapshot.videos.push(Mp4CodecConfig {
                        format: f.to_string(),
                        config_size: bytes.len() as i32,
                        config_bytes: bytes,
                        handler_type: handler.clone(),
                        track_ordinal: snapshot.videos.len() as i32,
                        parsed,
                    });
                }
                "mp4a" => {
                    let parsed = config.is_some();
                    let bytes = config.unwrap_or_default();
                    snapshot.audios.push(Mp4CodecConfig {
                        format,
                        config_size: bytes.len() as i32,
                        config_bytes: bytes,
                        handler_type: handler.clone(),
                        track_ordinal: snapshot.audios.len() as i32,
                        parsed,
                    });
                }
                _ if handler == "vide" => {
                    // 未対応の映像（hvc* 以外）。所属だけ記録する。
                    snapshot.videos.push(Mp4CodecConfig {
                        format,
                        config_bytes: Vec::new(),
                        config_size: 0,
                        handler_type: handler.clone(),
                        track_ordinal: snapshot.videos.len() as i32,
                        parsed: true,
                    });
                }
                _ if handler == "soun" => {
                    // 未対応の音声（mp4a 以外）。
                    snapshot.audios.push(Mp4CodecConfig {
                        format,
                        config_bytes: Vec::new(),
                        config_size: 0,
                        handler_type: handler.clone(),
                        track_ordinal: snapshot.audios.len() as i32,
                        parsed: true,
                    });
                }
                _ => {}
            }
        }
    }

    Some(snapshot)
}

/// エントリーの形式名と、取り出せた codec config バイト（無ければ None）。
fn entry_config(entry: &SampleEntry) -> (String, Option<Vec<u8>>) {
    match entry {
        SampleEntry::Hev1(box_) => ("hev1".to_string(), encode_payload(&box_.hvcc_box)),
        SampleEntry::Hvc1(box_) => ("hvc1".to_string(), encode_payload(&box_.hvcc_box)),
        SampleEntry::Mp4a(box_) => (
            "mp4a".to_string(),
            box_.esds_box
                .es
                .dec_config_descr
                .dec_specific_info
                .as_ref()
                .map(|info| info.payload.clone()),
        ),
        SampleEntry::Avc1(b) => ("avc1".to_string(), encode_payload(&b.avcc_box)),
        SampleEntry::Vp08(_) => ("vp08".to_string(), None),
        SampleEntry::Vp09(_) => ("vp09".to_string(), None),
        SampleEntry::Av01(_) => ("av01".to_string(), None),
        SampleEntry::Opus(_) => ("Opus".to_string(), None),
        SampleEntry::Flac(_) => ("fLaC".to_string(), None),
        SampleEntry::Stpp(_) => ("stpp".to_string(), None),
        SampleEntry::Wvtt(_) => ("wvtt".to_string(), None),
        SampleEntry::Tx3g(_) => ("tx3g".to_string(), None),
        SampleEntry::Unknown(unknown) => {
            let format = match unknown.box_type {
                BoxType::Normal(bytes) => fourcc(bytes),
                _ => "????".to_string(),
            };
            // hvc2/hev2 は未対応のエントリーになる。payload の子ボックスから
            // hvcC を探す（VisualSampleEntry の固定部の後）。
            let config = if VIDEO_FORMATS.contains(&format.as_str()) {
                read_child_config(
                    &unknown.payload,
                    SAMPLE_ENTRY_FIXED_BYTES + VISUAL_SAMPLE_ENTRY_FIXED_BYTES,
                    b"hvcC",
                )
            } else {
                None
            };
            (format, config)
        }
    }
}

/// ボックスをエンコードして 8 バイトのヘッダーを除いた payload を返す。
fn encode_payload<T: Encode>(box_: &T) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; 64 * 1024];
    let written = box_.encode(&mut buffer).ok()?;
    if written < 8 || written > buffer.len() {
        return None;
    }
    Some(buffer[8..written].to_vec())
}

/// エントリーの payload 内で子ボックスを探す（C# `ReadChildConfig`）。
/// `start` から `{size u32}{type 4}{payload}` の並びを読む。
fn read_child_config(payload: &[u8], start: usize, wanted: &[u8; 4]) -> Option<Vec<u8>> {
    let mut position = start;
    while position + 8 <= payload.len() {
        let size = u32::from_be_bytes(payload[position..position + 4].try_into().ok()?) as usize;
        if size < 8 {
            return None;
        }
        let box_end = (position + size).min(payload.len());
        if &payload[position + 4..position + 8] == wanted {
            return Some(payload[position + 8..box_end].to_vec());
        }
        position = box_end;
    }
    None
}
