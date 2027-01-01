//! cliptrim-media: MP4 の読み取り側と再生・映像・解析
//! （C# `src/ClipTrim.Media` の Probe/Index/Tools/Win32/Cache/Library と
//! Playback/Imaging/Analysis/Internal に対応）。
//!
//! 2 つの読み取り経路を持つ:
//! - ffprobe.exe を外部プロセスとして使う経路（C# 版と同じ実装。差分試験の正解・
//!   フォールバック）。`probe::ffprobe` / `index::ffprobe`。
//! - shiguredo_mp4 によるネイティブ読み取り（`native`）。stss 不在・ctts v1 の負
//!   オフセット・複雑な elst・書き込み中ファイルでは fail-closed（エラーを返し、
//!   呼び出し側が ffprobe 経路へ退く）。
//!
//! サービス契約は `traits` モジュール（C# の IMediaProbe / IPacketIndexer /
//! IValidatedPacketIndexer / IRecordingFolderService に対応）。
//!
//! C# の非同期 API は同期 + 内部スレッドへ写す（tokio を入れない。
//! docs/rust-migration-research.md §9）。呼び出し側（app）はバックグラウンド
//! エグゼキュータから呼ぶ想定で、メソッドは要求期限まで最大でブロックする。
//! 子プロセスの起動・待機・中止・孤児防止は `process` に集約する。
//!
//! feature:
//! - `tools-cli`（既定）: ffmpeg/ffprobe/mpv を子プロセスで使う経路
//! - `rust-mux`: shiguredo_mp4 mux 経路（実験。差分試験で一致してから）
//! - `rust-hevc`: rust_h265 デコード（実験。境界単発のみ）

pub mod analysis;
pub mod cache;
pub mod export;
pub mod imaging;
pub mod index;
mod inspection;
pub mod library;
pub mod native;
pub mod probe;
pub mod traits;

#[cfg(feature = "tools-cli")]
pub mod playback;

mod fmt;

pub use cancel::CancelToken;
pub use error::{MediaError, MediaResult};
pub use tools::{MediaTool, MediaToolKind, MediaToolLocator, MediaToolSource};
pub use traits::{MediaProbe, PacketIndexer, RecordingFolder, ValidatedPacketIndexer};

pub mod error;
mod runtime;
pub use runtime::{cancel, datetime, process, tools, win32};

impl traits::PacketIndexer for native::indexer::NativePacketIndexer {
    fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(cliptrim_core::IndexProgress) + Sync)>,
    ) -> MediaResult<cliptrim_core::PacketIndex> {
        self.build(path, progress)
    }

    fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(cliptrim_core::IndexProgress) + Sync)>,
    ) -> MediaResult<index::PacketIndexBuildResult> {
        self.build_detailed(path, progress)
    }
}

impl traits::ValidatedPacketIndexer for native::indexer::NativePacketIndexer {}
