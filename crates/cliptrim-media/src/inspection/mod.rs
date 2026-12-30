pub mod document;
pub mod eligibility;

use cliptrim_core::ProbeResult;
use document::FfprobeDocument;

/// ffprobe の生データと、アプリが使う `ProbeResult` の組（C# `ProbeOutcome`）。
/// `raw_json` は ffprobe が返した JSON 文書そのもの（ディスクキャッシュ用）。
/// ネイティブ経路など手元で組み立てた文書では空。
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    pub result: ProbeResult,
    pub document: FfprobeDocument,
    pub raw_json: String,
}

pub fn new_probe_outcome(
    result: ProbeResult,
    document: FfprobeDocument,
    raw_json: String,
) -> ProbeOutcome {
    ProbeOutcome {
        result,
        document,
        raw_json,
    }
}
use std::time::Duration;

use cliptrim_core::{EligibilityResult, PacketIndex};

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
