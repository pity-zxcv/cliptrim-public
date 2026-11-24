//! ストリーム仕様（C# `ClipTrim.Core.Streams`）。
//! 保存時に codec config・色・geometry・音声設定を維持する対象。
//!
//! serde は camelCase（C# CLI の probe/index 出力と同じ規約）。
//! 列挙は名前で保存（`StreamKind.Video` → `"Video"`、C# `ToString()` と同じ）。

use serde::{Deserialize, Serialize};

use crate::serde_util::i64_as_string_opt;
use crate::time::TimeBase;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StreamKind {
    Video = 0,
    Audio = 1,
    Other = 2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoStreamInfo {
    pub width: i32,
    pub height: i32,
    pub coded_width: i32,
    pub coded_height: i32,
    pub pixel_format: String,
    pub profile: String,
    pub level: Option<i32>,
    pub color_range: String,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    pub sample_aspect_ratio: String,
    pub display_aspect_ratio: String,
    pub has_b_frames: bool,
    pub average_frame_rate: String,
    pub extradata_size: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamInfo {
    pub sample_rate: i32,
    pub channels: i32,
    pub channel_layout: String,
    pub profile: String,
    pub initial_padding: Option<i32>,
}

/// 元のトラック仕様。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamDescriptor {
    pub index: i32,
    pub kind: StreamKind,
    pub codec_name: String,
    pub codec_tag: String,
    pub time_base: TimeBase,
    #[serde(
        with = "i64_as_string_opt",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub duration_ticks: Option<i64>,
    pub codec_config_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoStreamInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioStreamInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_name: Option<String>,
    pub is_default: bool,
}

impl StreamDescriptor {
    pub fn is_video(&self) -> bool {
        self.kind == StreamKind::Video
    }

    pub fn is_audio(&self) -> bool {
        self.kind == StreamKind::Audio
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_kind_serializes_as_name() {
        assert_eq!(
            serde_json::to_string(&StreamKind::Video).unwrap(),
            "\"Video\""
        );
        let kind: StreamKind = serde_json::from_str("\"Audio\"").unwrap();
        assert_eq!(kind, StreamKind::Audio);
    }
}
