//! probe / 索引構築の共通口。ネイティブ（shiguredo_mp4）を先に試し、
//! 扱えない入力だけ ffprobe 経路へ戻す。ffprobe 実行ファイルが無い
//! 環境ではネイティブのエラーがそのまま返る。

use cliptrim_core::PacketIndex;
use cliptrim_media::MediaToolLocator;
use cliptrim_media::index::PacketIndexBuildResult;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::native::{NativePacketIndexer, NativeProbe};
use cliptrim_media::probe::ProbeOutcome;
use cliptrim_media::probe::ffprobe::FfprobeProbe;

/// 索引を構築する（ネイティブ優先・ffprobe フォールバック）。
pub fn build_index_detailed(path: &str) -> Result<PacketIndexBuildResult, String> {
    match NativePacketIndexer::new().build_detailed(path, None) {
        Ok(result) => Ok(result),
        Err(native) => {
            let ffprobe = FfprobePacketIndexer::new(
                Some(FfprobeProbe::new(Some(MediaToolLocator::create_default()))),
                None,
            );
            match ffprobe.build_detailed(path, None) {
                Ok(result) => Ok(result),
                Err(ffprobe_error) => Err(format!("{native} / {ffprobe_error}")),
            }
        }
    }
}

/// 文書を解析する。probe CLI は C# 版との差分試験の対象なので ffprobe
/// 経路を優先し、ffprobe 実行ファイルが無い環境ではネイティブへ落ちる
/// （情報フィールドの値が ffprobe と異なる場合がある）。
pub fn probe_document(path: &str) -> Result<ProbeOutcome, String> {
    let ffprobe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    match ffprobe.probe_document(path) {
        Ok(outcome) => Ok(outcome),
        Err(ffprobe_error) => match NativeProbe::new().probe_document(path) {
            Ok(outcome) => Ok(outcome),
            Err(native) => Err(format!("{ffprobe_error} / {native}")),
        },
    }
}

/// 索引を構築する（`build` 相当・ネイティブ優先）。
pub fn build_index(path: &str) -> Result<PacketIndex, String> {
    Ok(build_index_detailed(path)?.index)
}
