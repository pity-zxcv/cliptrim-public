//! cliptrim-media: MP4 の読み取り側（C# `src/ClipTrim.Media` の Probe/Index/Tools/
//! Win32/Cache/Library に対応）。
//!
//! 2 つの経路を持つ:
//! - ffprobe.exe を外部プロセスとして使う経路（C# 版と同じ実装。差分試験の正解・
//!   フォールバック）。`probe::ffprobe` / `index::ffprobe`。
//! - shiguredo_mp4 によるネイティブ読み取り（`native`）。stss 不在・ctts v1 の負
//!   オフセット・複雑な elst・書き込み中ファイルでは fail-closed（エラーを返し、
//!   呼び出し側が ffprobe 経路へ退く）。
//!
//! サービス契約は `traits` モジュール（C# の IMediaProbe / IPacketIndexer /
//! IValidatedPacketIndexer / IRecordingFolderService に対応）。

pub mod cache;
pub mod datetime;
pub mod error;
pub mod index;
pub mod library;
pub mod native;
pub mod probe;
pub mod process;
pub mod tools;
pub mod traits;
pub mod win32;

pub use error::{MediaError, MediaResult};
pub use tools::{MediaTool, MediaToolKind, MediaToolLocator, MediaToolSource};
pub use traits::{MediaProbe, PacketIndexer, RecordingFolder, ValidatedPacketIndexer};
