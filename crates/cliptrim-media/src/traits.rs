//! メディア読み取り側のサービス契約
//! （C# `IMediaProbe` / `IPacketIndexer` / `IValidatedPacketIndexer` /
//! `IRecordingFolderService` に対応）。
//!
//! ffprobe 経路と shiguredo_mp4 ネイティブ経路の2実装がこの trait を満たす。
//! 差分試験では同じ trait を通して両者を比較する。

use crate::error::MediaResult;
pub use crate::index::{PacketIndexer, ValidatedPacketIndexer};
pub use crate::probe::MediaProbe;
use cliptrim_core::RecordingListItem;

/// 同フォルダーの録画一覧（C# `IRecordingFolderService`）。
pub trait RecordingFolder {
    fn list(&self, current_path: &str) -> MediaResult<Vec<RecordingListItem>>;
}

// ---- 既定実装への接続 ----

impl RecordingFolder for crate::library::RecordingFolderService {
    fn list(&self, current_path: &str) -> MediaResult<Vec<RecordingListItem>> {
        self.list(current_path)
    }
}
