//! ffmpeg で音声をトラックごとに PCM へ落とし、学習用のフレーム特徴を作る
//! （C# `ClipTrim.Media.Analysis.FfmpegAudioFeatureExtractor`）。
//!
//! 指定は計画書のとおり `-map 0:a:{n} -ac 1 -ar 16000 -f s16le -`。
//! トラックごとに独立したプロセスを起動する。多重化された音声を 1 本の出力へ混ぜると、
//! どのトラックの音が大きいのか分からなくなり学習の特徴として使えない。上限は
//! `BaseSignals::MAXIMUM_AUDIO_TRACKS` 本で、優先度は BelowNormal、同時実行は 1 本ずつ。
//! 失敗したトラックは「そのトラックが無かった」として扱う（fail-open。I5）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cliptrim_core::learning::BaseSignals;
use cliptrim_core::time::TimeBase;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::internal;
use crate::tools::{MediaTool, MediaToolKind, MediaToolLocator};

use super::audio_frame;
use super::signals::{AudioFeatureExtractor, TrackFeatures};

/// 解析に使うサンプルレート（`audio_frame::SAMPLE_RATE` と一致させる）。
pub const ANALYSIS_SAMPLE_RATE: u32 = audio_frame::SAMPLE_RATE;

/// トラック抽出の既定タイムアウト（C# は 10 分）。
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

/// ffmpeg 子プロセスで音声特徴を取る実装。
pub struct FfmpegAudioFeatureExtractor {
    locator: Arc<MediaToolLocator>,
    timeout: Duration,
}

impl Default for FfmpegAudioFeatureExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl FfmpegAudioFeatureExtractor {
    pub fn new() -> Self {
        Self {
            locator: Arc::new(MediaToolLocator::create_default()),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// ロケーター・期限を差し替える（試験用）。
    pub fn with_locator(locator: Arc<MediaToolLocator>, timeout: Option<Duration>) -> Self {
        Self {
            locator,
            timeout: timeout.unwrap_or(DEFAULT_TIMEOUT),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_track(
        &self,
        tool: &MediaTool,
        full_path: &str,
        audio_ordinal: usize,
        stream_index: i32,
        audio_time_base: Option<TimeBase>,
        video_time_base: TimeBase,
        cancel: &CancelToken,
    ) -> MediaResult<Option<TrackFeatures>> {
        // -map 0:a:{n} は「n 番目の音声ストリーム」を指す。映像・データを混ぜない。
        let arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            full_path.to_string(),
            "-map".to_string(),
            format!("0:a:{audio_ordinal}"),
            "-vn".to_string(),
            "-sn".to_string(),
            "-dn".to_string(),
            "-ac".to_string(),
            "1".to_string(),
            "-ar".to_string(),
            ANALYSIS_SAMPLE_RATE.to_string(),
            "-f".to_string(),
            "s16le".to_string(),
            "-".to_string(),
        ];

        let mut command = internal::create_command(&tool.executable_path, &arguments);
        let mut spawned =
            internal::spawn_process(&mut command, Some(internal::ProcessPriority::BelowNormal))?;

        internal::wait_or_kill(
            &mut spawned.child,
            &tool.executable_path,
            self.timeout,
            cancel,
        )?;
        let (pcm, stderr_bytes) = spawned.finish();
        let exit_code = internal::exit_code(&mut spawned.child).unwrap_or(-1);
        if exit_code != 0 {
            return Err(MediaError::tool_with_stderr(
                format!("音声を読み出せませんでした（終了コード {exit_code}）: {full_path}"),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            ));
        }

        super::signals::track_features_from_pcm(
            &pcm,
            stream_index,
            audio_time_base,
            video_time_base,
        )
    }
}

impl AudioFeatureExtractor for FfmpegAudioFeatureExtractor {
    fn extract(
        &self,
        path: &str,
        audio_stream_indices: &[i32],
        audio_time_bases: &HashMap<i32, TimeBase>,
        video_time_base: TimeBase,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<TrackFeatures>> {
        assert!(!path.trim().is_empty(), "パスが空です");

        if audio_stream_indices.is_empty() {
            return Ok(Vec::new());
        }

        let full_path = full_path(path);
        if !Path::new(&full_path).is_file() {
            return Ok(Vec::new());
        }

        // ffmpeg が無い環境では音声特徴を作らない（映像統計だけで学習を続ける）。
        let tool = match self.locator.resolve(MediaToolKind::Ffmpeg, cancel) {
            Ok(tool) => tool,
            Err(_) => return Ok(Vec::new()),
        };

        let mut results = Vec::new();
        let limit = audio_stream_indices
            .len()
            .min(BaseSignals::MAXIMUM_AUDIO_TRACKS);
        for (ordinal, &stream_index) in audio_stream_indices.iter().enumerate().take(limit) {
            cancel.check()?;
            let audio_time_base = audio_time_bases.get(&stream_index).copied();

            // 壊れたトラックは出さない。録画全体の学習を止めない（I5）。
            match self.extract_track(
                &tool,
                &full_path,
                ordinal,
                stream_index,
                audio_time_base,
                video_time_base,
                cancel,
            ) {
                Ok(Some(features)) => results.push(features),
                Ok(None) => {}
                Err(error) if error.is_cancelled() => return Err(error),
                Err(_) => {}
            }
        }

        Ok(results)
    }
}

fn full_path(path: &str) -> String {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_string_lossy().into_owned()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(p).to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string())
    }
}
