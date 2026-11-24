//! パケット索引（C# `ClipTrim.Media.Index`）。

pub mod csv_reader;
pub mod ffprobe_indexer;
pub mod json_reader;
pub mod packet;

pub use csv_reader::PacketCsvStreamReader;
pub use ffprobe_indexer::FfprobePacketIndexer;
pub use json_reader::PacketJsonStreamReader;
pub use packet::{PacketDraft, PacketIndexFormat};

use std::time::Duration;

use cliptrim_core::{EligibilityResult, PacketIndex};

use crate::probe::ProbeOutcome;
use crate::probe::eligibility;

/// 索引構築の結果と、判定に使った事実（C# `PacketIndexBuildResult`）。
#[derive(Debug, Clone)]
pub struct PacketIndexBuildResult {
    pub index: PacketIndex,
    pub probe: ProbeOutcome,
    pub elapsed: Duration,
    pub packets_read: i32,
    pub packet_payload_bytes: i64,
    pub non_monotonic_dts_packets: i32,
    pub unknown_stream_packets: i32,
    pub first_video_packet_is_key: bool,
    pub head_frame_boundary_fallback: bool,
    pub diagnostics: Vec<String>,
    pub from_cache: bool,
    pub from_disk_cache: bool,
}

impl PacketIndexBuildResult {
    /// 索引から分かる事実を含めた総合的な適格性（C# `Eligibility` プロパティ）。
    pub fn eligibility(&self) -> EligibilityResult {
        eligibility::combine(&[
            self.probe.result.eligibility.clone(),
            eligibility::validate_index(&self.index, self.first_video_packet_is_key),
        ])
    }
}
