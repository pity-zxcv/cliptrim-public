//! メディア読み取り側のサービス契約
//! （C# `IMediaProbe` / `IPacketIndexer` / `IValidatedPacketIndexer` /
//! `IRecordingFolderService` に対応）。
//!
//! ffprobe 経路と shiguredo_mp4 ネイティブ経路の2実装がこの trait を満たす。
//! 差分試験では同じ trait を通して両者を比較する。

use cliptrim_core::{
    IndexProgress, PacketIndex, PacketIndexBuildOutcome, ProbeResult, RecordingListItem,
};

use crate::error::MediaResult;
use crate::index::PacketIndexBuildResult;
use crate::probe::ProbeOutcome;

/// 入力の基本解析（C# `IMediaProbe`）。
pub trait MediaProbe {
    /// 解析結果を返す。
    fn probe(&self, path: &str) -> MediaResult<ProbeResult>;

    /// 生の文書（ffprobe 相当の構造）も返す。索引構築・適格性の詳細に使う。
    fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome>;
}

/// パケット索引の構築（C# `IPacketIndexer`）。
pub trait PacketIndexer {
    /// 索引だけを返す。
    fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndex>;

    /// 索引と、判定に使った事実を返す（C# `BuildDetailedAsync`）。
    fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndexBuildResult>;
}

/// 適格性まで含めた索引構築（C# `IValidatedPacketIndexer`）。
pub trait ValidatedPacketIndexer: PacketIndexer {
    fn build_validated(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndexBuildOutcome> {
        let result = self.build_detailed(path, progress)?;
        let eligibility = result.eligibility();
        Ok(PacketIndexBuildOutcome {
            index: result.index,
            eligibility,
        })
    }
}

/// 同フォルダーの録画一覧（C# `IRecordingFolderService`）。
pub trait RecordingFolder {
    fn list(&self, current_path: &str) -> MediaResult<Vec<RecordingListItem>>;
}

// ---- 既定実装への接続 ----

impl MediaProbe for crate::probe::ffprobe::FfprobeProbe {
    fn probe(&self, path: &str) -> MediaResult<ProbeResult> {
        Ok(self.probe_document(path)?.result)
    }

    fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome> {
        self.probe_document(path)
    }
}

impl PacketIndexer for crate::index::ffprobe_indexer::FfprobePacketIndexer {
    fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndex> {
        self.build(path, progress)
    }

    fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndexBuildResult> {
        self.build_detailed(path, progress)
    }
}

impl ValidatedPacketIndexer for crate::index::ffprobe_indexer::FfprobePacketIndexer {}

impl MediaProbe for crate::native::probe::NativeProbe {
    fn probe(&self, path: &str) -> MediaResult<ProbeResult> {
        Ok(self.probe_document(path)?.result)
    }

    fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome> {
        self.probe_document(path)
    }
}

impl PacketIndexer for crate::native::indexer::NativePacketIndexer {
    fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndex> {
        self.build(path, progress)
    }

    fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndexBuildResult> {
        self.build_detailed(path, progress)
    }
}

impl ValidatedPacketIndexer for crate::native::indexer::NativePacketIndexer {}

impl RecordingFolder for crate::library::RecordingFolderService {
    fn list(&self, current_path: &str) -> MediaResult<Vec<RecordingListItem>> {
        self.list(current_path)
    }
}
