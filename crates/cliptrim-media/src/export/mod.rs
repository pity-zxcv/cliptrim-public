//! 書き出し側（`src/ClipTrim.Media/Export` の移植）。
//!
//! ffmpeg.exe の `-c copy` による保存（`exporter`）、保存出力の検証
//! （`verifier`）、レシート・トランザクションとの連携（`contracts`）をまとめる。
//! 不変条件: 元動画を変更しない・出力は新しい一意の名前・検証は fail-closed。

pub mod codec_config;
pub mod contracts;
pub mod exporter;
pub mod ffprobe;
pub mod hevc_decode;
pub mod native_mux;
pub mod output_packets;
pub mod packets;
pub mod payload;
pub mod priming;
pub mod process;
pub mod sample_table;
pub mod strong_verification;
pub mod timings;
pub mod verifier;

pub use contracts::{
    AudioPrimingRoute, CommittedOutput, ExportTransaction, ExportTransactionFactory,
    OutputReceiptSink, error_codes,
};
pub use exporter::{FfmpegExportService, ProgressReporter, format_seconds, without_audio_priming};
pub use priming::{PrimingAudioRange, PrimingAudioSource, covers, length_seconds};
pub use strong_verification::StrongVerificationService;
pub use verifier::{MAX_DETAIL_LENGTH, OutputVerifier};
