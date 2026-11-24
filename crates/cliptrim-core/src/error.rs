//! 共有のエラー型。core 内の失敗はこれに集約する。
//! media/storage/app 側の固有エラーは各 crate が持ち、これを包んでもよい。

use thiserror::Error;

/// core の失敗。境界判定・範囲編集・実体キーのどこからも投げうる。
#[derive(Debug, Error)]
pub enum ClipTrimError {
    /// time_base の分子・分母が正でない。
    #[error("time_base の分子・分母は正の値だけを受け付ける: {numerator}/{denominator}")]
    InvalidTimeBase { numerator: i64, denominator: i64 },

    /// rescale や tick 算術の桁あふれ。
    #[error("整数演算が範囲を越えました")]
    Overflow,

    /// time_base の変換で i64 の範囲を越えた。
    #[error("rescale overflow: {value} ({from}) -> ({to})")]
    RescaleOverflow {
        value: i64,
        from: String,
        to: String,
    },

    /// 文字列の解析に失敗した。
    #[error("{what}")]
    Parse { what: String },

    /// 索引に映像トラックが無い。
    #[error("index requires a video track")]
    MissingVideoTrack,

    /// 対象外の入力（適格性で Blocking）。
    #[error("対象外: {reason}")]
    Unsupported { reason: String },

    /// キャンセルされた。
    #[error("処理がキャンセルされました")]
    Cancelled,

    /// I/O。core 自身は I/O をしないが、呼び出し側の変換を揃えるため置く。
    #[error("I/O に失敗しました: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, ClipTrimError>;
