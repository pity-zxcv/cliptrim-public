//! shiguredo_mp4 によるネイティブ読み取り。
//!
//! ffprobe 経路（`crate::probe::ffprobe` / `crate::index::ffprobe_indexer`）と同じ
//! `MediaProbe` / `PacketIndexer` 契約を満たす別実装。外部プロセスを起動せず
//! MP4 のボックス構造からストリーム情報とパケット索引を作る。
//!
//! fail-closed: 次の入力では「ネイティブでは扱えない」エラーを返し、呼び出し側が
//! ffprobe 経路へ退く前提とする（黙って近似値を作らない）。
//! - `elst`（edit list）を含む入力 … 合成 PTS の再現が複雑なため
//! - `ctts` v1 の負のオフセット … 負の合成オフセットの解釈を検証していないため
//! - 映像の `stss`（同期サンプル表）が無い … 境界を決められないため
//! - moov が読めない・サンプル位置がファイル末尾を超える（書き込み中・切り詰め）

pub mod indexer;
pub mod mp4;
pub mod probe;

pub use indexer::NativePacketIndexer;
pub use probe::NativeProbe;

/// ネイティブ経路が「扱えない」入力を表すエラーを作る。
/// 呼び出し側はこれを ffprobe 経路へのフォールバックの合図として使える。
pub fn fail_closed(reason: impl Into<String>) -> crate::error::MediaError {
    crate::error::MediaError::input(format!("ネイティブ解析では扱えません（{}）", reason.into()))
}

impl crate::traits::MediaProbe for crate::native::probe::NativeProbe {
    fn probe(&self, path: &str) -> crate::error::MediaResult<cliptrim_core::ProbeResult> {
        Ok(self.probe_document(path)?.result)
    }

    fn probe_document(&self, path: &str) -> crate::error::MediaResult<crate::probe::ProbeOutcome> {
        self.probe_document(path)
    }
}

impl crate::traits::PacketIndexer for crate::native::indexer::NativePacketIndexer {
    fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(cliptrim_core::IndexProgress) + Sync)>,
    ) -> crate::error::MediaResult<cliptrim_core::PacketIndex> {
        self.build(path, progress)
    }

    fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(cliptrim_core::IndexProgress) + Sync)>,
    ) -> crate::error::MediaResult<crate::index::PacketIndexBuildResult> {
        self.build_detailed(path, progress)
    }
}

impl crate::traits::ValidatedPacketIndexer for crate::native::indexer::NativePacketIndexer {}
