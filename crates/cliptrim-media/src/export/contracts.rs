//! 保存側が外部に求める口（C# `ExportContracts.cs` の移植）。
//! 実装は ClipTrim.Storage 側の `ExportTransactionFactory` / `OutputReceiptStore` が
//! 担い、呼び出し側（cli / backend）が組み立てて渡す。

use uuid::Uuid;

use cliptrim_core::OutputReceipt;

use crate::win32::Win32FileIdentity;

/// 保存結果のエラーコード。成功と失敗・キャンセルを区別する（design §8）。
pub mod error_codes {
    pub const CANCELLED: &str = "cancelled";
    pub const SOURCE_CHANGED: &str = "source-changed";
    pub const FFMPEG_FAILED: &str = "ffmpeg-failed";
    pub const VERIFICATION_FAILED: &str = "verification-failed";
    pub const IO_ERROR: &str = "io-error";
    pub const NOT_STARTED: &str = "not-started";
}

/// AAC の直前 access unit を物理保持したか（technical-spec §7-2）。
/// 保持は「可能なら」の要求なので、2 入力で作れない・検証で不合格の場合は
/// 単一入力へ戻す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPrimingRoute {
    /// 計画が先行パケットを要求していない。
    NotRequested = 0,
    /// 音声のみの複製と 2 入力で、先行パケットを物理保持して保存した。
    PrimingUsed = 1,
    /// 2 入力では作れない・検証で不合格だったため、単一入力経路で保存した。
    FallbackSingleInput = 2,
}

impl AudioPrimingRoute {
    /// `ExportClipResult::audio_priming_mode` に書く文字列。
    pub fn mode_text(self) -> &'static str {
        match self {
            Self::PrimingUsed => "used",
            Self::FallbackSingleInput => "fallback-single-input",
            Self::NotRequested => "not-requested",
        }
    }
}

/// commit が確定した出力（C# `CommittedOutput`）。ファイル実体も返し、
/// receipt の file id と対応させる。
#[derive(Debug, Clone)]
pub struct CommittedOutput {
    pub path: String,
    pub file_name: String,
    pub identity: Win32FileIdentity,
}

/// 1クリップ分の保存トランザクション。partial は排他的に作り、成功時だけ
/// 上書きなし rename する。失敗・キャンセル時に成功扱いへ遷移させない。
///
/// `Drop` は abort 未呼出でも partial を残さない実装を期待する
/// （C# `IAsyncDisposable` 相当）。
/// commit 時に receipt を書くためのコールバック型
/// （cliptrim-storage の `PersistRecord` と同じ形）。
pub type PersistRecord<'a> = &'a mut dyn FnMut(&CommittedOutput) -> std::io::Result<()>;

pub trait ExportTransaction: Send {
    fn partial_path(&self) -> &str;

    fn desired_file_name(&self) -> &str;

    /// 正式名への rename の前に記録（receipt）を残してから rename する。
    /// rename と記録の間でプロセスが落ちても「出力があるのに記録が無い」
    /// 状態にならない（technical-spec §8.6）。
    ///
    /// `persist_record` は正式名とファイル実体を受け取って記録を残す処理。
    /// `None` なら記録しない。正式名が衝突して変わるたびに呼び直される。
    fn commit(
        &mut self,
        persist_record: Option<PersistRecord<'_>>,
    ) -> std::io::Result<CommittedOutput>;

    /// 未完成の partial を削除する。既に commit 済みなら何もしない。
    fn abort(&mut self) -> std::io::Result<()>;
}

/// 一時ファイルの作成と正式名への commit を管理する
/// （technical-spec §8.4〜§8.6。実装は ClipTrim.Storage）。
pub trait ExportTransactionFactory: Send + Sync {
    fn begin(
        &self,
        output_directory: &str,
        plan_id: &str,
        range_id: Uuid,
        desired_file_name: &str,
    ) -> std::io::Result<Box<dyn ExportTransaction>>;
}

/// 保存・検証の記録を永続化する（technical-spec §8.6。実装は ClipTrim.Storage）。
pub trait OutputReceiptSink: Send + Sync {
    fn save(&self, receipt: &OutputReceipt) -> std::io::Result<()>;
}
