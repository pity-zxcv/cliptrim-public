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

#[cfg(feature = "tools-cli")]
impl BaseSignalExtractor {
    /// ffmpeg 既定実装で作る。
    #[cfg(feature = "tools-cli")]
    pub fn with_ffmpeg() -> Self {
        Self::new(
            std::sync::Arc::new(crate::analysis::FfmpegAudioFeatureExtractor::new()),
            true,
        )
    }

    /// ネイティブ（symphonia）実装で作る。ffmpeg 経路との数値差は
    /// 実素材で rms 中央値 0.005dB・p99 0.468dB と学習へ無影響の水準
    /// （audio_feature_parity_tests。docs/implementation-notes.md N5）。
    #[cfg(feature = "tools-cli")]
    pub fn with_native() -> Self {
        Self::new(
            std::sync::Arc::new(crate::analysis::SymphoniaAudioFeatureExtractor::new()),
            true,
        )
    }
}
