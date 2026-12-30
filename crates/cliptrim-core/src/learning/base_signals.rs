//! 録画 1 本分の基礎信号（C# `ClipTrim.Core.Learning.BaseSignals`、
//! docs/auto-cut-learning-plan.md §4.2）。
//!
//! 元動画は保存後に削除されるので、後から特徴を作り直せるように
//! 「加工前に近い信号」を残す。配列の添字はすべて `SegmentGrid` の
//! セグメント番号に揃える。

use crate::error::{ClipTrimError, Result};

use super::datetime::DateTimeOffset;
use super::grid::SegmentGrid;

/// 基礎信号記録の形式の版。`FEATURE_SCHEMA_VERSION` とは別（保存形式と特徴量定義の版）。
pub const SCHEMA_VERSION: i32 = 1;

/// 特徴量の定義の版。`FeatureBuilder` が作り方を変えたら上げる。
///
/// 2: キーフレーム比・最大フレーム比・無音率・帯域比・音声レートも録画内正規化へ
/// （生の比は録画ごとの水準が違いすぎて、別素材で確率が全域 0 に潰れた。実装メモ 0r）。
/// 3: 文脈 9 列（mean/max/delta）の列別正規化、無フレーム音声セグメントの -100 dBFS 扱い、
/// 定数信号ランクの 0.0 化（2026-12-30 学習モデル徹底監査）。
pub const FEATURE_SCHEMA_VERSION: i32 = 3;

/// 音声トラックの上限（計画書 §4.2 の「最大 4」）。
pub const MAXIMUM_AUDIO_TRACKS: usize = 4;

/// 録画 1 本分の基礎信号。
#[derive(Debug, Clone)]
pub struct BaseSignals {
    pub grid: SegmentGrid,
    pub header: BaseSignalHeader,
    pub video: BaseSignalVideo,
    /// 音声トラックごとの信号（最大 `MAXIMUM_AUDIO_TRACKS` 本。音声なしなら空）。
    pub audio: Vec<BaseSignalAudio>,
}

impl BaseSignals {
    /// この記録の形式（`FEATURE_SCHEMA_VERSION` とは別。保存形式と特徴量定義の版）。
    pub const SCHEMA_VERSION: i32 = self::SCHEMA_VERSION;

    /// 特徴量の定義の版（`self::FEATURE_SCHEMA_VERSION` と同じ。C# の静的プロパティと揃える）。
    pub const FEATURE_SCHEMA_VERSION: i32 = self::FEATURE_SCHEMA_VERSION;

    /// 音声トラックの上限（`self::MAXIMUM_AUDIO_TRACKS` と同じ）。
    pub const MAXIMUM_AUDIO_TRACKS: usize = self::MAXIMUM_AUDIO_TRACKS;

    /// セグメント数が `grid.count()` と一致しない信号は「壊れた記録」として拒否する
    /// （C# は ArgumentException。学習は fail-open なので呼び出し側は無視してよい）。
    pub fn new(
        grid: SegmentGrid,
        header: BaseSignalHeader,
        video: BaseSignalVideo,
        audio: Vec<BaseSignalAudio>,
    ) -> Result<Self> {
        if video.segment_count != grid.count() {
            return Err(ClipTrimError::Unsupported {
                reason: format!(
                    "映像信号のセグメント数 {} が区間数 {} と一致しません",
                    video.segment_count,
                    grid.count()
                ),
            });
        }
        for track in &audio {
            if track.segment_count != grid.count() {
                return Err(ClipTrimError::Unsupported {
                    reason: format!(
                        "音声信号のセグメント数 {} が区間数 {} と一致しません",
                        track.segment_count,
                        grid.count()
                    ),
                });
            }
        }

        Ok(Self {
            grid,
            header,
            video,
            audio,
        })
    }

    pub fn segment_count(&self) -> usize {
        self.grid.count()
    }

    /// 音声が 1 本も無い録画か。特徴量では全ゼロとして扱う。
    pub fn has_audio(&self) -> bool {
        !self.audio.is_empty()
    }
}

/// 録画レベルの情報（計画書 §4.2 の「境界」「メタ」）。
#[derive(Debug, Clone)]
pub struct BaseSignalHeader {
    /// 映像 time_base の分子。
    pub video_time_base_numerator: i32,
    /// 映像 time_base の分母。
    pub video_time_base_denominator: i32,
    /// 映像終端の PTS（排他）。
    pub video_end_pts: i64,
    /// 元動画のファイル名（プロファイル判定に使う）。
    pub file_name: String,
    /// 元動画のフォルダー（プロファイル判定に使う）。
    pub directory: String,
    /// 映像の幅。不明なら 0。
    pub width: i32,
    /// 映像の高さ。不明なら 0。
    pub height: i32,
    /// fps の分子。不明なら 0。
    pub frame_rate_numerator: i32,
    /// fps の分母。不明なら 0。
    pub frame_rate_denominator: i32,
    /// この信号を取った時刻。
    pub captured_at: DateTimeOffset,
}

impl BaseSignalHeader {
    /// 映像 time_base の 1 tick の秒（C# `PositionPrior.SecondsPerTick` / `FeatureBuilder.TickSeconds`）。
    pub fn seconds_per_tick(&self) -> f64 {
        let numerator = if self.video_time_base_numerator > 0 {
            self.video_time_base_numerator
        } else {
            1
        };
        let denominator = if self.video_time_base_denominator > 0 {
            self.video_time_base_denominator
        } else {
            1
        };
        f64::from(numerator) / f64::from(denominator)
    }
}

/// セグメントごとの映像パケット統計。
#[derive(Debug, Clone)]
pub struct BaseSignalVideo {
    /// セグメント数。
    pub segment_count: usize,
    /// セグメント内の合計バイト。
    pub total_bytes: Vec<i64>,
    /// セグメント内のキーフレームのバイト合計。
    pub key_frame_bytes: Vec<i64>,
    /// セグメント内の最大フレームバイト。
    pub max_frame_bytes: Vec<i32>,
    /// セグメント内のフレーム数。
    pub frame_count: Vec<i32>,
}

/// セグメントごとの音声パケット統計と、50 ms フレームの音声特徴（計画書 §4.2）。
#[derive(Debug, Clone)]
pub struct BaseSignalAudio {
    /// セグメント数。
    pub segment_count: usize,
    /// セグメント内の合計バイト。
    pub packet_bytes: Vec<i64>,
    /// 音声フレームの開始 PTS（映像 time_base へ換算済み）。
    pub frame_start_pts: Vec<i64>,
    /// 音声フレーム 1 個の長さ（映像 time_base）。
    pub frame_length_pts: i64,
    /// フレームごとの RMS（dBFS、-100〜0）。
    pub rms_db: Vec<f32>,
    /// フレームごとのピーク（0〜1）。
    pub peak: Vec<f32>,
    /// フレームごとのゼロ交差率（0〜1）。
    pub zero_crossing_rate: Vec<f32>,
    /// 帯域エネルギー（dBFS）。フレームごとに `BAND_COUNT` 本。
    /// 長さは `frame_start_pts.len() * BAND_COUNT`。
    pub band_energy_db: Vec<f32>,
    /// フレームごとのスペクトルフラックス（0〜1 目安）。
    pub spectral_flux: Vec<f32>,
}

impl BaseSignalAudio {
    /// 1 フレームあたりの帯域数（`band_energy_db` の係数。150 / 400 / 1000 / 2500 / 6000 Hz の区切り）。
    pub const BAND_COUNT: usize = 6;

    pub fn frame_count(&self) -> usize {
        self.frame_start_pts.len()
    }
}
