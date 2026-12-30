//! FFmpeg CLI の stream copy による無劣化保存（C# `FfmpegExportService.cs` の移植。
//! technical-spec §8、design §3）。
//!
//! 1クリップずつ直列に処理し、保存先と同じフォルダーの一意な .cliptrim-partial.mp4 へ
//! 書き出す。全パケット照合・時刻・境界復号（Standard）が通った後だけ
//! 上書きなし rename し、receipt を記録する。
//! キャンセル・容量不足・プロセス異常では partial を成功出力にしない。
//!
//! 再エンコードは禁止。`-c copy` を固定する。採用経路は単一入力
//! （-ss Sin で入力シーク）。AAC の先行1アクセスユニットを物理保持する計画では、
//! 音声のみの複製を 2 本目の入力に使い、作れない・不合格の場合は単一入力へ戻す。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use cliptrim_core::export_plan::{ExportClip, ExportPlan};
use cliptrim_core::progress::{
    ExportClipProgress, ExportClipResult, ExportProgress, ExportRunResult, ExportStage,
};
use cliptrim_core::time::{TimeBase, rescale};
use cliptrim_core::{OutputReceipt, Timestamp, VerificationLevel};

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::export::contracts::{
    AudioPrimingRoute, CommittedOutput, ExportTransactionFactory, OutputReceiptSink, error_codes,
};
use crate::export::ffprobe::{ExportFfprobe, verification_tool_error};
use crate::export::native_mux::{self, MuxWriteError};
use crate::export::priming::{self, PrimingAudioSource};
use crate::export::process::{self as export_process, DEFAULT_SAVE_TIMEOUT, ExportProcessResult};
use crate::export::sample_table;
use crate::export::verifier::OutputVerifier;
use crate::probe::document::{FfprobeDocument, FfprobeStreamInfo};
use crate::probe::fingerprint;
use crate::tools::{MediaTool, MediaToolKind, MediaToolLocator};
use crate::win32;

/// 保存エラーを区分する内部表現（C# の例外種別 → error_code 対応と同じ）。
enum ClipStepError {
    Cancelled,
    SourceChanged(String),
    Io(String),
    Other(String),
}

impl ClipStepError {
    fn from(error: MediaError) -> Self {
        match &error {
            MediaError::Cancelled => Self::Cancelled,
            _ => Self::Other(error.to_string()),
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => error_codes::CANCELLED,
            Self::SourceChanged(_) => error_codes::SOURCE_CHANGED,
            Self::Io(_) => error_codes::IO_ERROR,
            Self::Other(_) => error_codes::VERIFICATION_FAILED,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Cancelled => "キャンセルされました".to_string(),
            Self::SourceChanged(m) | Self::Io(m) | Self::Other(m) => truncate(m),
        }
    }
}

fn source_changed(message: impl Into<String>) -> ClipStepError {
    ClipStepError::SourceChanged(message.into())
}

/// 保存開始後に元動画の同一性が崩れた（C# `SourceChangedException` 相当）。
/// 保存の進捗通知。`ExportProgress` を受け取る。
pub type ProgressReporter<'a> = dyn Fn(ExportProgress) + Send + Sync + 'a;

/// FFmpeg CLI の stream copy による無劣化保存。
/// 書き出しの実装。`NativeMux` は前提の合わない入力で ffmpeg 経路へ戻る
/// （docs/rust-migration-research.md §2 の段階 2。`rust-mux`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportWriteMode {
    /// ffmpeg `-c copy`（従来）。
    Ffmpeg,
    /// ネイティブ mux を優先し、前提が合わなければ ffmpeg へフォールバック。
    NativeMux,
}

impl ExportWriteMode {
    /// `CLIPTRIM_EXPORT_WRITE` 環境変数（`ffmpeg` で従来経路。既定はネイティブ mux）。
    /// 差分試験で同じシナリオを両経路で走らせるための切り替え口。
    pub fn from_env() -> Self {
        match std::env::var("CLIPTRIM_EXPORT_WRITE").as_deref() {
            Ok("ffmpeg") => Self::Ffmpeg,
            _ => Self::NativeMux,
        }
    }
}

pub struct FfmpegExportService {
    write_mode: ExportWriteMode,
    locator: Arc<MediaToolLocator>,
    ffprobe: ExportFfprobe,
    verifier: Arc<OutputVerifier>,
    transactions: Arc<dyn ExportTransactionFactory>,
    receipts: Option<Arc<dyn OutputReceiptSink>>,
    priming_temp_directory: String,
    audio_priming_routes: Mutex<HashMap<Uuid, AudioPrimingRoute>>,
    ffmpeg_tool: Mutex<Option<MediaTool>>,
}

impl FfmpegExportService {
    pub fn with_environment_mode(mut self) -> Self {
        self.write_mode = ExportWriteMode::from_env();
        self
    }

    /// `verifier` は強検証（`StrongVerificationService`）と共有するため `Arc`。
    /// `priming_temp_directory` は AAC の先行パケット保持用に音声のみを複製する場所。
    /// `None` なら `%LOCALAPPDATA%\ClipTrim\cache\temp`。
    pub fn new(
        locator: Arc<MediaToolLocator>,
        verifier: Arc<OutputVerifier>,
        transactions: Arc<dyn ExportTransactionFactory>,
        receipts: Option<Arc<dyn OutputReceiptSink>>,
        priming_temp_directory: Option<&str>,
    ) -> Self {
        let priming_temp_directory = priming_temp_directory
            .filter(|d| !d.trim().is_empty())
            .map(|d| d.to_string())
            .unwrap_or_else(|| {
                let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
                std::path::Path::new(&base)
                    .join("ClipTrim")
                    .join("cache")
                    .join("temp")
                    .to_string_lossy()
                    .to_string()
            });
        Self {
            write_mode: ExportWriteMode::NativeMux,
            ffprobe: ExportFfprobe::new(locator.clone(), None),
            locator,
            verifier,
            transactions,
            receipts,
            priming_temp_directory,
            audio_priming_routes: Mutex::new(HashMap::new()),
            ffmpeg_tool: Mutex::new(None),
        }
    }

    /// mp4 の document を読む。ネイティブ probe を先に試し、扱えない入力だけ
    /// ffprobe へ戻す（実行ファイルが無ければネイティブのエラーがそのまま返る）。
    fn read_document(&self, path: &str, cancel: &CancelToken) -> MediaResult<FfprobeDocument> {
        match crate::native::NativeProbe::new().probe_document(path) {
            Ok(outcome) => Ok(outcome.document),
            Err(native_error) => match self.ffprobe.get_document(path, cancel) {
                Ok(document) => Ok(document),
                Err(_) => Err(native_error),
            },
        }
    }

    /// ffmpeg はネイティブ mux・ネイティブ復号で扱えない入力のフォールバックに
    /// だけ使う。必要になった時点で解決し、見つからなければその経路のエラーにする。
    fn resolve_ffmpeg(&self, cancel: &CancelToken) -> MediaResult<MediaTool> {
        if let Some(tool) = self.ffmpeg_tool.lock().unwrap().clone() {
            return Ok(tool);
        }
        let tool = self.locator.resolve(MediaToolKind::Ffmpeg, cancel)?;
        *self.ffmpeg_tool.lock().unwrap() = Some(tool.clone());
        Ok(tool)
    }

    /// 書き出し実装を切り替える（`rust-mux` の段階的導入）。
    pub fn set_write_mode(&mut self, mode: ExportWriteMode) {
        self.write_mode = mode;
    }

    /// 直近の `run` で各クリップが使った音声先行パケットの経路（technical-spec §7-2 の記録）。
    pub fn last_audio_priming_routes(&self) -> HashMap<Uuid, AudioPrimingRoute> {
        self.audio_priming_routes.lock().unwrap().clone()
    }

    /// plan 全体を保存する。各クリップは直列に処理する。
    pub fn run(
        &self,
        plan: &ExportPlan,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> ExportRunResult {
        let mut results = Vec::with_capacity(plan.clips.len());
        let total = plan.clips.len();
        let mut cancelled = false;

        let source_probe = match (|| -> Result<FfprobeDocument, ClipStepError> {
            if let Some(progress) = progress {
                progress(ExportProgress::preparing(Some(
                    "元動画の同一性と入力仕様を確認しています".to_string(),
                )));
            }
            let source_probe = self.validate_source(plan, cancel)?;
            std::fs::create_dir_all(&plan.output_directory)
                .map_err(|e| ClipStepError::Io(e.to_string()))?;
            Ok(source_probe)
        })() {
            Ok(pair) => pair,
            Err(ClipStepError::Cancelled) => {
                return ExportRunResult {
                    plan_id: plan.plan_id.clone(),
                    clips: self.with_priming_modes(mark_all_cancelled(plan)),
                    cancelled: true,
                    completed_at: Timestamp::now(),
                };
            }
            Err(error) => {
                let code = error.code();
                let message = error.message();
                for clip in &plan.clips {
                    results.push(failed(clip, code, &message));
                }
                return ExportRunResult {
                    plan_id: plan.plan_id.clone(),
                    clips: self.with_priming_modes(results),
                    cancelled: false,
                    completed_at: Timestamp::now(),
                };
            }
        };

        // AAC の直前 access unit を物理保持する計画では、音声だけを事前に
        // 音声のみの MP4 へ複製し、2 本目の入力として時間を正確に置く。
        // 保持は「可能なら」の要求なので、用意できない・2 入力で不合格の場合は単一入力へ戻す。
        self.audio_priming_routes.lock().unwrap().clear();
        let mut priming_audio: HashMap<i32, PrimingAudioSource> = HashMap::new();
        let mut priming_unavailable: Option<String> = None;
        // ネイティブ mux は先行パケットを元動画から直接書くため、音声のみの複製は要らない。
        // 前提が合わず ffmpeg 経路へ戻る場合も単一入力で保存を成立させる方針は同じ。
        let skip_priming_extraction = self.write_mode == ExportWriteMode::NativeMux;
        if requires_audio_priming_plan(plan) && !skip_priming_extraction {
            priming_unavailable = describe_priming_unavailable(plan, &source_probe);
            if priming_unavailable.is_none() {
                let result = (|| -> Result<(), ClipStepError> {
                    if let Some(progress) = progress {
                        progress(ExportProgress::preparing(Some(
                            "AAC の先行パケット保持用に音声を複製しています".to_string(),
                        )));
                    }
                    self.clean_stale_priming_audio(progress);
                    let ffmpeg = self.resolve_ffmpeg(cancel).map_err(ClipStepError::from)?;
                    for stream_index in plan_priming_streams(plan) {
                        let source = self.extract_priming_audio(
                            plan,
                            &source_probe,
                            stream_index,
                            &ffmpeg,
                            progress,
                            cancel,
                        )?;
                        priming_audio.insert(stream_index, source);
                    }
                    Ok(())
                })();
                match result {
                    Err(ClipStepError::Cancelled) => {
                        delete_priming_audio(&priming_audio, progress);
                        return ExportRunResult {
                            plan_id: plan.plan_id.clone(),
                            clips: mark_all_cancelled(plan),
                            cancelled: true,
                            completed_at: Timestamp::now(),
                        };
                    }
                    Err(error) => {
                        delete_priming_audio(&priming_audio, progress);
                        priming_audio.clear();
                        priming_unavailable = Some(truncate(&format!(
                            "先行パケット保持用の音声を用意できないため単一入力で保存します: {}",
                            error.message()
                        )));
                    }
                    Ok(()) => {}
                }
            }

            if let Some(message) = &priming_unavailable
                && let Some(progress) = progress
            {
                progress(ExportProgress::preparing(Some(message.clone())));
            }
        }

        for (index, clip) in plan.clips.iter().enumerate() {
            if cancel.is_cancelled() {
                cancelled = true;
                for rest in &plan.clips[index..] {
                    results.push(not_started(
                        rest,
                        error_codes::CANCELLED,
                        "キャンセルにより未処理",
                    ));
                }
                break;
            }

            let result = self.export_clip_with_priming_fallback(
                plan,
                clip,
                &source_probe,
                &priming_audio,
                priming_unavailable.as_deref(),
                index,
                total,
                progress,
                cancel,
            );
            if result.error_code.as_deref() == Some(error_codes::CANCELLED) {
                cancelled = true;
                results.push(result);
                for rest in &plan.clips[index + 1..] {
                    results.push(not_started(
                        rest,
                        error_codes::CANCELLED,
                        "キャンセルにより未処理",
                    ));
                }
                break;
            }
            results.push(result);
        }

        delete_priming_audio(&priming_audio, progress);

        ExportRunResult {
            plan_id: plan.plan_id.clone(),
            clips: self.with_priming_modes(results),
            cancelled,
            completed_at: Timestamp::now(),
        }
    }

    /// 各結果に音声 priming の経路を付ける（technical-spec §7-2 の記録）。
    fn with_priming_modes(&self, results: Vec<ExportClipResult>) -> Vec<ExportClipResult> {
        let routes = self.audio_priming_routes.lock().unwrap();
        results
            .into_iter()
            .map(|mut result| {
                let route = routes
                    .get(&result.range_id)
                    .copied()
                    .unwrap_or(AudioPrimingRoute::NotRequested);
                result.audio_priming_mode = Some(route.mode_text().to_string());
                result
            })
            .collect()
    }

    /// ffmpeg の引数列。保存経路は -c copy 固定で、再エンコードのオプションを含めない。
    /// -ss は入力シーク、-t は出力時間で、端数は「開始は切り上げ・時間は切り捨て」で境界をまたがない。
    pub fn build_ffmpeg_arguments(
        plan: &ExportPlan,
        clip: &ExportClip,
        source_probe: &FfprobeDocument,
        partial_path: &str,
    ) -> Vec<String> {
        let video_time_base = source_probe
            .primary_video()
            .expect("video stream required")
            .time_base;
        let seek_seconds = format_seconds(clip.video_in_pts, video_time_base, true);
        let duration_ticks = clip
            .video_out_pts_exclusive
            .checked_sub(clip.video_in_pts)
            .expect("empty video range");
        let duration_seconds = format_seconds(duration_ticks, video_time_base, false);

        let mut arguments = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-y".to_string(),
            "-progress".to_string(),
            "pipe:1".to_string(),
            "-stats_period".to_string(),
            "0.5".to_string(),
            "-ss".to_string(),
            seek_seconds,
            "-i".to_string(),
            plan.source.canonical_path.clone(),
            "-map".to_string(),
            format!("0:{}", clip.video.stream_index),
        ];
        for audio in &clip.audio {
            arguments.push("-map".to_string());
            arguments.push(format!("0:{}", audio.stream_index));
        }
        arguments.push("-c".to_string());
        arguments.push("copy".to_string());
        arguments.push("-t".to_string());
        arguments.push(duration_seconds);
        arguments.push(partial_path.to_string());
        arguments
    }

    /// AAC の直前 access unit を物理保持する場合の ffmpeg 引数（technical-spec §7-2）。
    /// 映像は元動画から、音声は事前に複製した「音声のみの MP4」から取る。
    /// -itsoffset で「非提示にするサンプル数」だけ手前に置き、提示は編集情報で原点から始める。
    pub fn build_ffmpeg_arguments_with_priming(
        plan: &ExportPlan,
        clip: &ExportClip,
        source_probe: &FfprobeDocument,
        partial_path: &str,
        priming_audio: &HashMap<i32, PrimingAudioSource>,
    ) -> MediaResult<Vec<String>> {
        let video_time_base = source_probe
            .primary_video()
            .expect("video stream required")
            .time_base;
        let seek_seconds = format_seconds(clip.video_in_pts, video_time_base, true);
        let duration_ticks = clip
            .video_out_pts_exclusive
            .checked_sub(clip.video_in_pts)
            .expect("empty video range");
        let duration_seconds = format_seconds(duration_ticks, video_time_base, false);

        let mut arguments = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-y".to_string(),
            "-progress".to_string(),
            "pipe:1".to_string(),
            "-stats_period".to_string(),
            "0.5".to_string(),
            "-ss".to_string(),
            seek_seconds,
            "-i".to_string(),
            plan.source.canonical_path.clone(),
        ];

        let mut audio_inputs = Vec::with_capacity(clip.audio.len());
        for audio in &clip.audio {
            if audio.priming_ordinal < 0 || !priming_audio.contains_key(&audio.stream_index) {
                return Err(verification_tool_error(
                    format!(
                        "音声 stream {} の先行パケット保持用の入力がありません。",
                        audio.stream_index
                    ),
                    "",
                ));
            }
            let source = &priming_audio[&audio.stream_index];
            let Some(stream) = source_probe
                .streams
                .iter()
                .find(|candidate| candidate.index == audio.stream_index)
            else {
                return Err(verification_tool_error(
                    format!("音声 stream {} が元動画にありません。", audio.stream_index),
                    "",
                ));
            };
            let origin =
                rescale(clip.video_in_pts, video_time_base, stream.time_base).unwrap_or(i64::MAX);
            let hidden_ticks = origin - audio.priming_pts;
            if hidden_ticks <= 0 {
                return Err(verification_tool_error(
                    format!(
                        "音声 stream {} の先行サンプル数が不正です（origin={} priming={}）。",
                        audio.stream_index, origin, audio.priming_pts
                    ),
                    "",
                ));
            }

            // 音声のみの入力は元動画の音声タイムラインをそのまま持つ（先頭パケットの PTS が 0 になる）。
            let priming_ticks = audio.priming_pts - source.start_pts;
            arguments.push("-ss".to_string());
            arguments.push(format_seconds(priming_ticks, source.time_base, false));
            arguments.push("-itsoffset".to_string());
            arguments.push(format!(
                "-{}",
                format_seconds(hidden_ticks, source.time_base, false)
            ));
            arguments.push("-i".to_string());
            arguments.push(source.path.clone());
            audio_inputs.push(audio);
        }

        arguments.push("-map".to_string());
        arguments.push(format!("0:{}", clip.video.stream_index));
        for audio_index in 0..audio_inputs.len() {
            arguments.push("-map".to_string());
            arguments.push(format!("{}:0", audio_index + 1));
        }
        arguments.push("-c".to_string());
        arguments.push("copy".to_string());
        arguments.push("-t".to_string());
        arguments.push(duration_seconds);
        arguments.push(partial_path.to_string());
        Ok(arguments)
    }

    /// 音声のみの MP4 を作る（codec config を保つため raw/ADTS にしない）。
    /// 必要な区間だけ切り出せれば、録画全体で複製しない。
    /// 切り出しは -copyts で行い、切り出したファイルの開始 PTS を実測して
    /// 必要な区間を含んでいることを確認する。確認できなければ全体の複製へ戻る。
    fn extract_priming_audio(
        &self,
        plan: &ExportPlan,
        source_probe: &FfprobeDocument,
        stream_index: i32,
        ffmpeg: &MediaTool,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> Result<PrimingAudioSource, ClipStepError> {
        let Some(stream) = source_probe
            .streams
            .iter()
            .find(|candidate| candidate.index == stream_index)
        else {
            return Err(source_changed(format!(
                "保存計画の音声ストリーム {stream_index} が元動画にありません。"
            )));
        };
        std::fs::create_dir_all(&self.priming_temp_directory)
            .map_err(|e| ClipStepError::Io(e.to_string()))?;

        let range = priming::collect(plan, stream_index);
        if !range.is_empty()
            && let Some(windowed) = self.try_extract_window(
                plan,
                stream,
                stream_index,
                ffmpeg,
                range,
                progress,
                cancel,
            )?
        {
            return Ok(windowed);
        }

        self.extract_whole_audio(plan, stream, stream_index, ffmpeg, progress, cancel)
    }

    /// 必要な区間だけを切り出して音声のみの MP4 を作る。
    /// 検証を通らなかったときは `Ok(None)`（呼び出し側が全体複製へ戻る）。
    #[allow(clippy::too_many_arguments)]
    fn try_extract_window(
        &self,
        plan: &ExportPlan,
        stream: &FfprobeStreamInfo,
        stream_index: i32,
        ffmpeg: &MediaTool,
        range: priming::PrimingAudioRange,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> Result<Option<PrimingAudioSource>, ClipStepError> {
        let path = self.build_priming_audio_path(plan, stream_index);
        let arguments = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-y".to_string(),
            // 元の時刻を保ったまま切り出す（切り出したファイルの開始 PTS を実測するため）。
            "-copyts".to_string(),
            "-ss".to_string(),
            format_seconds(range.start_pts, stream.time_base, false),
            "-t".to_string(),
            priming::length_seconds(range, stream.time_base),
            "-i".to_string(),
            plan.source.canonical_path.clone(),
            "-map".to_string(),
            format!("0:{stream_index}"),
            "-c".to_string(),
            "copy".to_string(),
            path.clone(),
        ];

        let run = export_process::run(
            &ffmpeg.executable_path,
            &arguments,
            None,
            None,
            Some(DEFAULT_SAVE_TIMEOUT),
            cancel,
            true,
        )
        .map_err(ClipStepError::from)?;
        if run.canceled {
            return Err(ClipStepError::Cancelled);
        }
        if !run.succeeded() || run.timed_out {
            try_delete(&path, progress);
            return Ok(None);
        }

        let length = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if length == 0 {
            try_delete(&path, progress);
            return Ok(None);
        }

        // 切り出したファイルの実際の開始 PTS を読み、必要な区間を含んでいるか確認する。
        let extracted = match self.read_document(&path, cancel) {
            Ok(document) => document,
            Err(error) => {
                if error.is_cancelled() {
                    return Err(ClipStepError::Cancelled);
                }
                try_delete(&path, progress);
                return Ok(None);
            }
        };

        let extracted_stream = extracted.audio_streams().into_iter().next();
        let (Some(start_pts), same_time_base) = (
            extracted_stream.and_then(|s| s.start_pts),
            extracted_stream.is_some_and(|s| s.time_base == stream.time_base),
        ) else {
            try_delete(&path, progress);
            return Ok(None);
        };
        if !same_time_base {
            try_delete(&path, progress);
            return Ok(None);
        }

        let duration_ticks = extracted_stream.and_then(|s| s.duration_ticks).unwrap_or(0);
        if !priming::covers(range, start_pts, duration_ticks) {
            // 必要な区間がそろっていない（境界の当たり方でごくまれに起きる）。全体複製へ戻る。
            try_delete(&path, progress);
            return Ok(None);
        }

        Ok(Some(PrimingAudioSource {
            path,
            start_pts,
            time_base: stream.time_base,
        }))
    }

    /// 録画の音声トラック全体を複製する（従来の経路・フォールバック）。
    fn extract_whole_audio(
        &self,
        plan: &ExportPlan,
        stream: &FfprobeStreamInfo,
        stream_index: i32,
        ffmpeg: &MediaTool,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> Result<PrimingAudioSource, ClipStepError> {
        let path = self.build_priming_audio_path(plan, stream_index);
        let arguments = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-y".to_string(),
            "-i".to_string(),
            plan.source.canonical_path.clone(),
            "-map".to_string(),
            format!("0:{stream_index}"),
            "-c".to_string(),
            "copy".to_string(),
            path.clone(),
        ];
        let run = export_process::run(
            &ffmpeg.executable_path,
            &arguments,
            None,
            None,
            Some(DEFAULT_SAVE_TIMEOUT),
            cancel,
            true,
        )
        .map_err(ClipStepError::from)?;
        if run.canceled {
            return Err(ClipStepError::Cancelled);
        }
        if run.timed_out {
            try_delete(&path, progress);
            return Err(ClipStepError::Other(format!(
                "音声のみの複製が {} 分以内に終わりませんでした",
                DEFAULT_SAVE_TIMEOUT.as_secs() / 60
            )));
        }
        if !run.succeeded() {
            try_delete(&path, progress);
            return Err(ClipStepError::Other(format!(
                "音声のみの複製に失敗しました（終了コード {}）",
                run.exit_code
            )));
        }
        let length = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if length == 0 {
            try_delete(&path, progress);
            return Err(ClipStepError::Other("音声のみの複製が空です。".to_string()));
        }

        let start_pts = stream.start_pts.unwrap_or(0);
        Ok(PrimingAudioSource {
            path,
            start_pts,
            time_base: stream.time_base,
        })
    }

    /// 音声のみの複製の一時ファイル名（一意にする）。
    fn build_priming_audio_path(&self, plan: &ExportPlan, stream_index: i32) -> String {
        let tag = &Uuid::new_v4().simple().to_string()[..8];
        std::path::Path::new(&self.priming_temp_directory)
            .join(format!(
                "priming.{}.{}.cliptrim-audio{}.m4a",
                plan.plan_id, tag, stream_index
            ))
            .to_string_lossy()
            .to_string()
    }

    /// 前回の異常終了などで残った複製を片づける（既定 1 日より古いものだけ）。
    fn clean_stale_priming_audio(&self, progress: Option<&ProgressReporter>) {
        let result = (|| -> std::io::Result<()> {
            let directory = std::path::Path::new(&self.priming_temp_directory);
            if !directory.is_dir() {
                return Ok(());
            }
            let threshold =
                std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
            for entry in std::fs::read_dir(directory)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().to_string();
                if !(name.contains(".cliptrim-audio") && name.ends_with(".m4a")) {
                    continue;
                }
                if entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|t| t > threshold)
                    .unwrap_or(true)
                {
                    continue;
                }
                std::fs::remove_file(entry.path())?;
            }
            Ok(())
        })();
        if let Err(error) = result
            && let Some(progress) = progress
        {
            progress(ExportProgress::preparing(Some(format!(
                "古い先行パケット用の複製を片づけられませんでした: {error}"
            ))));
        }
    }

    fn validate_source(
        &self,
        plan: &ExportPlan,
        cancel: &CancelToken,
    ) -> Result<FfprobeDocument, ClipStepError> {
        let source_path = &plan.source.canonical_path;
        if !std::path::Path::new(source_path).is_file() {
            return Err(source_changed(format!(
                "元動画が見つかりません: {source_path}"
            )));
        }

        let identity = win32::read(source_path).map_err(|e| ClipStepError::Io(e.to_string()))?;
        if !plan.source.volume_serial.is_empty()
            && (!identity
                .volume_serial
                .eq_ignore_ascii_case(&plan.source.volume_serial)
                || !identity.file_id.eq_ignore_ascii_case(&plan.source.file_id))
        {
            return Err(source_changed(
                "元動画のファイル実体が保存計画の作成時と変わっています。再読み込みしてください。",
            ));
        }

        if identity.size != plan.source.size {
            return Err(source_changed(format!(
                "元動画のサイズが保存計画の作成時と変わっています（計画 {}、現在 {}）。",
                plan.source.size, identity.size
            )));
        }

        if plan.source.sha256.len() == 64 {
            let sha256 =
                fingerprint::compute_sha256(source_path, None).map_err(ClipStepError::from)?;
            if !sha256.eq_ignore_ascii_case(&plan.source.sha256) {
                return Err(source_changed(
                    "元動画の内容指紋が保存計画の作成時と変わっています。再読み込みしてください。",
                ));
            }
        } else if plan.source.last_write_utc_ticks != 0
            && (identity.last_write_utc_ticks - plan.source.last_write_utc_ticks).abs() > 10_000
        {
            return Err(source_changed(
                "元動画の更新時刻が保存計画の作成時と変わっています。再読み込みしてください。",
            ));
        }

        let probe = self
            .read_document(source_path, cancel)
            .map_err(ClipStepError::from)?;
        if probe.primary_video().is_none() {
            return Err(source_changed("元動画に映像ストリームがありません。"));
        }

        for audio in plan.clips.iter().flat_map(|clip| &clip.audio) {
            if probe
                .streams
                .iter()
                .all(|stream| stream.index != audio.stream_index)
            {
                return Err(source_changed(format!(
                    "保存計画の音声ストリーム {} が元動画にありません。",
                    audio.stream_index
                )));
            }
        }

        Ok(probe)
    }

    #[allow(clippy::too_many_arguments)]
    fn export_clip(
        &self,
        plan: &ExportPlan,
        clip: &ExportClip,
        source_probe: &FfprobeDocument,
        priming_audio: &HashMap<i32, PrimingAudioSource>,
        index: usize,
        total: usize,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> ExportClipResult {
        let video_time_base = source_probe
            .primary_video()
            .expect("video stream required")
            .time_base;
        let duration_seconds =
            video_time_base.to_seconds(clip.video_out_pts_exclusive - clip.video_in_pts);
        if let Some(progress) = progress {
            progress(clip_progress(
                ExportStage::Preparing,
                clip,
                index,
                total,
                None,
            ));
        }
        let mut transaction = match self
            .transactions
            .begin(
                &plan.output_directory,
                &plan.plan_id,
                clip.range_id,
                &clip.output_file_name,
            )
            .map_err(|e| ClipStepError::Io(e.to_string()))
        {
            Ok(transaction) => transaction,
            Err(error) => return failed(clip, error.code(), error.message()),
        };

        self.export_clip_inner(
            plan,
            clip,
            source_probe,
            priming_audio,
            index,
            total,
            duration_seconds,
            &mut *transaction,
            progress,
            cancel,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn export_clip_inner(
        &self,
        plan: &ExportPlan,
        clip: &ExportClip,
        source_probe: &FfprobeDocument,
        priming_audio: &HashMap<i32, PrimingAudioSource>,
        index: usize,
        total: usize,
        duration_seconds: f64,
        transaction: &mut dyn crate::export::contracts::ExportTransaction,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> ExportClipResult {
        let abort_and_return =
            |transaction: &mut dyn crate::export::contracts::ExportTransaction,
             result: ExportClipResult| {
                safe_abort(transaction);
                result
            };

        // rust-mux: ネイティブ mux を優先する。前提が合わない入力だけ ffmpeg 経路へ戻す。
        let mut native_written = false;
        if self.write_mode == ExportWriteMode::NativeMux {
            if let Some(progress) = progress {
                progress(clip_progress(
                    ExportStage::Writing,
                    clip,
                    index,
                    total,
                    Some(0.0),
                ));
            }
            let write_progress = |fraction: f64| {
                if let Some(progress) = progress {
                    progress(clip_progress(
                        ExportStage::Writing,
                        clip,
                        index,
                        total,
                        Some(fraction),
                    ));
                }
            };
            match native_mux::write_clip(
                plan,
                clip,
                source_probe,
                transaction.partial_path(),
                Some(&write_progress),
                cancel,
            ) {
                Ok(()) => {
                    native_written = true;
                }
                Err(MuxWriteError::Precondition(message)) => {
                    if let Some(progress) = progress {
                        progress(clip_message(
                            ExportStage::Writing,
                            clip,
                            index,
                            total,
                            format!("ネイティブ mux ではなく ffmpeg で保存します: {message}"),
                        ));
                    }
                }
                Err(MuxWriteError::Cancelled) => {
                    return abort_and_return(
                        transaction,
                        failed(clip, error_codes::CANCELLED, "キャンセルされました"),
                    );
                }
                Err(MuxWriteError::Io(error)) => {
                    return abort_and_return(
                        transaction,
                        failed(
                            clip,
                            error_codes::IO_ERROR,
                            truncate(&format!("書き出しに失敗しました: {error}")),
                        ),
                    );
                }
            }
        }

        if !native_written {
            let arguments = if priming_audio.is_empty() {
                Ok(Self::build_ffmpeg_arguments(
                    plan,
                    clip,
                    source_probe,
                    transaction.partial_path(),
                ))
            } else {
                Self::build_ffmpeg_arguments_with_priming(
                    plan,
                    clip,
                    source_probe,
                    transaction.partial_path(),
                    priming_audio,
                )
            };
            let arguments = match arguments {
                Ok(arguments) => arguments,
                Err(error) => {
                    return abort_and_return(
                        transaction,
                        failed(
                            clip,
                            error_codes::FFMPEG_FAILED,
                            truncate(&error.to_string()),
                        ),
                    );
                }
            };

            if let Some(progress) = progress {
                progress(clip_progress(
                    ExportStage::Writing,
                    clip,
                    index,
                    total,
                    Some(0.0),
                ));
            }
            let ffmpeg = match self.resolve_ffmpeg(cancel) {
                Ok(tool) => tool,
                Err(error) => {
                    return abort_and_return(
                        transaction,
                        failed(
                            clip,
                            error_codes::FFMPEG_FAILED,
                            truncate(&format!(
                                "ネイティブ mux で扱えず ffmpeg も見つかりません: {error}"
                            )),
                        ),
                    );
                }
            };
            let mut stderr = String::new();
            let run = match export_process::run(
                &ffmpeg.executable_path,
                &arguments,
                Some(&mut |line: &str| {
                    report_write_progress(line, duration_seconds, clip, index, total, progress)
                }),
                Some(&mut |line: &str| {
                    if stderr.len() < 16 * 1024 {
                        stderr.push_str(line);
                        stderr.push('\n');
                    }
                }),
                Some(DEFAULT_SAVE_TIMEOUT),
                cancel,
                false,
            ) {
                Ok(run) => run,
                Err(error) => {
                    if error.is_cancelled() {
                        return abort_and_return(
                            transaction,
                            failed(clip, error_codes::CANCELLED, "キャンセルされました"),
                        );
                    }
                    return abort_and_return(
                        transaction,
                        failed(
                            clip,
                            error_codes::FFMPEG_FAILED,
                            truncate(&format!("ffmpeg を起動できません: {error}")),
                        ),
                    );
                }
            };

            if run.canceled {
                return abort_and_return(
                    transaction,
                    failed(clip, error_codes::CANCELLED, "キャンセルされました"),
                );
            }
            if run.timed_out {
                return abort_and_return(
                    transaction,
                    failed(
                        clip,
                        error_codes::FFMPEG_FAILED,
                        truncate(&format!(
                            "ffmpeg が {} 分以内に終了しませんでした（保存先の I/O が停止している可能性があります）",
                            DEFAULT_SAVE_TIMEOUT.as_secs() / 60
                        )),
                    ),
                );
            }
            if !run.succeeded() {
                return abort_and_return(
                    transaction,
                    failed(
                        clip,
                        error_codes::FFMPEG_FAILED,
                        truncate(&format!(
                            "ffmpeg が終了コード {} で失敗しました: {}",
                            run.exit_code,
                            describe_failure(&run, &stderr)
                        )),
                    ),
                );
            }
        }

        if let Some(progress) = progress {
            progress(clip_progress(
                ExportStage::Verifying,
                clip,
                index,
                total,
                None,
            ));
        }
        let report = match self.verifier.verify(
            plan,
            clip,
            transaction.partial_path(),
            VerificationLevel::Standard,
            cancel,
        ) {
            Ok(report) => report,
            Err(error) => {
                if error.is_cancelled() {
                    return abort_and_return(
                        transaction,
                        failed(clip, error_codes::CANCELLED, "キャンセルされました"),
                    );
                }
                return abort_and_return(
                    transaction,
                    failed(
                        clip,
                        error_codes::VERIFICATION_FAILED,
                        truncate(&format!("保存結果を確認できませんでした: {error}")),
                    ),
                );
            }
        };
        if !report.passed {
            let message = truncate(&format!(
                "保存結果を確認できませんでした: {}",
                report.summary()
            ));
            return abort_and_return(
                transaction,
                failed_with_report(clip, report, error_codes::VERIFICATION_FAILED, message),
            );
        }

        if let Some(progress) = progress {
            progress(clip_progress(
                ExportStage::Committing,
                clip,
                index,
                total,
                None,
            ));
        }
        let partial_identity = match win32::read(transaction.partial_path()) {
            Ok(identity) => identity,
            Err(error) => {
                return abort_and_return(
                    transaction,
                    failed(
                        clip,
                        error_codes::IO_ERROR,
                        truncate(&format!("ファイル操作に失敗しました: {error}")),
                    ),
                );
            }
        };
        let sha256 = match fingerprint::compute_sha256(transaction.partial_path(), None) {
            Ok(sha256) => sha256,
            Err(error) => {
                return abort_and_return(
                    transaction,
                    failed(clip, error_codes::CANCELLED, error.to_string()),
                );
            }
        };

        // receipt は rename の前に残す（トランザクション側で行う）。
        // rename と receipt の間でプロセスが落ちても「出力があるのに receipt が無い」状態にならない。
        let receipts = self.receipts.clone();
        let range_id = clip.range_id;
        let plan_id = plan.plan_id.clone();
        let edit_revision = plan.edit_revision;
        let source_sha256 = plan.source.sha256.clone();
        let mut persist_record = |committed: &CommittedOutput| -> std::io::Result<()> {
            let receipt = OutputReceipt {
                range_id,
                output_path: committed.path.clone(),
                volume_serial: committed.identity.volume_serial.clone(),
                file_id: committed.identity.file_id.clone(),
                sha256: sha256.clone(),
                size: committed.identity.size,
                plan_id: plan_id.clone(),
                edit_revision,
                committed_at: Timestamp::now(),
                verified_level: VerificationLevel::Standard,
                verified: true,
                source_sha256: source_sha256.clone(),
            };
            receipts
                .as_ref()
                .expect("receipts checked")
                .save(&receipt)
                .map_err(|e| std::io::Error::other(e.to_string()))
        };
        let committed = transaction.commit(if receipts.is_some() {
            Some(&mut persist_record)
        } else {
            None
        });
        let committed = match committed {
            Ok(committed) => committed,
            Err(error) => {
                return abort_and_return(
                    transaction,
                    failed(
                        clip,
                        error_codes::IO_ERROR,
                        truncate(&format!("ファイル操作に失敗しました: {error}")),
                    ),
                );
            }
        };

        if partial_identity.size != committed.identity.size
            && let Some(progress) = progress
        {
            progress(ExportProgress {
                stage: ExportStage::Committing,
                clip: Some(ExportClipProgress {
                    ordinal: index as i32 + 1,
                    total: total as i32,
                    stage: ExportStage::Committing,
                    output_file_name: clip.output_file_name.clone(),
                    fraction: None,
                }),
                message: Some(format!(
                    "注意: rename の前後でサイズが変わりました（{} -> {}）",
                    partial_identity.size, committed.identity.size
                )),
            });
        }

        if let Some(progress) = progress {
            progress(clip_progress(
                ExportStage::Completed,
                clip,
                index,
                total,
                None,
            ));
        }
        ExportClipResult {
            range_id: clip.range_id,
            output_path: committed.path,
            succeeded: true,
            size: committed.identity.size,
            verification: Some(report),
            error_code: None,
            error_message: None,
            audio_priming_mode: None,
            effective_clip: None,
        }
    }

    /// 1 クリップを保存する。先行パケット保持が指定されていれば 2 入力で試し、
    /// 保存か検証が不合格なら単一入力経路（従来の合格方式）へ戻して保存を成立させる。
    #[allow(clippy::too_many_arguments)]
    fn export_clip_with_priming_fallback(
        &self,
        plan: &ExportPlan,
        clip: &ExportClip,
        source_probe: &FfprobeDocument,
        priming_audio: &HashMap<i32, PrimingAudioSource>,
        priming_unavailable: Option<&str>,
        index: usize,
        total: usize,
        progress: Option<&ProgressReporter>,
        cancel: &CancelToken,
    ) -> ExportClipResult {
        let empty: HashMap<i32, PrimingAudioSource> = HashMap::new();
        if !requires_audio_priming_clip(clip) {
            self.audio_priming_routes
                .lock()
                .unwrap()
                .insert(clip.range_id, AudioPrimingRoute::NotRequested);
            return self.export_clip(
                plan,
                clip,
                source_probe,
                &empty,
                index,
                total,
                progress,
                cancel,
            );
        }

        let single_input_clip = without_audio_priming(clip);
        // ネイティブ mux は先行パケットを元動画から直接書くので音声のみの複製を待たない。
        // （mux の前提が合わず ffmpeg 経路に落ちた場合は検証で不合格になり、
        // 単一入力へ戻る。手順は増えるが保存は成立する）
        let priming_ready =
            !priming_audio.is_empty() || self.write_mode == ExportWriteMode::NativeMux;
        if priming_unavailable.is_some() || !priming_ready {
            if let Some(progress) = progress {
                progress(clip_message(
                    ExportStage::Preparing,
                    clip,
                    index,
                    total,
                    format!(
                        "先行パケットは保持せず単一入力で保存します{}",
                        priming_unavailable
                            .map(|m| format!(": {m}"))
                            .unwrap_or_default()
                    ),
                ));
            }
            let mut fallback = self.export_clip(
                plan,
                &single_input_clip,
                source_probe,
                &empty,
                index,
                total,
                progress,
                cancel,
            );
            if fallback.succeeded {
                self.audio_priming_routes
                    .lock()
                    .unwrap()
                    .insert(clip.range_id, AudioPrimingRoute::FallbackSingleInput);
                fallback.effective_clip = Some(single_input_clip);
            }
            return fallback;
        }

        let primed = self.export_clip(
            plan,
            clip,
            source_probe,
            priming_audio,
            index,
            total,
            progress,
            cancel,
        );
        if primed.succeeded {
            self.audio_priming_routes
                .lock()
                .unwrap()
                .insert(clip.range_id, AudioPrimingRoute::PrimingUsed);
            return primed;
        }
        if primed.error_code.as_deref() == Some(error_codes::CANCELLED) {
            return primed;
        }

        // 2 入力では合格しなかった（時間制御が合わない素材など）。保存を失敗させず現行方式へ戻す。
        if let Some(progress) = progress {
            progress(clip_message(
                ExportStage::Preparing,
                clip,
                index,
                total,
                format!(
                    "先行パケット保持では合格しなかったため単一入力へ戻します: {}",
                    primed.error_message.clone().unwrap_or_default()
                ),
            ));
        }
        let mut retried = self.export_clip(
            plan,
            &single_input_clip,
            source_probe,
            &empty,
            index,
            total,
            progress,
            cancel,
        );
        if retried.succeeded {
            self.audio_priming_routes
                .lock()
                .unwrap()
                .insert(clip.range_id, AudioPrimingRoute::FallbackSingleInput);
            retried.effective_clip = Some(single_input_clip);
        }
        retried
    }
}

/// 計画が AAC の先行パケット物理保持を要求しているか。
pub fn requires_audio_priming_plan(plan: &ExportPlan) -> bool {
    plan.clips
        .iter()
        .any(|clip| clip.audio.iter().any(|audio| audio.priming_ordinal >= 0))
}

fn requires_audio_priming_clip(clip: &ExportClip) -> bool {
    clip.audio.iter().any(|audio| audio.priming_ordinal >= 0)
}

fn plan_priming_streams(plan: &ExportPlan) -> Vec<i32> {
    let mut streams: Vec<i32> = plan
        .clips
        .iter()
        .flat_map(|clip| &clip.audio)
        .filter(|audio| audio.priming_ordinal >= 0)
        .map(|audio| audio.stream_index)
        .collect();
    streams.sort_unstable();
    streams.dedup();
    streams
}

/// 先行パケットを要求しない形にしたクリップ（単一入力経路の検証・引数生成に使う）。
pub fn without_audio_priming(clip: &ExportClip) -> ExportClip {
    let mut clip = clip.clone();
    for audio in &mut clip.audio {
        audio.priming_ordinal = -1;
        audio.priming_pts = 0;
        audio.priming_is_presented = false;
    }
    clip
}

/// 元動画の編集情報が提示内容を変えている（AAC priming を隠している）場合、
/// こちらの先行パケット保持は前提が合わないため 2 入力を試さず単一入力経路へ回す。
/// MP4 以外や判定できない場合は試す（不合格なら戻す）。
fn describe_priming_unavailable(
    plan: &ExportPlan,
    source_probe: &FfprobeDocument,
) -> Option<String> {
    let table = sample_table::try_read(&plan.source.canonical_path)?;
    let audio_streams = source_probe.audio_streams();
    let audio_tracks = table.audio_tracks();
    for audio in plan
        .clips
        .iter()
        .flat_map(|clip| &clip.audio)
        .filter(|audio| audio.priming_ordinal >= 0)
    {
        let mut position = -1i32;
        for (index, stream) in audio_streams.iter().enumerate() {
            if stream.index == audio.stream_index {
                position = index as i32;
                break;
            }
        }
        if position < 0 || position as usize >= audio_tracks.len() {
            return None;
        }
        if table.has_no_op_edit_list(&audio_tracks[position as usize]) {
            continue;
        }
        return Some(
            "元動画の編集情報が提示範囲を変えているため、先行パケットは保持せず単一入力で保存します"
                .to_string(),
        );
    }
    None
}

fn delete_priming_audio(
    priming_audio: &HashMap<i32, PrimingAudioSource>,
    progress: Option<&ProgressReporter>,
) {
    for source in priming_audio.values() {
        try_delete(&source.path, progress);
    }
}

/// 一時ファイルの後始末。成功・失敗・キャンセルのいずれでも必ず呼ぶ。
/// 消せなかった場合は黙って捨てず、利用者に出せる形（進捗メッセージ）で残す。
fn try_delete(path: &str, progress: Option<&ProgressReporter>) {
    if let Err(error) = (|| -> std::io::Result<()> {
        if std::path::Path::new(path).exists() {
            std::fs::remove_file(path)?;
        }
        Ok(())
    })() && let Some(progress) = progress
    {
        progress(ExportProgress::preparing(Some(format!(
            "先行パケット保持用の一時ファイルを削除できませんでした（次回起動時に整理します）: {} / {error}",
            truncate(path)
        ))));
    }
}

/// ffmpeg の失敗理由を組み立てる。stderr の先頭（先頭数行）と末尾（要約）を両方出す。
fn describe_failure(run: &ExportProcessResult, stderr: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let head = run.standard_error_lines();
    if !head.is_empty() {
        parts.push(head.into_iter().take(3).collect::<Vec<_>>().join(" / "));
    } else if !stderr.is_empty() {
        parts.push(stderr.trim().to_string());
    }

    let tail = run.standard_error_tail_lines();
    if !tail.is_empty() {
        let tail_text = tail.join(" / ");
        if !parts.iter().any(|part| part.contains(&tail_text)) {
            parts.push(tail_text);
        }
    }

    if parts.is_empty() {
        "理由不明".to_string()
    } else {
        parts.join(" / ")
    }
}

/// 秒の文字列。10進10桁で丸め、開始は切り上げ・時間は切り下げる（境界の取り違えを防ぐ）。
/// C# は BigInteger で計算する。i128 で十分に収まる（scale=1e10 × ticks）。
pub fn format_seconds(ticks: i64, time_base: TimeBase, round_up: bool) -> String {
    const SCALE: i128 = 10_000_000_000;
    let numerator = ticks as i128 * time_base.numerator() as i128 * SCALE;
    let denominator = time_base.denominator() as i128;
    let mut scaled = if round_up {
        (numerator + denominator - 1) / denominator
    } else {
        numerator / denominator
    };
    if scaled < 0 {
        scaled = -scaled;
    }
    let whole = scaled / SCALE;
    let fraction = (scaled % SCALE) as i64;
    if fraction == 0 {
        return whole.to_string();
    }
    let fraction_text = format!("{fraction:010}");
    let fraction_text = fraction_text.trim_end_matches('0');
    format!("{whole}.{fraction_text}")
}

fn report_write_progress(
    line: &str,
    duration_seconds: f64,
    clip: &ExportClip,
    index: usize,
    total: usize,
    progress: Option<&ProgressReporter>,
) {
    let Some(progress) = progress else { return };
    let Some(separator) = line.find('=') else {
        return;
    };
    if separator == 0 {
        return;
    }
    let key = line[..separator].trim();
    let value = line[separator + 1..].trim();
    if key == "out_time_us"
        && let Ok(microseconds) = value.parse::<i64>()
    {
        let fraction = if duration_seconds <= 0.0 {
            None
        } else {
            Some((microseconds as f64 / 1_000_000.0 / duration_seconds).clamp(0.0, 0.999))
        };
        progress(clip_progress(
            ExportStage::Writing,
            clip,
            index,
            total,
            fraction,
        ));
    }
}

fn clip_progress(
    stage: ExportStage,
    clip: &ExportClip,
    index: usize,
    total: usize,
    fraction: Option<f64>,
) -> ExportProgress {
    ExportProgress {
        stage,
        clip: Some(ExportClipProgress {
            ordinal: index as i32 + 1,
            total: total as i32,
            stage,
            output_file_name: clip.output_file_name.clone(),
            fraction,
        }),
        message: None,
    }
}

fn clip_message(
    stage: ExportStage,
    clip: &ExportClip,
    index: usize,
    total: usize,
    message: String,
) -> ExportProgress {
    ExportProgress {
        stage,
        clip: Some(ExportClipProgress {
            ordinal: index as i32 + 1,
            total: total as i32,
            stage,
            output_file_name: clip.output_file_name.clone(),
            fraction: None,
        }),
        message: Some(message),
    }
}

/// 失敗結果（出力パスなし・検証レポートなし）。
fn failed(
    clip: &ExportClip,
    code: impl Into<String>,
    message: impl Into<String>,
) -> ExportClipResult {
    ExportClipResult {
        range_id: clip.range_id,
        output_path: String::new(),
        succeeded: false,
        size: 0,
        verification: None,
        error_code: Some(code.into()),
        error_message: Some(message.into()),
        audio_priming_mode: None,
        effective_clip: None,
    }
}

/// 失敗結果（検証レポートつき。検証で不合格になったとき）。
fn failed_with_report(
    clip: &ExportClip,
    report: cliptrim_core::VerificationReport,
    code: impl Into<String>,
    message: impl Into<String>,
) -> ExportClipResult {
    ExportClipResult {
        range_id: clip.range_id,
        output_path: String::new(),
        succeeded: false,
        size: 0,
        verification: Some(report),
        error_code: Some(code.into()),
        error_message: Some(message.into()),
        audio_priming_mode: None,
        effective_clip: None,
    }
}

fn not_started(clip: &ExportClip, code: &'static str, message: &str) -> ExportClipResult {
    failed(clip, code, message)
}

fn mark_all_cancelled(plan: &ExportPlan) -> Vec<ExportClipResult> {
    plan.clips
        .iter()
        .map(|clip| not_started(clip, error_codes::CANCELLED, "キャンセルされました"))
        .collect()
}

fn safe_abort(transaction: &mut dyn crate::export::contracts::ExportTransaction) {
    let _ = transaction.abort();
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= 400 {
        text.to_string()
    } else {
        format!("{}...", text.chars().take(400).collect::<String>())
    }
}
