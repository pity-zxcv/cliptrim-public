//! 入力 probe（C# `ClipTrim.Media.Probe`）。

pub use crate::inspection::document;
pub use crate::inspection::eligibility;
pub mod ffprobe;
pub use crate::runtime::fingerprint;

pub use document::{
    FfprobeDocument, FfprobeFormatInfo, FfprobeStreamInfo, parse_rational, parse_time_base,
    read_i64, read_string,
};
pub use ffprobe::FfprobeProbe;

pub use crate::inspection::{ProbeOutcome, new_probe_outcome};
use cliptrim_core::ProbeResult;

use crate::error::MediaResult;

/// 入力の基本解析（C# `IMediaProbe`）。
pub trait MediaProbe {
    /// 解析結果を返す。
    fn probe(&self, path: &str) -> MediaResult<ProbeResult>;

    /// 生の文書（ffprobe 相当の構造）も返す。索引構築・適格性の詳細に使う。
    fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome>;
}

impl MediaProbe for FfprobeProbe {
    fn probe(&self, path: &str) -> MediaResult<ProbeResult> {
        Ok(self.probe_document(path)?.result)
    }

    fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome> {
        self.probe_document(path)
    }
}
