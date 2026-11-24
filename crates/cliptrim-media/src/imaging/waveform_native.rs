//! symphonia で AAC をネイティブ復号して波形を作る（ffmpeg 経路の代替。
//! docs/rust-migration-research.md §4 ではネイティブ化が確定方針）。
//!
//! ffmpeg 経路との差はリサンプル係数とダウンミックスのみ（`analysis::aac` 参照）。
//! 表示専用の解析なので許容誤差は実測して記録する。

use std::path::Path;

use cliptrim_core::WaveformData;

use crate::analysis::aac;
use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};

use super::peaks::{ANALYSIS_SAMPLE_RATE, DEFAULT_BUCKET_COUNT, MAXIMUM_BUCKET_COUNT, build_peaks};

/// symphonia で作る波形（先頭の音声トラック）。
pub struct SymphoniaWaveformService;

impl SymphoniaWaveformService {
    pub fn new() -> Self {
        Self
    }

    /// 波形データを作る。音声の無い入力や極端に短い入力では None。
    pub fn get(
        &self,
        path: &str,
        buckets: i32,
        cancel: &CancelToken,
    ) -> MediaResult<Option<WaveformData>> {
        assert!(!path.trim().is_empty(), "パスが空です");
        if !Path::new(path).is_file() {
            return Err(MediaError::input(format!(
                "ファイルが見つかりません: {path}"
            )));
        }
        let bucket_count = if buckets <= 0 {
            DEFAULT_BUCKET_COUNT
        } else {
            (buckets as usize).min(MAXIMUM_BUCKET_COUNT)
        };
        let pcm = aac::decode_to_s16_mono(path, 0, ANALYSIS_SAMPLE_RATE, cancel)?;
        Ok(build_peaks(&pcm, bucket_count))
    }
}

impl Default for SymphoniaWaveformService {
    fn default() -> Self {
        Self::new()
    }
}
