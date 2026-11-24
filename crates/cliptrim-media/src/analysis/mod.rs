//! 音声特徴・基礎信号（C# `ClipTrim.Media.Analysis`）。
//!
//! - [`audio_frame`]: 16 kHz モノラル PCM → フレーム特徴の純粋計算。
//! - [`signals`]: `PacketIndex` + 音声特徴 → `BaseSignals`。
//! - [`aac`]: symphonia での AAC ネイティブ復号（ffmpeg 経路の代替）。
//! - [`ffmpeg_extractor`]（`tools-cli`）: ffmpeg 子プロセスで PCM を取る経路。

pub mod aac;
pub mod audio_frame;
#[cfg(feature = "tools-cli")]
mod ffmpeg_extractor;
mod signals;

pub use aac::{
    DecodedMono, SymphoniaAudioFeatureExtractor, decode_aac_to_mono, decode_to_s16_mono,
};
pub use audio_frame::{AudioFrameFeatures, analyze};
#[cfg(feature = "tools-cli")]
pub use ffmpeg_extractor::FfmpegAudioFeatureExtractor;
pub use signals::{
    AudioFeatureExtractor, AudioFrameSample, BaseSignalExtractor, TrackFeatures,
    build_audio_packet_bytes, build_audio_packet_only_signals, build_video_signals, create_grid,
    create_header,
};
