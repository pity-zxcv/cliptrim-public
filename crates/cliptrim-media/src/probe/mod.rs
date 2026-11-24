//! 入力 probe（C# `ClipTrim.Media.Probe`）。

pub mod document;
pub mod eligibility;
pub mod ffprobe;
pub mod fingerprint;

pub use document::{
    FfprobeDocument, FfprobeFormatInfo, FfprobeStreamInfo, parse_rational, parse_time_base,
    read_i64, read_string,
};
pub use ffprobe::FfprobeProbe;

use cliptrim_core::ProbeResult;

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
