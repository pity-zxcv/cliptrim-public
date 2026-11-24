//! cliptrim-media: MP4 読み取り（shiguredo_mp4）・パケット索引・適格性・
//! 無劣化書き出し（ffmpeg.exe `-c copy`）・検証・強検証・mpv IPC・
//! サムネイル・波形・音声特徴（symphonia）。
//!
//! R5 で実装したのは C# `ClipTrim.Media` の Playback（mpv IPC）・Imaging・Analysis・
//! Tools・Internal に相当する部分（docs/rust-rewrite-plan.md §5）。
//! 索引・probe・書き出し・検証は R3/R4 が別の作業で追加する。
//!
//! C# の非同期 API は同期 + 内部スレッドへ写す（tokio を入れない。
//! docs/rust-migration-research.md §9）。呼び出し側（app）はバックグラウンド
//! エグゼキュータから呼ぶ想定で、メソッドは要求期限まで最大でブロックする。
//!
//! feature:
//! - `tools-cli`（既定）: ffmpeg/ffprobe/mpv を子プロセスで使う経路
//! - `rust-mux`: shiguredo_mp4 mux 経路（実験。差分試験で一致してから）
//! - `rust-hevc`: rust_h265 デコード（実験。境界単発のみ）

pub mod analysis;
pub mod cancel;
pub mod error;
pub mod imaging;

#[cfg(feature = "tools-cli")]
pub mod internal;
#[cfg(feature = "tools-cli")]
pub mod playback;
#[cfg(feature = "tools-cli")]
pub mod tools;

mod fmt;

pub use cancel::CancelToken;
pub use error::{MediaError, MediaResult};
pub use tools::{MediaTool, MediaToolKind, MediaToolLocator, MediaToolSource};
