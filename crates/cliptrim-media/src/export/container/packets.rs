//! 検証用パケット一覧の読み取り（C# `ExportPackets.cs` の移植）。
//!
//! payload は file offset とサイズで特定する。compact 形式の行は
//! `packet|stream_index=0|pts=0|...` で、列名を持つため CSV のように
//! 列順の取り違えが起きない。想定外の行（キー欠落・数値でない・pos+size が
//! ファイル長を超える）では `None` を返し、呼び出し側は JSON 経路へ戻す。

use std::collections::HashMap;
use std::sync::Arc;

use crate::export::sample_table::Mp4SampleTrack;

/// ffprobe が返す圧縮パケット1件（検証用。C# `ExportPacket`）。
#[derive(Debug, Clone)]
pub struct ExportPacket {
    pub stream_index: i32,
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub position: i64,
    pub size: i32,
    pub flags: String,
    pub data_hash: Option<String>,
    /// MP4 の編集情報で「提示しない」とされた先頭サンプル数（ffprobe の skip_samples）。
    /// 音声の priming を物理保持した出力では、先頭パケットが丸ごと非提示になるため、
    /// 提示原点を `pts + skip_samples` で確認する。
    pub skip_samples: i32,
}

impl ExportPacket {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        stream_index: i32,
        pts: i64,
        dts: i64,
        duration: i64,
        position: i64,
        size: i32,
        flags: String,
        data_hash: Option<String>,
    ) -> Self {
        Self {
            stream_index,
            pts,
            dts,
            duration,
            position,
            size,
            flags,
            data_hash,
            skip_samples: 0,
        }
    }

    pub fn is_key(&self) -> bool {
        self.flags.contains('K')
    }

    pub fn end_pts(&self) -> i64 {
        self.pts + self.duration
    }

    /// ffprobe の data_hash（"SHA256:..." 形式）からハッシュ本体だけを返す。
    pub fn sha256(&self) -> Option<&str> {
        normalize_hash(self.data_hash.as_deref())
    }
}

pub fn normalize_hash(value: Option<&str>) -> Option<&str> {
    let value = value?;
    if value.is_empty() {
        return None;
    }
    match value.find(':') {
        Some(colon) => Some(&value[colon + 1..]),
        None => Some(value),
    }
}

/// ffprobe の compact 出力を読み取る（検証の高速経路）。
/// 想定外なら `None`（呼び出し側は JSON 経路へ戻る）。
pub fn try_parse_packets_compact(text: &str, file_length: i64) -> Option<Vec<ExportPacket>> {
    let mut packets = Vec::with_capacity(64 * 1024);
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let rest = line.strip_prefix("packet|")?;

        let mut stream_index: i64 = -1;
        let mut pts: i64 = 0;
        let mut dts: i64 = 0;
        let mut duration: i64 = 0;
        let mut size: i64 = -1;
        let mut position: i64 = -1;
        let mut skip_samples: i32 = 0;
        let mut flags = "";
        let mut found = 0;

        for segment in rest.split('|') {
            if segment.is_empty() {
                continue;
            }
            let equals = segment.find('=')?;
            if equals == 0 {
                return None;
            }
            let key = &segment[..equals];
            let value = &segment[equals + 1..];
            match key {
                "stream_index" => {
                    stream_index = value.parse().ok()?;
                    found += 1;
                }
                "pts" => {
                    pts = value.parse().ok()?;
                    found += 1;
                }
                "dts" => {
                    dts = value.parse().ok()?;
                    found += 1;
                }
                "duration" => {
                    duration = value.parse().ok()?;
                    found += 1;
                }
                "size" => {
                    size = value.parse().ok()?;
                    found += 1;
                }
                "pos" => {
                    position = value.parse().ok()?;
                    found += 1;
                }
                "flags" => {
                    flags = value;
                    found += 1;
                }
                _ => {
                    // side data（編集情報による非提示サンプル数）。読めなくても致命的ではない。
                    if (key.ends_with(":skip_samples") || key == "skip_samples")
                        && let Ok(parsed) = value.parse::<i64>()
                        && parsed > 0
                        && parsed <= i64::from(i32::MAX)
                    {
                        skip_samples = parsed as i32;
                    }
                }
            }
        }

        if found != 7 {
            return None;
        }
        if stream_index < 0 || size <= 0 || position < 0 || position + size > file_length {
            return None;
        }
        if !looks_like_flags(flags) {
            return None;
        }
        let mut packet = ExportPacket::new(
            i32::try_from(stream_index).ok()?,
            pts,
            dts,
            duration,
            position,
            i32::try_from(size).ok()?,
            flags.to_string(),
            None,
        );
        packet.skip_samples = skip_samples;
        packets.push(packet);
    }

    Some(packets)
}

/// ffprobe の flags は K/D/A/_ の短い並び（例 K__）。別物なら compact 経路をあきらめる。
fn looks_like_flags(flags: &str) -> bool {
    if flags.is_empty() || flags.len() > 4 {
        return false;
    }
    flags.chars().all(|c| matches!(c, 'K' | 'D' | 'A' | '_'))
}

/// ffprobe のパケット JSON を読み取る。検証では data_hash 付きで読む。
pub fn parse_packets(json: &str) -> Vec<ExportPacket> {
    let document: serde_json::Value = match serde_json::from_str(json) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let mut packets = Vec::with_capacity(64 * 1024);
    let Some(array) = document.get("packets").and_then(|v| v.as_array()) else {
        return packets;
    };
    for element in array {
        let mut packet = ExportPacket::new(
            read_i64(element, "stream_index") as i32,
            read_i64(element, "pts"),
            read_i64(element, "dts"),
            read_i64(element, "duration"),
            read_i64(element, "pos"),
            read_i64(element, "size") as i32,
            read_string(element, "flags"),
            read_string_option(element, "data_hash"),
        );
        // ffprobe の JSON では AAC priming の skip_samples が
        // `side_data_list[].skip_samples` に入る（compact 側と同じ意味）。
        let mut skip_samples = read_i64(element, "skip_samples");
        if skip_samples <= 0
            && let Some(side_data) = element.get("side_data_list").and_then(|v| v.as_array())
        {
            for data in side_data {
                let value = read_i64(data, "skip_samples");
                if value > 0 {
                    skip_samples = value;
                    break;
                }
            }
        }
        if skip_samples > 0 && skip_samples <= i64::from(i32::MAX) {
            packet.skip_samples = skip_samples as i32;
        }
        packets.push(packet);
    }
    packets
}

fn read_i64(element: &serde_json::Value, name: &str) -> i64 {
    let Some(value) = element.get(name) else {
        return 0;
    };
    match value {
        serde_json::Value::Number(number) => number.as_i64().unwrap_or(0),
        serde_json::Value::String(text) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

fn read_string(element: &serde_json::Value, name: &str) -> String {
    element
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn read_string_option(element: &serde_json::Value, name: &str) -> Option<String> {
    let value = element.get(name).and_then(|v| v.as_str())?;
    Some(value.to_string())
}

/// 元動画のパケット列（stream 毎。C# `SourcePacketTable`）。ordinal は ffprobe の読み出し順。
///
/// moov のサンプル表から読む場合は、パケット列を実体化せず必要になった時点で
/// サンプル表から組み立てる（長尺録画での二重メモリを避ける）。
#[derive(Debug, Default)]
pub struct SourcePacketTable {
    tracks: HashMap<i32, Vec<ExportPacket>>,
    sample_tracks: Option<HashMap<i32, Arc<Mp4SampleTrack>>>,
}

impl SourcePacketTable {
    pub fn from_packets(packets: impl IntoIterator<Item = ExportPacket>) -> Self {
        let mut grouped: HashMap<i32, Vec<ExportPacket>> = HashMap::new();
        for packet in packets {
            grouped.entry(packet.stream_index).or_default().push(packet);
        }
        Self {
            tracks: grouped,
            sample_tracks: None,
        }
    }

    /// moov のサンプル表を直接引く（パケット列を作らない）。
    pub fn from_sample_tracks(sample_tracks: HashMap<i32, Arc<Mp4SampleTrack>>) -> Self {
        Self {
            tracks: HashMap::new(),
            sample_tracks: Some(sample_tracks),
        }
    }

    pub fn try_get(&self, stream_index: i32, ordinal: i32) -> Option<ExportPacket> {
        if let Some(sample_tracks) = &self.sample_tracks {
            let track = sample_tracks.get(&stream_index)?;
            if ordinal < 0 || ordinal >= track.sample_count() as i32 {
                return None;
            }
            let sample = track.sample_at(ordinal as usize);
            return Some(ExportPacket::new(
                stream_index,
                sample.pts,
                sample.dts,
                i64::from(sample.duration),
                sample.position,
                sample.size,
                if sample.is_key { "K__" } else { "___" }.to_string(),
                None,
            ));
        }

        let list = self.tracks.get(&stream_index)?;
        if ordinal < 0 || ordinal >= list.len() as i32 {
            return None;
        }
        Some(list[ordinal as usize].clone())
    }
}
