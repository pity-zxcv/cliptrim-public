//! サムネイル・波形（C# `ClipTrim.Media.Imaging`）。
//!
//! - [`decode`][]: 一括生成の復号方式（`ThumbnailDecodeMode`）。
//! - [`peaks`]: s16le PCM → バケットごとのピーク（純粋計算）。
//! - [`thumbnail`]（`tools-cli`）: ffmpeg での BGRA サムネイル（1 枚・バッチ・キャッシュ）。
//! - [`waveform`]（`tools-cli`）: ffmpeg での波形。
//! - [`waveform_native`]: symphonia での波形（ffmpeg 経路の代替）。

pub mod decode;
pub mod peaks;
#[cfg(feature = "tools-cli")]
mod thumbnail;
#[cfg(feature = "tools-cli")]
mod waveform;
mod waveform_native;

pub use decode::ThumbnailDecodeMode;
pub use peaks::build_peaks;
#[cfg(feature = "tools-cli")]
pub use thumbnail::{
    FfmpegThumbnailService, ProgressSink, ShowInfoFirst, ShowInfoFrame, ThumbnailDetails,
    parse_show_info, parse_show_info_frames,
};
#[cfg(feature = "tools-cli")]
pub use waveform::FfmpegWaveformService;
pub use waveform_native::SymphoniaWaveformService;

#[cfg(test)]
mod keyframe_bench;

#[cfg(all(test, windows))]
mod mf_spike;

#[cfg(all(test, windows))]
mod mf_enum_probe;

#[cfg(all(test, windows))]
mod mft_spike;
