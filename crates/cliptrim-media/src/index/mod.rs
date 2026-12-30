//! パケット索引（C# `ClipTrim.Media.Index`）。

pub mod csv_reader;
pub mod ffprobe_indexer;
pub mod json_reader;
pub mod packet;

pub use csv_reader::PacketCsvStreamReader;
pub use ffprobe_indexer::FfprobePacketIndexer;
pub use json_reader::PacketJsonStreamReader;
pub use packet::{PacketDraft, PacketIndexFormat};

pub use crate::inspection::PacketIndexBuildResult;

use crate::error::MediaResult;
use cliptrim_core::{IndexProgress, PacketIndex, PacketIndexBuildOutcome};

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

impl PacketIndexer for FfprobePacketIndexer {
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

impl ValidatedPacketIndexer for FfprobePacketIndexer {}
