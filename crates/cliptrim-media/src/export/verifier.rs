//! 保存出力の検証（C# `OutputVerifier.cs` の移植。technical-spec §9、design §9）。
//!
//! 物理格納の照合（ffprobe -ignore_editlist 1）と提示内容の照合（ffprobe 既定 =
//! 編集情報適用）を別経路で行い、片方だけで「保存 sample を把握した」と判断しない。
//!
//! 音声は plan の意味に従い、物理保存する ordinal 列（priming があれば先頭に足す）と
//! 提示対象列（first_ordinal から count 件）を別々に照合する。priming の非提示は
//! 提示列の先頭 PTS が「元PTS - 共通原点」であることで確認する。

use std::collections::HashMap;
use std::fs::File;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cliptrim_core::export_plan::{ExportClip, ExportPlan};
use cliptrim_core::time::rescale;
use cliptrim_core::{
    Timestamp, VerificationCheck, VerificationCheckCode, VerificationLevel, VerificationReport,
};

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::export::codec_config::{self, Mp4CodecConfig};
use crate::export::ffprobe::{ExportFfprobe, verification_tool_error};
use crate::export::output_packets;
use crate::export::packets::{ExportPacket, SourcePacketTable};
use crate::export::payload::{self, PayloadRange};
use crate::export::process::{DEFAULT_VERIFY_TIMEOUT, ExportProcessResult};
use crate::export::sample_table::{self, Mp4SampleTable, Mp4SampleTrack};
use crate::export::timings::{VerificationPhaseTiming, VerificationTimings};
use crate::native::NativeProbe;
use crate::probe::document::{FfprobeDocument, FfprobeStreamInfo};
use crate::tools::{MediaTool, MediaToolKind, MediaToolLocator, full_path};
use crate::win32::{self, Win32FileIdentity};

/// Detail に出す不一致内容の最大文字数。
pub const MAX_DETAIL_LENGTH: usize = 480;

mod plan;
use plan::build_no_residual_files_check;
pub(super) use plan::lock_source;

/// 同一の計画に含まれる出力を、元動画の全読みを1回にして照合する。
pub struct PlanVerification<'a> {
    verifier: &'a OutputVerifier,
    plan: &'a ExportPlan,
    source: Result<File, String>,
}

impl OutputVerifier {
    pub fn for_plan<'a>(&'a self, plan: &'a ExportPlan) -> PlanVerification<'a> {
        PlanVerification {
            verifier: self,
            plan,
            source: lock_source(plan),
        }
    }

    /// 1クリップ分の出力を検証する。
    pub fn verify(
        &self,
        plan: &ExportPlan,
        clip: &ExportClip,
        output_path: &str,
        level: VerificationLevel,
        cancel: &CancelToken,
    ) -> MediaResult<VerificationReport> {
        self.for_plan(plan).verify(clip, output_path, level, cancel)
    }
}

impl PlanVerification<'_> {
    pub fn verify(
        &self,
        clip: &ExportClip,
        output_path: &str,
        level: VerificationLevel,
        cancel: &CancelToken,
    ) -> MediaResult<VerificationReport> {
        if let Err(message) = &self.source {
            return Ok(self.verifier.build_report(
                level,
                vec![check(
                    VerificationCheckCode::PlanMatch,
                    false,
                    message.clone(),
                    0,
                )],
            ));
        }
        self.verifier
            .verify_locked(self.plan, clip, output_path, level, cancel)
    }
}

/// 保存出力の検証（C# `OutputVerifier`）。
pub struct OutputVerifier {
    locator: Arc<MediaToolLocator>,
    ffprobe: ExportFfprobe,
    force_ffprobe_packet_read: bool,
    /// 元動画の probe 結果の控え（パス + ファイル実体が鍵。上限付き LRU）。
    source_probe_cache: Mutex<SourceEntityCache<FfprobeDocument>>,
    source_packet_cache: Mutex<SourceEntityCache<Arc<SourcePacketTable>>>,
    tool: Mutex<ToolState>,
    last_timings: Mutex<Vec<VerificationPhaseTiming>>,
    last_elapsed_ms: Mutex<i64>,
    last_source_packet_source: Mutex<String>,
}

#[derive(Default)]
struct ToolState {
    ffmpeg_tool: Option<MediaTool>,
    tool_version: String,
}

impl OutputVerifier {
    pub fn new(locator: MediaToolLocator) -> Self {
        Self::with_options(locator, false)
    }

    /// `force_ffprobe_packet_read` を true にすると、元動画のパケット列を
    /// moov のサンプル表から読む高速経路を使わず ffprobe -show_packets で読む。
    pub fn with_options(locator: MediaToolLocator, force_ffprobe_packet_read: bool) -> Self {
        let locator = Arc::new(locator);
        Self {
            ffprobe: ExportFfprobe::new(locator.clone(), None),
            locator,
            force_ffprobe_packet_read,
            source_probe_cache: Mutex::new(SourceEntityCache::new()),
            source_packet_cache: Mutex::new(SourceEntityCache::new()),
            tool: Mutex::new(ToolState::default()),
            last_timings: Mutex::new(Vec::new()),
            last_elapsed_ms: Mutex::new(0),
            last_source_packet_source: Mutex::new(String::new()),
        }
    }

    /// 検証に使ったツールの表示（レポートに埋める）。
    pub fn tool_version(&self) -> String {
        self.tool.lock().unwrap().tool_version.clone()
    }

    /// 直近の `verify` の段階別所要（ミリ秒）。合否の判定には使わない。
    pub fn last_phase_timings(&self) -> Vec<VerificationPhaseTiming> {
        self.last_timings.lock().unwrap().clone()
    }

    /// 直近の `verify` の壁時計（ミリ秒）。
    pub fn last_elapsed_milliseconds(&self) -> i64 {
        *self.last_elapsed_ms.lock().unwrap()
    }

    /// 直近に元動画のパケット列をどこから読んだか（診断用）。
    /// "mp4-sample-table" は moov のサンプル表、"ffprobe" は ffprobe -show_packets 経路。
    pub fn last_source_packet_source(&self) -> String {
        self.last_source_packet_source.lock().unwrap().clone()
    }

    /// 呼び出し元で計画全体の元動画を保持済みの場合は再ハッシュを省く。
    pub(super) fn verify_locked(
        &self,
        plan: &ExportPlan,
        clip: &ExportClip,
        output_path: &str,
        level: VerificationLevel,
        cancel: &CancelToken,
    ) -> MediaResult<VerificationReport> {
        let timings = VerificationTimings::new();
        let mut checks = Vec::new();
        let total_start = Instant::now();
        let report = self.verify_core(
            plan,
            clip,
            output_path,
            level,
            &mut checks,
            &timings,
            cancel,
        );
        let elapsed = total_start.elapsed().as_millis() as i64;
        *self.last_elapsed_ms.lock().unwrap() = elapsed;
        let mut items = timings.items();
        items.push(VerificationPhaseTiming {
            name: "合計".to_string(),
            milliseconds: elapsed as f64,
        });
        *self.last_timings.lock().unwrap() = items;
        report
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_core(
        &self,
        plan: &ExportPlan,
        clip: &ExportClip,
        output_path: &str,
        level: VerificationLevel,
        checks: &mut Vec<VerificationCheck>,
        timings: &VerificationTimings,
        cancel: &CancelToken,
    ) -> MediaResult<VerificationReport> {
        timings.measure("ツール解決", || self.ensure_tools(cancel))?;

        if !std::path::Path::new(output_path).is_file() {
            checks.push(check(
                VerificationCheckCode::OutputExists,
                false,
                format!("出力ファイルがありません: {output_path}"),
                0,
            ));
            return Ok(self.build_report(level, checks.clone()));
        }

        let output_identity =
            timings.measure("出力のファイル実体", || win32::read(output_path));
        let output_identity = match output_identity {
            Ok(identity) => {
                checks.push(check(
                    VerificationCheckCode::OutputExists,
                    true,
                    format!(
                        "存在 size={} volume={} fileId={}",
                        identity.size, identity.volume_serial, identity.file_id
                    ),
                    0,
                ));
                Some(identity)
            }
            Err(error) => {
                checks.push(check(
                    VerificationCheckCode::OutputExists,
                    false,
                    format!("出力ファイルを開けません: {error}"),
                    0,
                ));
                return Ok(self.build_report(level, checks.clone()));
            }
        };

        checks.push(build_output_identity_check(
            plan,
            output_path,
            output_identity.as_ref(),
        ));

        // 元動画と出力の解析は互いに独立なので同時に走らせる。
        struct SourceOut {
            probe: FfprobeDocument,
            table: Arc<SourcePacketTable>,
        }
        struct OutputOut {
            probe: FfprobeDocument,
            physical: Vec<ExportPacket>,
            presented: Vec<ExportPacket>,
        }
        let source_path = plan.source.canonical_path.clone();
        let pair = std::thread::scope(|scope| {
            let source_task = scope.spawn(|| -> MediaResult<SourceOut> {
                let probe = timings.measure("元動画の解析", || {
                    self.get_source_probe(&source_path, cancel)
                })?;
                let table = timings.measure("元動画のパケット列", || {
                    self.get_source_packets(&source_path, &probe, cancel)
                })?;
                Ok(SourceOut { probe, table })
            });
            let output_task = scope.spawn(|| -> MediaResult<OutputOut> {
                let probe = timings.measure("出力の解析", || {
                    self.read_document(output_path, cancel)
                })?;
                let physical = timings.measure("出力の物理パケット", || {
                    self.read_output_packets(output_path, true, cancel)
                })?;
                let presented = timings.measure("出力の提示パケット", || {
                    self.read_output_packets(output_path, false, cancel)
                })?;
                Ok(OutputOut {
                    probe,
                    physical,
                    presented,
                })
            });
            let source = source_task
                .join()
                .map_err(|_| MediaError::tool("解析スレッドが失敗しました"))??;
            let output = output_task
                .join()
                .map_err(|_| MediaError::tool("解析スレッドが失敗しました"))??;
            Ok::<_, MediaError>((source, output))
        });

        let (source, output) = match pair {
            Ok(pair) => pair,
            Err(error) => {
                if error.is_cancelled() {
                    return Err(error);
                }
                checks.push(check(
                    VerificationCheckCode::PlanMatch,
                    false,
                    format!(
                        "元動画または出力を解析できません: {}",
                        truncate(&error.to_string())
                    ),
                    0,
                ));
                add_unavailable(
                    checks,
                    "解析失敗",
                    &[
                        VerificationCheckCode::VideoPayload,
                        VerificationCheckCode::AudioPayload,
                        VerificationCheckCode::VideoTimestamps,
                        VerificationCheckCode::AudioTimestamps,
                        VerificationCheckCode::CodecConfig,
                        VerificationCheckCode::GeometryAndColor,
                        VerificationCheckCode::AudioFormat,
                        VerificationCheckCode::BoundaryDecode,
                        VerificationCheckCode::FrameCount,
                        VerificationCheckCode::NoResidualFiles,
                    ],
                );
                return Ok(self.build_report(level, checks.clone()));
            }
        };

        let source_probe = &source.probe;
        let source_table = &source.table;
        let output_probe = &output.probe;
        let output_video = output_probe.primary_video();
        let physical_video = filter(output_video, &output.physical);
        let presented_video = filter(output_video, &output.presented);
        let output_audio = output_probe.audio_streams();
        let physical_audio: Vec<Vec<ExportPacket>> = output_audio
            .iter()
            .map(|stream| filter(Some(*stream), &output.physical))
            .collect();
        let presented_audio: Vec<Vec<ExportPacket>> = output_audio
            .iter()
            .map(|stream| filter(Some(*stream), &output.presented))
            .collect();

        let source_handle = try_open_read(&plan.source.canonical_path);
        let output_handle = try_open_read(output_path);

        // 復号は出力だけに依存するので先に始め、payload 照合の待ち時間に重ねる。
        // Strong は全復号 1 回で「エラー0」「フレーム数」「先頭単独復号」をまとめて判定する。
        checks.push(build_plan_match_check(
            plan,
            clip,
            output_path,
            output_probe,
        ));

        let video_payload = Mutex::new(None);
        let audio_payload = Mutex::new(None);
        let decode = Mutex::new(None);
        let structural_cell = Mutex::new(Vec::new());
        let source_table_ref = &**source_table;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let phase = if level == VerificationLevel::Strong {
                    "全復号"
                } else {
                    "先頭単独復号"
                };
                let result = timings.measure(phase, || self.run_decode(output_path, level, cancel));
                *decode.lock().unwrap() = Some(result);
            });
            scope.spawn(|| {
                let result = timings.measure("映像 payload 照合", || {
                    build_video_payload_check(
                        clip,
                        source_table_ref,
                        &physical_video,
                        source_handle.as_ref(),
                        output_handle.as_ref(),
                    )
                });
                *video_payload.lock().unwrap() = Some(result);
            });
            scope.spawn(|| {
                let result = timings.measure("音声 payload 照合", || {
                    build_audio_payload_check(
                        clip,
                        source_table_ref,
                        &physical_audio,
                        source_handle.as_ref(),
                        output_handle.as_ref(),
                    )
                });
                *audio_payload.lock().unwrap() = Some(result);
            });

            // payload 照合（重い）を走らせている間に、時刻・設定の照合（軽い）を済ませる。
            let structural_start = Instant::now();
            let structural = vec![
                build_video_timestamp_check(clip, source_table_ref, &presented_video),
                build_audio_timestamp_check(clip, source_probe, source_table_ref, &presented_audio),
                build_codec_config_check(
                    clip,
                    source_probe,
                    output_probe,
                    &plan.source.canonical_path,
                    output_path,
                ),
                build_geometry_and_color_check(clip, source_probe, output_probe),
                build_audio_format_check(clip, source_probe, output_probe),
            ];
            timings.record(
                "時刻・設定の照合",
                structural_start.elapsed().as_secs_f64() * 1000.0,
            );
            *structural_cell.lock().unwrap() = structural;
        });

        checks.push(video_payload.into_inner().unwrap().unwrap());
        checks.push(audio_payload.into_inner().unwrap().unwrap());
        checks.extend(structural_cell.into_inner().unwrap());

        let decode = decode.into_inner().unwrap().unwrap()?;
        checks.push(build_boundary_decode_check(
            clip,
            &physical_video,
            &presented_video,
            &decode,
            level,
        ));
        checks.push(build_frame_count_check(
            clip,
            &presented_video,
            level,
            &decode,
        ));
        checks.push(build_no_residual_files_check(clip, output_path));
        if level == VerificationLevel::Strong {
            checks.push(build_full_decode_check(clip, &decode));
        }

        Ok(self.build_report(level, checks.clone()))
    }

    /// plan を持たない出力の構造検証（出力先だけを指定された場合）。
    /// パケット照合はできないため合格にはしない。
    pub fn verify_structure(
        &self,
        output_path: &str,
        level: VerificationLevel,
        cancel: &CancelToken,
    ) -> MediaResult<VerificationReport> {
        self.ensure_tools(cancel)?;
        let mut checks = Vec::new();
        if !std::path::Path::new(output_path).is_file() {
            checks.push(check(
                VerificationCheckCode::OutputExists,
                false,
                format!("出力ファイルがありません: {output_path}"),
                0,
            ));
            return Ok(self.build_report(level, checks));
        }

        match win32::read(output_path) {
            Ok(identity) => checks.push(check(
                VerificationCheckCode::OutputExists,
                true,
                format!("存在 size={}", identity.size),
                0,
            )),
            Err(error) => {
                checks.push(check(
                    VerificationCheckCode::OutputExists,
                    false,
                    error.to_string(),
                    0,
                ));
                return Ok(self.build_report(level, checks));
            }
        }

        let (output_probe, physical_packets, presented_packets) = match (|| -> MediaResult<_> {
            let probe = self.read_document(output_path, cancel)?;
            let physical = self.read_output_packets(output_path, true, cancel)?;
            let presented = self.read_output_packets(output_path, false, cancel)?;
            Ok((probe, physical, presented))
        })() {
            Ok((probe, physical, presented)) => (probe, physical, presented),
            Err(error) => {
                if error.is_cancelled() {
                    return Err(error);
                }
                checks.push(check(
                    VerificationCheckCode::BoundaryDecode,
                    false,
                    format!("出力を解析できません: {}", truncate(&error.to_string())),
                    0,
                ));
                return Ok(self.build_report(level, checks));
            }
        };

        let video = output_probe.primary_video();
        let physical_video = filter(video, &physical_packets);
        let presented_video = filter(video, &presented_packets);
        checks.push(check(
            VerificationCheckCode::PlanMatch,
            false,
            "plan が指定されていないため、パケット照合は未実施です",
            0,
        ));

        let first_key = !physical_video.is_empty() && physical_video[0].is_key();
        let decode = self.run_ffmpeg(
            &[
                "-i".to_string(),
                output_path.to_string(),
                "-frames:v".to_string(),
                "1".to_string(),
                "-f".to_string(),
                "null".to_string(),
                "-".to_string(),
            ],
            cancel,
        )?;
        let decode_errors = decode.standard_error_lines().len();
        checks.push(check(
            VerificationCheckCode::BoundaryDecode,
            first_key && decode.succeeded() && decode_errors == 0,
            format!(
                "先頭キーフレーム={first_key}、先頭単独復号エラー={decode_errors}、フレーム数={}",
                presented_video.len()
            ),
            if first_key && decode.succeeded() && decode_errors == 0 {
                0
            } else {
                1
            },
        ));

        if level == VerificationLevel::Strong {
            let full = self.run_ffmpeg(
                &[
                    "-i".to_string(),
                    output_path.to_string(),
                    "-f".to_string(),
                    "null".to_string(),
                    "-".to_string(),
                ],
                cancel,
            )?;
            let errors = full.standard_error_lines().len();
            checks.push(check(
                VerificationCheckCode::FullDecode,
                full.succeeded() && errors == 0,
                format!("全復号エラー={errors}"),
                errors as i64,
            ));
        }

        Ok(self.build_report(level, checks))
    }

    /// ツールの版をレポート用に控える。ffmpeg/ffprobe はフォールバック経路で
    /// だけ使うので、見つからなくても検証自体は始められる（必要になった時点で
    /// 解決に失敗した場合はその経路のエラーになる）。
    fn ensure_tools(&self, cancel: &CancelToken) -> MediaResult<()> {
        if !self.tool.lock().unwrap().tool_version.is_empty() {
            return Ok(());
        }
        let ffmpeg = self.locator.resolve(MediaToolKind::Ffmpeg, cancel).ok();
        let ffprobe = self.ffprobe.resolve(cancel).ok();
        let mut tool = self.tool.lock().unwrap();
        tool.ffmpeg_tool = ffmpeg.clone();
        tool.tool_version = match (ffmpeg, ffprobe) {
            (Some(ffmpeg), Some(ffprobe)) => {
                format!("ffmpeg {} / ffprobe {}", ffmpeg.version, ffprobe.version)
            }
            (Some(ffmpeg), None) => format!("ffmpeg {}", ffmpeg.version),
            (None, Some(ffprobe)) => format!("ffprobe {}", ffprobe.version),
            (None, None) => "native".to_string(),
        };
        Ok(())
    }

    fn get_ffmpeg(&self, cancel: &CancelToken) -> MediaResult<MediaTool> {
        if let Some(tool) = self.tool.lock().unwrap().ffmpeg_tool.clone() {
            return Ok(tool);
        }
        let tool = self.locator.resolve(MediaToolKind::Ffmpeg, cancel)?;
        self.tool.lock().unwrap().ffmpeg_tool = Some(tool.clone());
        Ok(tool)
    }

    /// mp4 の document を読む。ネイティブ probe を先に試し、扱えない
    /// 入力だけ ffprobe へ戻す（ffprobe 実行ファイルが無ければネイティブの
    /// エラーがそのまま返る）。
    fn read_document(&self, path: &str, cancel: &CancelToken) -> MediaResult<FfprobeDocument> {
        match NativeProbe::new().probe_document(path) {
            Ok(outcome) => Ok(outcome.document),
            Err(native_error) => match self.ffprobe.get_document(path, cancel) {
                Ok(document) => Ok(document),
                Err(_) => Err(native_error),
            },
        }
    }

    fn get_source_probe(
        &self,
        source_path: &str,
        cancel: &CancelToken,
    ) -> MediaResult<FfprobeDocument> {
        let identity = win32::try_read(source_path);
        {
            let mut cache = self.source_probe_cache.lock().unwrap();
            if let Some(identity) = &identity
                && let Some(cached) = cache.try_get(source_path, identity)
            {
                return Ok(cached);
            }
        }
        match self.read_document(source_path, cancel) {
            Ok(document) => {
                let mut cache = self.source_probe_cache.lock().unwrap();
                if let Some(identity) = &identity {
                    cache.set(source_path, identity, document.clone());
                } else {
                    cache.remove(source_path);
                }
                Ok(document)
            }
            Err(error) => {
                self.source_probe_cache.lock().unwrap().remove(source_path);
                Err(error)
            }
        }
    }

    fn get_source_packets(
        &self,
        source_path: &str,
        probe: &FfprobeDocument,
        cancel: &CancelToken,
    ) -> MediaResult<Arc<SourcePacketTable>> {
        let identity = win32::try_read(source_path);
        {
            let mut cache = self.source_packet_cache.lock().unwrap();
            if let Some(identity) = &identity
                && let Some(cached) = cache.try_get(source_path, identity)
            {
                return Ok(cached);
            }
        }
        match self.read_source_packets(source_path, probe, cancel) {
            Ok(table) => {
                let table = Arc::new(table);
                let mut cache = self.source_packet_cache.lock().unwrap();
                if let Some(identity) = &identity {
                    cache.set(source_path, identity, table.clone());
                } else {
                    cache.remove(source_path);
                }
                Ok(table)
            }
            Err(error) => {
                self.source_packet_cache.lock().unwrap().remove(source_path);
                Err(error)
            }
        }
    }

    /// 元動画のパケット列。MP4 は moov のサンプル表から直接読む
    /// 出力のパケット列を読む。moov のサンプル表からネイティブに組み立て、
    /// 前提が合わなければ ffprobe -show_packets へ戻す。
    fn read_output_packets(
        &self,
        output_path: &str,
        ignore_edit_list: bool,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<ExportPacket>> {
        if !self.force_ffprobe_packet_read
            && let Some(packets) = output_packets::try_read_packets(output_path, ignore_edit_list)
        {
            return Ok(packets);
        }
        self.ffprobe
            .read_packets(output_path, false, ignore_edit_list, cancel)
    }

    /// （ffprobe -show_packets は全 payload を read するため遅い）。
    /// サンプル表を使えない・probe と整合しない場合は ffprobe 経路へ戻す。
    fn read_source_packets(
        &self,
        source_path: &str,
        probe: &FfprobeDocument,
        cancel: &CancelToken,
    ) -> MediaResult<SourcePacketTable> {
        if !self.force_ffprobe_packet_read
            && let Some(table) = try_read_source_packets_from_mp4(source_path, probe)
        {
            *self.last_source_packet_source.lock().unwrap() = "mp4-sample-table".to_string();
            return Ok(table);
        }
        *self.last_source_packet_source.lock().unwrap() = "ffprobe".to_string();
        let packets = self
            .ffprobe
            .read_packets(source_path, false, false, cancel)?;
        Ok(SourcePacketTable::from_packets(packets))
    }

    /// ffmpeg 実行（検証用）。引数は tailArguments のみ渡す。
    fn run_ffmpeg(
        &self,
        tail_arguments: &[String],
        cancel: &CancelToken,
    ) -> MediaResult<ExportProcessResult> {
        let ffmpeg = self.get_ffmpeg(cancel)?;
        let mut arguments = vec![
            "-hide_banner".to_string(),
            "-nostdin".to_string(),
            "-v".to_string(),
            "error".to_string(),
        ];
        arguments.extend(tail_arguments.iter().cloned());
        let result = crate::export::process::run(
            &ffmpeg.executable_path,
            &arguments,
            None,
            None,
            Some(DEFAULT_VERIFY_TIMEOUT),
            cancel,
            true,
        )
        .map_err(|error| match error {
            MediaError::Cancelled => error,
            other => verification_tool_error(other.to_string(), ""),
        })?;
        if result.timed_out {
            return Err(verification_tool_error(
                format!(
                    "ffmpeg が {} 分以内に終了しませんでした（検証対象が壊れている可能性があります）",
                    DEFAULT_VERIFY_TIMEOUT.as_secs() / 60
                ),
                &result.standard_error,
            ));
        }
        if result.canceled {
            return Err(MediaError::Cancelled);
        }
        Ok(result)
    }

    /// 復号の入口。まずネイティブ復号（rust_h265）を試し、扱えない
    /// ストリームなら ffmpeg 経路へ戻す（docs/rust-migration-research.md §2 段階 3）。
    /// ネイティブ経路では映像だけを復号する。音声は payload 照合で
    /// バイト一致が確認済みのため、復号の追加価値はほぼ無い（実装記録参照）。
    fn run_decode(
        &self,
        output_path: &str,
        level: VerificationLevel,
        cancel: &CancelToken,
    ) -> MediaResult<DecodeRunOutcome> {
        let full = level == VerificationLevel::Strong;
        let limit = if full { usize::MAX } else { 1 };
        // Strong の全復号はキーフレーム境界で並列化する。区間の数え合わせが
        // 直列と変わらないことは実素材で検証済み（implementation-notes）。
        let native = if full {
            crate::export::hevc_decode::decode_video_samples_parallel(output_path, 0, limit, cancel)
                .or_else(|| {
                    crate::export::hevc_decode::decode_video_samples(output_path, 0, limit, cancel)
                })
        } else {
            crate::export::hevc_decode::decode_video_samples(output_path, 0, limit, cancel)
        };
        if let Some(outcome) = native {
            return Ok(DecodeRunOutcome {
                result: None,
                frame_count: outcome.frames as i64,
                elapsed_ms: outcome.elapsed_ms,
                error: None,
                native_errors: Some(outcome.errors as i64),
            });
        }
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
        // ネイティブで扱えないストリームは ffmpeg 経路へ。
        if full {
            self.run_full_decode(output_path, cancel)
        } else {
            self.run_ffmpeg_raw(
                &[
                    "-i".to_string(),
                    output_path.to_string(),
                    "-frames:v".to_string(),
                    "1".to_string(),
                    "-f".to_string(),
                    "null".to_string(),
                    "-".to_string(),
                ],
                cancel,
            )
        }
    }

    /// 全復号。エラー行とフレーム数を 1 回の復号で同時に得る。
    /// 中止だけは `Err` で返し、それ以外の失敗は outcome の error に入れる
    /// （C# の OperationCanceledException だけ再スローするのと同じ）。
    fn run_full_decode(
        &self,
        output_path: &str,
        cancel: &CancelToken,
    ) -> MediaResult<DecodeRunOutcome> {
        let started = Instant::now();
        let result = self.run_ffmpeg(
            &[
                "-i".to_string(),
                output_path.to_string(),
                "-f".to_string(),
                "null".to_string(),
                "-".to_string(),
                "-progress".to_string(),
                "pipe:1".to_string(),
            ],
            cancel,
        );
        let elapsed = started.elapsed().as_millis() as i64;
        match result {
            Ok(run) => Ok(DecodeRunOutcome {
                frame_count: parse_progress_frame_count(&run.standard_output),
                elapsed_ms: elapsed,
                error: None,
                native_errors: None,
                result: Some(run),
            }),
            Err(error) if error.is_cancelled() => Err(error),
            Err(error) => Ok(DecodeRunOutcome {
                result: None,
                frame_count: -1,
                elapsed_ms: elapsed,
                error: Some(error.to_string()),
                native_errors: None,
            }),
        }
    }

    /// 先頭 1 フレームだけの復号（Standard の境界確認）。
    fn run_ffmpeg_raw(
        &self,
        tail_arguments: &[String],
        cancel: &CancelToken,
    ) -> MediaResult<DecodeRunOutcome> {
        let started = Instant::now();
        let result = self.run_ffmpeg(tail_arguments, cancel);
        let elapsed = started.elapsed().as_millis() as i64;
        match result {
            Ok(run) => Ok(DecodeRunOutcome {
                result: Some(run),
                frame_count: -1,
                elapsed_ms: elapsed,
                error: None,
                native_errors: None,
            }),
            Err(error) if error.is_cancelled() => Err(error),
            Err(error) => Ok(DecodeRunOutcome {
                result: None,
                frame_count: -1,
                elapsed_ms: elapsed,
                error: Some(error.to_string()),
                native_errors: None,
            }),
        }
    }

    fn build_report(
        &self,
        level: VerificationLevel,
        checks: Vec<VerificationCheck>,
    ) -> VerificationReport {
        VerificationReport {
            completed_at: Timestamp::now(),
            level,
            passed: !checks.is_empty() && checks.iter().all(|check| check.passed),
            checks,
            tool_name: "ffmpeg/ffprobe".to_string(),
            tool_version: self.tool_version(),
        }
    }
}

/// 元動画の解析結果をファイル実体つきで保持する上限付き LRU（C# `SourceEntityCache`）。
/// 鍵はパス＋ファイル実体。同じパスでも実体が変わればヒットしない。
/// 上限を超えると最後に使った時点が最も古いものから外す。
struct SourceEntityCache<T> {
    capacity: usize,
    /// 先頭が最新。
    order: std::collections::VecDeque<(String, Win32FileIdentity, T)>,
}

impl<T: Clone> SourceEntityCache<T> {
    const DEFAULT_CAPACITY: usize = 4;

    fn new() -> Self {
        Self {
            capacity: Self::DEFAULT_CAPACITY,
            order: std::collections::VecDeque::new(),
        }
    }

    /// 同じ実体の控えがあれば取り出す（最後に使った時点を更新する）。
    fn try_get(&mut self, key: &str, identity: &Win32FileIdentity) -> Option<T> {
        let position = self
            .order
            .iter()
            .position(|(k, i, _)| k.eq_ignore_ascii_case(key) && same_entity(i, identity))?;
        let entry = self.order.remove(position)?;
        self.order.push_front(entry.clone());
        Some(entry.2)
    }

    /// 控えを登録する。同じキーの古い実体は置き換え、上限を超えると最古から外す。
    fn set(&mut self, key: &str, identity: &Win32FileIdentity, value: T) {
        self.remove(key);
        self.order
            .push_front((key.to_string(), identity.clone(), value));
        while self.order.len() > self.capacity {
            self.order.pop_back();
        }
    }

    fn remove(&mut self, key: &str) {
        self.order.retain(|(k, _, _)| !k.eq_ignore_ascii_case(key));
    }
}

/// 同じファイル実体か（ボリューム通し番号・ファイル ID・サイズ・更新時刻）。
fn same_entity(left: &Win32FileIdentity, right: &Win32FileIdentity) -> bool {
    left.volume_serial
        .eq_ignore_ascii_case(&right.volume_serial)
        && left.file_id.eq_ignore_ascii_case(&right.file_id)
        && left.size == right.size
        && left.last_write_utc_ticks == right.last_write_utc_ticks
}

/// moov のサンプル表から元動画のパケット列を作る。probe の nb_frames・time_base・
/// duration と一致したときだけ使う（一致しなければ ffprobe 経路へ戻す）。
fn try_read_source_packets_from_mp4(
    source_path: &str,
    probe: &FfprobeDocument,
) -> Option<SourcePacketTable> {
    let table = sample_table::try_read_with_delay(source_path)?;

    let video_streams = probe.video_streams();
    let audio_streams = probe.audio_streams();
    if table.video_tracks().len() != video_streams.len()
        || table.audio_tracks().len() != audio_streams.len()
    {
        return None;
    }

    let mut mapping: HashMap<i32, Arc<Mp4SampleTrack>> = HashMap::new();
    if !map_tracks(&video_streams, &table.video_tracks(), &table, &mut mapping) {
        return None;
    }
    if !map_tracks(&audio_streams, &table.audio_tracks(), &table, &mut mapping) {
        return None;
    }
    Some(SourcePacketTable::from_sample_tracks(mapping))
}

fn map_tracks(
    streams: &[&FfprobeStreamInfo],
    tracks: &[Arc<Mp4SampleTrack>],
    table: &Mp4SampleTable,
    mapping: &mut HashMap<i32, Arc<Mp4SampleTrack>>,
) -> bool {
    for (index, stream) in streams.iter().enumerate() {
        let track = &tracks[index];
        // 編集情報が提示範囲を変える場合は ffprobe のパケット列と一致しないので高速経路を使わない。
        if !table.has_no_op_edit_list(track) {
            return false;
        }
        if track.sample_count() == 0 {
            return false;
        }
        if stream.time_base.numerator() != 1 || stream.time_base.denominator() != track.time_scale {
            return false;
        }
        if let Some(frame_count) = stream.frame_count
            && frame_count != track.sample_count() as i64
        {
            return false;
        }
        if let Some(start_pts) = stream.start_pts
            && start_pts != track.sample_at(0).pts
        {
            return false;
        }
        let last = track.last_sample();
        if let Some(duration_ticks) = stream.duration_ticks
            && duration_ticks != last.dts - track.sample_at(0).dts + i64::from(last.duration)
        {
            return false;
        }
        mapping.insert(stream.index, track.clone());
    }
    true
}

fn filter(stream: Option<&FfprobeStreamInfo>, packets: &[ExportPacket]) -> Vec<ExportPacket> {
    match stream {
        None => Vec::new(),
        Some(stream) => packets
            .iter()
            .filter(|packet| packet.stream_index == stream.index)
            .cloned()
            .collect(),
    }
}

fn check(
    code: VerificationCheckCode,
    passed: bool,
    detail: impl Into<String>,
    mismatch_count: i64,
) -> VerificationCheck {
    let mut check = VerificationCheck::new(code, passed, detail);
    check.mismatch_count = mismatch_count;
    check
}

fn add_unavailable(
    checks: &mut Vec<VerificationCheck>,
    reason: &str,
    codes: &[VerificationCheckCode],
) {
    for &code in codes {
        checks.push(VerificationCheck::new(
            code,
            false,
            format!("{reason}のため未実施"),
        ));
    }
}

fn build_output_identity_check(
    plan: &ExportPlan,
    output_path: &str,
    output_identity: Option<&Win32FileIdentity>,
) -> VerificationCheck {
    let Some(identity) = output_identity else {
        return check(
            VerificationCheckCode::OutputIdentity,
            false,
            "出力のファイル実体を取得できません",
            0,
        );
    };

    let same_path = match (
        full_path(output_path),
        full_path(&plan.source.canonical_path),
    ) {
        (Ok(output), Ok(source)) => output
            .to_string_lossy()
            .eq_ignore_ascii_case(&source.to_string_lossy()),
        _ => false,
    };
    let same_file = identity
        .volume_serial
        .eq_ignore_ascii_case(&plan.source.volume_serial)
        && identity.file_id.eq_ignore_ascii_case(&plan.source.file_id);
    let passed = !same_path && !same_file;
    check(
        VerificationCheckCode::OutputIdentity,
        passed,
        if passed {
            format!(
                "出力と元動画は別実体 volume={} fileId={}",
                identity.volume_serial, identity.file_id
            )
        } else {
            "出力が元動画と同じ実体です".to_string()
        },
        0,
    )
}

fn build_plan_match_check(
    plan: &ExportPlan,
    clip: &ExportClip,
    _output_path: &str,
    output_probe: &FfprobeDocument,
) -> VerificationCheck {
    let mut problems = Vec::new();
    if clip.video.count != clip.video_frame_count {
        problems.push(format!(
            "plan のフレーム数不一致 Video.Count={} VideoFrameCount={}",
            clip.video.count, clip.video_frame_count
        ));
    }
    if clip.video_out_pts_exclusive <= clip.video_in_pts {
        problems.push("plan の映像区間が空です".to_string());
    }
    if uuid::Uuid::parse_str(&plan.plan_id).is_err() {
        problems.push("PlanId が Guid ではありません".to_string());
    }
    let video_streams = output_probe.video_streams();
    if video_streams.len() != 1 {
        problems.push(format!(
            "出力の映像トラック数が計画と一致しません 期待=1 出力={}",
            video_streams.len()
        ));
    }
    let audio_streams = output_probe.audio_streams();
    if audio_streams.len() != clip.audio.len() {
        problems.push(format!(
            "出力の音声トラック数が計画と一致しません 期待={} 出力={}",
            clip.audio.len(),
            audio_streams.len()
        ));
    }
    let other_streams = output_probe
        .streams
        .iter()
        .filter(|stream| !stream.is_video() && !stream.is_audio())
        .count();
    if other_streams != 0 {
        problems.push(format!(
            "出力に計画外の映像・音声以外のストリームがあります 件数={other_streams}"
        ));
    }

    for audio in &clip.audio {
        if audio.count <= 0 {
            problems.push(format!("音声選択が空です stream={}", audio.stream_index));
        }
        if audio.priming_is_presented {
            problems.push("priming が提示対象になっています".to_string());
        }
        if audio.priming_ordinal >= 0 && audio.priming_ordinal != audio.first_ordinal - 1 {
            problems.push(format!(
                "priming ordinal が直前ではありません priming={} first={}",
                audio.priming_ordinal, audio.first_ordinal
            ));
        }
    }

    if problems.is_empty() {
        check(
            VerificationCheckCode::PlanMatch,
            true,
            format!(
                "plan と出力の前提が一致 (映像{}フレーム、音声{}トラック)",
                clip.video_frame_count,
                clip.audio.len()
            ),
            0,
        )
    } else {
        check(
            VerificationCheckCode::PlanMatch,
            false,
            truncate(&problems.join(" / ")),
            problems.len() as i64,
        )
    }
}

/// 映像 payload の照合。size を先に比べて読み出す範囲を確定し、元動画と出力の範囲を
/// まとめて読んで並列に SHA-256 を取る。
fn build_video_payload_check(
    clip: &ExportClip,
    source_table: &SourcePacketTable,
    physical_video: &[ExportPacket],
    source_handle: Option<&File>,
    output_handle: Option<&File>,
) -> VerificationCheck {
    let expected_count = clip.video.count as usize;
    let mut mismatches = 0i64;
    let mut detail: Vec<String> = Vec::new();
    if physical_video.len() != expected_count {
        mismatches += (physical_video.len() as i64 - expected_count as i64).abs();
        detail.push(format!(
            "パケット数不一致 期待={expected_count} 出力={}",
            physical_video.len()
        ));
    }

    let Some(source_handle) = source_handle else {
        return check(
            VerificationCheckCode::VideoPayload,
            false,
            "元動画を開けないため payload 照合ができません",
            1,
        );
    };
    let Some(output_handle) = output_handle else {
        return check(
            VerificationCheckCode::VideoPayload,
            false,
            "出力を開けないため payload 照合ができません",
            1,
        );
    };

    let compared = physical_video.len().min(expected_count);
    let mut source_ranges = vec![
        PayloadRange {
            position: 0,
            size: 0
        };
        compared
    ];
    let mut output_ranges = vec![
        PayloadRange {
            position: 0,
            size: 0
        };
        compared
    ];
    for index in 0..compared {
        let Some(source) = source_table.try_get(
            clip.video.stream_index,
            clip.video.first_ordinal + index as i32,
        ) else {
            mismatches += 1;
            if detail.len() < 4 {
                detail.push(format!(
                    "source ordinal 欠落 ordinal={}",
                    clip.video.first_ordinal + index as i32
                ));
            }
            continue;
        };

        let output = &physical_video[index];
        if output.size != source.size || source.position < 0 {
            mismatches += 1;
            if detail.len() < 4 {
                detail.push(format!(
                    "不一致 ordinal={} 期待size={} 出力size={} pos={}",
                    clip.video.first_ordinal + index as i32,
                    source.size,
                    output.size,
                    source.position
                ));
            }
            continue;
        }

        if output.position < 0 || output.size <= 0 {
            mismatches += 1;
            if detail.len() < 4 {
                detail.push(format!(
                    "出力の格納位置が不明 ordinal={} pos={}",
                    clip.video.first_ordinal + index as i32,
                    output.position
                ));
            }
            continue;
        }

        source_ranges[index] = PayloadRange {
            position: source.position,
            size: source.size,
        };
        output_ranges[index] = PayloadRange {
            position: output.position,
            size: output.size,
        };
    }

    let degree = payload::default_degree_of_parallelism();
    let source_hashes = payload::hash(source_handle, &source_ranges, degree);
    let output_hashes = payload::hash(output_handle, &output_ranges, degree);

    for index in 0..compared {
        if source_ranges[index].size <= 0 {
            continue;
        }
        let expected_hash = &source_hashes[index];
        let actual_hash = &output_hashes[index];
        if let (Some(expected), Some(actual)) = (expected_hash, actual_hash)
            && expected == actual
        {
            continue;
        }
        mismatches += 1;
        if detail.len() < 4 {
            detail.push(format!(
                "hash不一致 ordinal={} 期待={} 出力={}",
                clip.video.first_ordinal + index as i32,
                short_hash(expected_hash.as_deref()),
                short_hash(actual_hash.as_deref())
            ));
        }
    }

    if mismatches == 0 {
        check(
            VerificationCheckCode::VideoPayload,
            true,
            format!(
                "映像 {compared} パケットの size/SHA-256 が元 ordinal {}..{} と一致（不一致0）",
                clip.video.first_ordinal,
                clip.video.first_ordinal + compared as i32 - 1
            ),
            0,
        )
    } else {
        check(
            VerificationCheckCode::VideoPayload,
            false,
            truncate(&format!(
                "映像 payload 不一致 {mismatches}件: {}",
                detail.join(" / ")
            )),
            mismatches,
        )
    }
}

/// 音声 payload の照合。考え方は映像と同じ。
fn build_audio_payload_check(
    clip: &ExportClip,
    source_table: &SourcePacketTable,
    physical_audio: &[Vec<ExportPacket>],
    source_handle: Option<&File>,
    output_handle: Option<&File>,
) -> VerificationCheck {
    if clip.audio.is_empty() {
        return check(
            VerificationCheckCode::AudioPayload,
            true,
            "音声トラックは保存対象に含まれていません",
            0,
        );
    }
    let Some(source_handle) = source_handle else {
        return check(
            VerificationCheckCode::AudioPayload,
            false,
            "元動画を開けないため payload 照合ができません",
            1,
        );
    };
    let Some(output_handle) = output_handle else {
        return check(
            VerificationCheckCode::AudioPayload,
            false,
            "出力を開けないため payload 照合ができません",
            1,
        );
    };

    let degree = payload::default_degree_of_parallelism();
    let mut mismatches = 0i64;
    let mut details: Vec<String> = Vec::new();
    let mut compared_total = 0i64;
    for (index, selection) in clip.audio.iter().enumerate() {
        let output_packets: &[ExportPacket] = physical_audio
            .get(index)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let mut expected_ordinals = Vec::with_capacity(selection.count as usize + 1);
        if selection.priming_ordinal >= 0 {
            expected_ordinals.push(selection.priming_ordinal);
        }
        for i in 0..selection.count {
            expected_ordinals.push(selection.first_ordinal + i);
        }

        let mut stream_mismatches = 0i64;
        if output_packets.len() != expected_ordinals.len() {
            stream_mismatches +=
                (output_packets.len() as i64 - expected_ordinals.len() as i64).abs();
            details.push(format!(
                "stream{} パケット数不一致 期待={} 出力={}（priming={}）",
                selection.stream_index,
                expected_ordinals.len(),
                output_packets.len(),
                selection.priming_ordinal
            ));
        }

        let compared = output_packets.len().min(expected_ordinals.len());
        let mut source_ranges = vec![
            PayloadRange {
                position: 0,
                size: 0
            };
            compared
        ];
        let mut output_ranges = vec![
            PayloadRange {
                position: 0,
                size: 0
            };
            compared
        ];
        for i in 0..compared {
            let ordinal = expected_ordinals[i];
            let source = source_table.try_get(selection.stream_index, ordinal);
            let output = &output_packets[i];
            let size_matches = source
                .as_ref()
                .is_some_and(|s| s.position >= 0 && output.size == s.size);
            if !size_matches {
                stream_mismatches += 1;
                if details.len() < 4 {
                    details.push(format!(
                        "stream{} ordinal={} size不一致 期待={} 出力={}",
                        selection.stream_index,
                        ordinal,
                        source
                            .as_ref()
                            .map(|s| s.size.to_string())
                            .unwrap_or_else(|| "なし".to_string()),
                        output.size
                    ));
                }
                continue;
            }
            let source = source.unwrap();
            if output.position < 0 || output.size <= 0 {
                stream_mismatches += 1;
                if details.len() < 4 {
                    details.push(format!(
                        "stream{} ordinal={} 出力の格納位置が不明 pos={}",
                        selection.stream_index, ordinal, output.position
                    ));
                }
                continue;
            }
            source_ranges[i] = PayloadRange {
                position: source.position,
                size: source.size,
            };
            output_ranges[i] = PayloadRange {
                position: output.position,
                size: output.size,
            };
        }

        let source_hashes = payload::hash(source_handle, &source_ranges, degree);
        let output_hashes = payload::hash(output_handle, &output_ranges, degree);
        for i in 0..compared {
            if source_ranges[i].size <= 0 {
                continue;
            }
            let expected_hash = &source_hashes[i];
            let actual_hash = &output_hashes[i];
            if let (Some(expected), Some(actual)) = (expected_hash, actual_hash)
                && expected == actual
            {
                continue;
            }
            stream_mismatches += 1;
            if details.len() < 4 {
                details.push(format!(
                    "stream{} ordinal={} hash不一致",
                    selection.stream_index, expected_ordinals[i]
                ));
            }
        }

        compared_total += compared as i64;
        mismatches += stream_mismatches;
        if stream_mismatches == 0 {
            details.push(format!(
                "stream{} {}件一致（提示{}件 + priming{}件）",
                selection.stream_index,
                expected_ordinals.len(),
                selection.count,
                if selection.priming_ordinal >= 0 { 1 } else { 0 }
            ));
        }
    }

    check(
        VerificationCheckCode::AudioPayload,
        mismatches == 0,
        if mismatches == 0 {
            truncate(&format!(
                "音声 {compared_total} パケットの size/SHA-256 が保存対象 ordinal 列と一致（不一致0）: {}",
                details.join(" / ")
            ))
        } else {
            truncate(&format!(
                "音声 payload 不一致 {mismatches}件: {}",
                details.join(" / ")
            ))
        },
        mismatches,
    )
}

fn build_video_timestamp_check(
    clip: &ExportClip,
    source_table: &SourcePacketTable,
    presented_video: &[ExportPacket],
) -> VerificationCheck {
    if presented_video.len() as i32 != clip.video_frame_count {
        return check(
            VerificationCheckCode::VideoTimestamps,
            false,
            format!(
                "映像パケット数不一致 期待={} 出力={}",
                clip.video_frame_count,
                presented_video.len()
            ),
            (presented_video.len() as i64 - i64::from(clip.video_frame_count)).abs(),
        );
    }

    let mut mismatches = 0i64;
    let mut first_mismatch: Option<String> = None;
    for (index, packet) in presented_video.iter().enumerate() {
        let Some(source) = source_table.try_get(
            clip.video.stream_index,
            clip.video.first_ordinal + index as i32,
        ) else {
            mismatches += 1;
            if first_mismatch.is_none() {
                first_mismatch = Some(format!(
                    "source ordinal 欠落 ordinal={}",
                    clip.video.first_ordinal + index as i32
                ));
            }
            continue;
        };

        let expected = source.pts - clip.video_in_pts;
        if packet.pts == expected
            && packet.duration == source.duration
            && packet.dts == source.dts - clip.video_in_pts
        {
            continue;
        }
        mismatches += 1;
        if first_mismatch.is_none() {
            first_mismatch = Some(format!(
                "index={index} ordinal={} 期待PTS={expected} 出力PTS={} (元PTS={}, 原点={}, 期待DTS={}, 出力DTS={}, 期待長={}, 出力長={})",
                clip.video.first_ordinal + index as i32,
                packet.pts,
                source.pts,
                clip.video_in_pts,
                source.dts - clip.video_in_pts,
                packet.dts,
                source.duration,
                packet.duration
            ));
        }
    }

    let first_pts = presented_video.first().map(|p| p.pts).unwrap_or(0);
    let last_end = presented_video.last().map(|p| p.end_pts()).unwrap_or(0);
    let expected_length = clip.video_out_pts_exclusive - clip.video_in_pts;
    let end_matches = last_end == expected_length;
    if !end_matches {
        mismatches += 1;
        if first_mismatch.is_none() {
            first_mismatch = Some(format!(
                "終端が Sout と一致しません 期待={expected_length} 出力={last_end}（終了境界フレームを含む可能性）"
            ));
        }
    }

    if mismatches == 0 {
        check(
            VerificationCheckCode::VideoTimestamps,
            true,
            format!(
                "映像 {} フレームの PTS = 元PTS - {}（不一致0、先頭={}、終端={}=Sout-Sin、間隔維持）",
                presented_video.len(),
                clip.video_in_pts,
                first_pts,
                last_end
            ),
            0,
        )
    } else {
        check(
            VerificationCheckCode::VideoTimestamps,
            false,
            truncate(&format!(
                "映像 PTS 不一致 {mismatches}件: {}",
                first_mismatch.unwrap_or_default()
            )),
            mismatches,
        )
    }
}

fn build_audio_timestamp_check(
    clip: &ExportClip,
    source_probe: &FfprobeDocument,
    source_table: &SourcePacketTable,
    presented_audio: &[Vec<ExportPacket>],
) -> VerificationCheck {
    if clip.audio.is_empty() {
        return check(
            VerificationCheckCode::AudioTimestamps,
            true,
            "音声トラックは保存対象に含まれていません",
            0,
        );
    }

    let Some(video_time_base) = source_probe.primary_video().map(|v| v.time_base) else {
        return check(
            VerificationCheckCode::AudioTimestamps,
            false,
            "映像ストリームが見つかりません",
            1,
        );
    };
    let mut mismatches = 0i64;
    let mut details: Vec<String> = Vec::new();
    let mut all_passed = true;
    for (track_index, selection) in clip.audio.iter().enumerate() {
        let Some(source_stream) = source_probe
            .streams
            .iter()
            .find(|stream| stream.index == selection.stream_index)
        else {
            all_passed = false;
            details.push(format!(
                "元動画に stream {} がありません",
                selection.stream_index
            ));
            mismatches += 1;
            continue;
        };

        let origin =
            rescale(clip.video_in_pts, video_time_base, source_stream.time_base).unwrap_or(0);
        let packets: &[ExportPacket] = presented_audio
            .get(track_index)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        // AAC の直前 access unit を物理保持した出力では、提示列の先頭に「丸ごと非提示」の
        // パケットが現れる。先頭が priming の ordinal と PTS で一致するときだけ
        // 1 件分を読み飛ばして照合する。
        let mut leading_priming = false;
        if selection.priming_ordinal >= 0
            && packets.len() as i32 == selection.count + 1
            && let Some(priming_source) =
                source_table.try_get(selection.stream_index, selection.priming_ordinal)
            && packets[0].pts == priming_source.pts - origin
        {
            leading_priming = true;
        }

        let first_index = if leading_priming { 1 } else { 0 };
        if packets.len() as i32 - first_index != selection.count {
            all_passed = false;
            mismatches +=
                (packets.len() as i64 - i64::from(first_index) - i64::from(selection.count)).abs();
            details.push(format!(
                "stream{} 提示パケット数不一致 期待={} 出力={}（priming={}）",
                selection.stream_index,
                selection.count,
                packets.len(),
                if leading_priming {
                    "物理保持"
                } else {
                    "なし"
                }
            ));
            continue;
        }

        let mut stream_mismatches = 0i64;
        let mut first_mismatch: Option<String> = None;

        // 元音声が共通原点より遅れて始まる場合も、元の遅れをそのまま要求する。
        let expected_start = source_table
            .try_get(selection.stream_index, 0)
            .map(|p| p.pts.saturating_sub(origin).max(0))
            .unwrap_or(0);
        if !packets.is_empty()
            && packets[0]
                .pts
                .checked_add(i64::from(packets[0].skip_samples))
                != Some(expected_start)
        {
            stream_mismatches += 1;
            first_mismatch = Some(format!(
                "提示開始位置が期待値 {expected_start} と異なります 先頭PTS={} 非提示サンプル={}",
                packets[0].pts, packets[0].skip_samples
            ));
        }

        for index in 0..selection.count {
            let Some(source) =
                source_table.try_get(selection.stream_index, selection.first_ordinal + index)
            else {
                stream_mismatches += 1;
                if first_mismatch.is_none() {
                    first_mismatch = Some(format!(
                        "source ordinal 欠落 ordinal={}",
                        selection.first_ordinal + index
                    ));
                }
                continue;
            };

            let expected = source.pts - origin;
            let packet = &packets[(first_index + index) as usize];
            if packet.pts != expected || packet.duration != source.duration {
                stream_mismatches += 1;
                if first_mismatch.is_none() {
                    first_mismatch = Some(format!(
                        "index={index} ordinal={} 期待PTS={expected} 出力PTS={} 期待長={} 出力長={}",
                        selection.first_ordinal + index,
                        packet.pts,
                        source.duration,
                        packet.duration
                    ));
                }
            }
        }

        let video_end_in_audio = rescale(
            clip.video_out_pts_exclusive - clip.video_in_pts,
            video_time_base,
            source_stream.time_base,
        )
        .unwrap_or(0);
        let last_end = packets.last().map(|p| p.end_pts()).unwrap_or(0);
        let trailing = last_end - video_end_in_audio;
        let leading_hidden = if !packets.is_empty() && packets[0].pts < 0 {
            (-packets[0].pts).min(i64::from(i32::MAX)) as i32
        } else {
            0
        };

        if trailing >= 1024 {
            stream_mismatches += 1;
            all_passed = false;
            details.push(format!(
                "stream{} 末尾追加が許容超過 trailing={trailing} samples",
                selection.stream_index
            ));
        }

        if stream_mismatches == 0 {
            details.push(format!(
                "stream{} 提示PTS=元PTS-{origin}（不一致0、先頭={}、先行サンプル非提示={leading_hidden}、末尾追加={trailing}<1024）",
                selection.stream_index,
                packets[0].pts
            ));
        } else {
            all_passed = false;
            details.push(format!(
                "stream{} PTS不一致 {stream_mismatches}件: {}",
                selection.stream_index,
                first_mismatch.unwrap_or_default()
            ));
        }

        mismatches += stream_mismatches;
    }

    check(
        VerificationCheckCode::AudioTimestamps,
        all_passed,
        if all_passed {
            truncate(&format!(
                "音声の提示PTSが共通原点で一致、A/V相対差維持、累積ずれ0、AAC先行サンプルは非提示: {}",
                details.join(" / ")
            ))
        } else {
            truncate(&format!("音声 PTS 不一致: {}", details.join(" / ")))
        },
        mismatches,
    )
}

mod format_checks;
use format_checks::*;

/// 復号 1 回分の結果。フレーム数は -progress の frame= から取る。
struct DecodeRunOutcome {
    result: Option<ExportProcessResult>,
    frame_count: i64,
    elapsed_ms: i64,
    error: Option<String>,
    /// ネイティブ復号（rust_h265）で得たエラー数。Some なら ffmpeg の
    /// stderr 行数の代わりにこちらを判定に使う。
    native_errors: Option<i64>,
}

impl DecodeRunOutcome {
    /// 復号が完走したか。ネイティブ経路は完走自体が成功、ffmpeg 経路はプロセスの終了を見る。
    fn decode_succeeded(&self) -> bool {
        if self.native_errors.is_some() {
            return true;
        }
        self.result.as_ref().is_some_and(|r| r.succeeded())
    }

    /// 復号エラーの件数。ネイティブ経路はデコーダのエラー数、ffmpeg 経路は stderr の行数。
    fn decode_error_count(&self) -> i64 {
        if let Some(errors) = self.native_errors {
            return errors;
        }
        self.result
            .as_ref()
            .map(|r| r.standard_error_lines().len() as i64)
            .unwrap_or(1)
    }
}

/// 境界復号の判定。Standard は先頭 1 フレームだけを復号した結果を、
/// Strong は全復号の結果を「先頭からの単独復号」として使う。
fn build_boundary_decode_check(
    clip: &ExportClip,
    physical_video: &[ExportPacket],
    presented_video: &[ExportPacket],
    decode: &DecodeRunOutcome,
    level: VerificationLevel,
) -> VerificationCheck {
    let first_key = !physical_video.is_empty() && physical_video[0].is_key();
    let expected_length = clip.video_out_pts_exclusive - clip.video_in_pts;
    let last_end = presented_video.last().map(|p| p.end_pts()).unwrap_or(0);
    let end_matches = last_end == expected_length;
    if let Some(error) = &decode.error {
        return check(
            VerificationCheckCode::BoundaryDecode,
            false,
            truncate(&format!("先頭単独復号を実行できません: {error}")),
            1,
        );
    }

    let decode_errors = decode.decode_error_count() as usize;
    let succeeded = decode.decode_succeeded();
    let passed = first_key && succeeded && decode_errors == 0 && end_matches;
    let source = if level == VerificationLevel::Strong {
        "全復号の先頭フレーム"
    } else {
        "先頭単独復号"
    };
    check(
        VerificationCheckCode::BoundaryDecode,
        passed,
        format!(
            "先頭キーフレーム={first_key}、{source}={decode_errors}エラー（{}ms）、終端={last_end}ticks（期待={expected_length}、終了境界フレームを含まない={end_matches}）",
            decode.elapsed_ms
        ),
        if passed { 0 } else { 1 },
    )
}

/// フレーム数の判定。Standard は提示パケット数、Strong は全復号の実フレーム数で判定する。
fn build_frame_count_check(
    clip: &ExportClip,
    presented_video: &[ExportPacket],
    level: VerificationLevel,
    decode: &DecodeRunOutcome,
) -> VerificationCheck {
    let expected = clip.video_frame_count;
    if level == VerificationLevel::Strong {
        if let Some(error) = &decode.error {
            return check(
                VerificationCheckCode::FrameCount,
                false,
                truncate(&format!("復号フレーム数を計測できません: {error}")),
                1,
            );
        }
        let decoded = decode.frame_count;
        let passed = decoded == i64::from(expected);
        return check(
            VerificationCheckCode::FrameCount,
            passed,
            if passed {
                format!("復号フレーム数={decoded}（期待{expected}）")
            } else {
                format!("復号フレーム数不一致 期待={expected} 実際={decoded}")
            },
            if passed {
                0
            } else {
                (decoded - i64::from(expected)).abs()
            },
        );
    }

    let count = presented_video.len() as i64;
    let passed = count == i64::from(expected);
    check(
        VerificationCheckCode::FrameCount,
        passed,
        if passed {
            format!("映像パケット数={count}（期待{expected}）")
        } else {
            format!("映像パケット数不一致 期待={expected} 実際={count}")
        },
        if passed {
            0
        } else {
            (count - i64::from(expected)).abs()
        },
    )
}

fn build_full_decode_check(_clip: &ExportClip, decode: &DecodeRunOutcome) -> VerificationCheck {
    if let Some(error) = &decode.error {
        return check(
            VerificationCheckCode::FullDecode,
            false,
            truncate(&format!("全復号を実行できません: {error}")),
            1,
        );
    }

    let errors = decode.decode_error_count() as usize;
    let passed = decode.decode_succeeded() && errors == 0;
    let detail = if passed {
        format!(
            "全復号 {} フレーム、エラー0（{:.2}秒）",
            decode.frame_count,
            decode.elapsed_ms as f64 / 1000.0
        )
    } else if let Some(result) = decode.result.as_ref() {
        let head: Vec<_> = result.standard_error_lines().into_iter().take(3).collect();
        format!(
            "全復号エラー {errors}件 exit={}: {}",
            result.exit_code,
            truncate(&head.join(" / "))
        )
    } else {
        format!("全復号エラー {errors}件（ネイティブ復号）")
    };
    check(
        VerificationCheckCode::FullDecode,
        passed,
        detail,
        errors as i64,
    )
}

/// ffmpeg の -progress 出力から最後の frame= を読む。読めなければ -1。
fn parse_progress_frame_count(standard_output: &str) -> i64 {
    let mut frames = -1i64;
    for raw_line in standard_output.split('\n') {
        let line = raw_line.trim();
        if let Some(value) = line.strip_prefix("frame=")
            && let Ok(parsed) = value.trim().parse::<i64>()
        {
            frames = parsed;
        }
    }
    frames
}

/// payload 照合用の読み取りハンドル。位置指定 read を並列に行うので、
/// 順次読みのヒントは付けない。
fn try_open_read(path: &str) -> Option<File> {
    File::open(path).ok()
}

fn short_hash(hash: Option<&str>) -> String {
    match hash {
        None | Some("") => "(なし)".to_string(),
        Some(hash) if hash.chars().count() <= 16 => hash.to_string(),
        Some(hash) => format!("{}...", hash.chars().take(16).collect::<String>()),
    }
}

pub fn truncate(text: &str) -> String {
    if text.chars().count() <= MAX_DETAIL_LENGTH {
        text.to_string()
    } else {
        format!(
            "{}...",
            text.chars().take(MAX_DETAIL_LENGTH).collect::<String>()
        )
    }
}
