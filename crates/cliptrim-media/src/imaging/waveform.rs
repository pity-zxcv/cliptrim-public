//! ffmpeg で音声を 8 kHz モノラルに落として読み、バケットごとのピークを作る
//! （C# `ClipTrim.Media.Imaging.FfmpegWaveformService`）。
//!
//! これは表示専用の解析で、保存対象の音声パケットには一切触れない（再エンコードしない）。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cliptrim_core::WaveformData;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::internal;
use crate::tools::{MediaToolKind, MediaToolLocator};

use super::peaks::{ANALYSIS_SAMPLE_RATE, DEFAULT_BUCKET_COUNT, MAXIMUM_BUCKET_COUNT, build_peaks};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

/// `FfmpegWaveformService`。
pub struct FfmpegWaveformService {
    locator: Arc<MediaToolLocator>,
    timeout: Duration,
}

impl Default for FfmpegWaveformService {
    fn default() -> Self {
        Self::new()
    }
}

impl FfmpegWaveformService {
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

    /// 波形データを作る。音声の無い入力や極端に短い入力では None。
    pub fn get(
        &self,
        path: &str,
        buckets: i32,
        cancel: &CancelToken,
    ) -> MediaResult<Option<WaveformData>> {
        assert!(!path.trim().is_empty(), "パスが空です");
        let full_path = full_path(path);
        if !Path::new(&full_path).is_file() {
            return Err(MediaError::input(format!(
                "ファイルが見つかりません: {full_path}"
            )));
        }

        let bucket_count = if buckets <= 0 {
            DEFAULT_BUCKET_COUNT
        } else {
            (buckets as usize).min(MAXIMUM_BUCKET_COUNT)
        };
        let tool = self.locator.resolve(MediaToolKind::Ffmpeg, cancel)?;

        let arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            full_path.clone(),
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
                format!("音声波形を作れませんでした（終了コード {exit_code}）: {full_path}"),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            ));
        }

        Ok(build_peaks(&pcm, bucket_count))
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
