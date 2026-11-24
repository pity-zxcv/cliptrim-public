//! `export` / `verify` コマンド（C# `ExportCommand` / `VerifyCommand` / `PlanFile` の移植）。
//! 終了コード・JSON の形は C# と同じに揃える（差分試験: tests/differential/）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use cliptrim_core::capacity::{WORKING_MINIMUM, WORKING_RATIO};
use cliptrim_core::{
    ClipOrigin, ClipSet, CutRange, EligibilitySeverity, ExportPlan, ExportPlanBuilder,
    ExportPlanOptions, ExportRunResult, OutputReceipt, ReviewState, SourceIdentity, TimeBase,
    Timestamp, VerificationLevel, VerificationReport,
};
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::datetime::format_round_trip_utc;
use cliptrim_media::export::contracts::{
    CommittedOutput, ExportTransaction, ExportTransactionFactory, OutputReceiptSink, PersistRecord,
};
use cliptrim_media::export::{FfmpegExportService, OutputVerifier, error_codes};
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::probe::fingerprint;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_media::win32::Win32FileIdentity;
use cliptrim_storage::domain;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::inspector::StorageInspector;
use cliptrim_storage::journal::ExportJournal;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::transaction::ExportTransactionFactory as StorageTransactionFactory;

use crate::{
    CommandLine, EXIT_ERROR, EXIT_SUCCESS, EXIT_VERIFICATION_FAILED, resolve_input_path, s,
    write_json,
};

// ============================== JSON ヘルパ ==============================

/// C# `CliJson.Check`。
fn check_json(check: &cliptrim_core::VerificationCheck) -> Value {
    let mut object = Map::new();
    object.insert("code".to_string(), Value::from(check.code.to_string()));
    object.insert("passed".to_string(), Value::from(check.passed));
    object.insert("mismatchCount".to_string(), s(check.mismatch_count));
    object.insert("detail".to_string(), Value::from(check.detail.clone()));
    Value::Object(object)
}

/// C# `CliJson.Report`。
fn report_json(report: &VerificationReport) -> Value {
    let mut object = Map::new();
    object.insert("passed".to_string(), Value::from(report.passed));
    object.insert("level".to_string(), Value::from(report.level.to_string()));
    object.insert("summary".to_string(), Value::from(report.summary()));
    object.insert(
        "completedAt".to_string(),
        Value::from(format_round_trip_utc(report.completed_at.utc_ticks())),
    );
    object.insert("tool".to_string(), Value::from(report.tool_name.clone()));
    object.insert(
        "toolVersion".to_string(),
        Value::from(report.tool_version.clone()),
    );
    object.insert(
        "checks".to_string(),
        Value::Array(report.checks.iter().map(check_json).collect()),
    );
    Value::Object(object)
}

/// C# `ExportCommand.ParseVerificationLevel`。
fn parse_verification_level(text: Option<&str>) -> Result<VerificationLevel, String> {
    match text {
        None => Ok(VerificationLevel::Standard),
        Some("standard") | Some("Standard") => Ok(VerificationLevel::Standard),
        Some("strong") | Some("Strong") => Ok(VerificationLevel::Strong),
        Some(_) => Err("--verify は standard または strong を指定してください。".to_string()),
    }
}

// ============================== PlanFile ==============================
// C# `PlanFile` と同じ JSON（PascalCase キー、64bit 整数は文字列、"O" 形式の時刻）。

const PLAN_SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlanDto {
    schema_version: i32,
    plan_id: String,
    source: SourceDto,
    index_version: i32,
    edit_revision: i32,
    movie_time_base: String,
    output_directory: String,
    created_at: String,
    clips: Vec<ClipDto>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SourceDto {
    canonical_path: String,
    volume_serial: String,
    file_id: String,
    size: String,
    last_write_time: String,
    captured_at: String,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClipDto {
    range_id: String,
    output_file_name: String,
    display_name: String,
    ordinal_in_list: i32,
    video_in_pts: String,
    video_out_pts_exclusive: String,
    video_frame_count: i32,
    video: VideoSelectionDto,
    audio: Vec<AudioSelectionDto>,
    sample_bytes: String,
    estimated_bytes: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VideoSelectionDto {
    stream_index: i32,
    first_ordinal: i32,
    count: i32,
    first_pts: String,
    last_end_pts: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AudioSelectionDto {
    stream_index: i32,
    first_ordinal: i32,
    count: i32,
    priming_ordinal: i32,
    priming_pts: String,
    first_pts: String,
    last_end_pts: String,
    priming_is_presented: bool,
}

fn format_time_base(time_base: TimeBase) -> String {
    format!("{}/{}", time_base.numerator(), time_base.denominator())
}

fn parse_time_base(text: &str) -> Result<TimeBase, String> {
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() != 2 {
        return Err(format!("time_base の形式が不正です: {text}"));
    }
    let numerator = parts[0]
        .parse::<i64>()
        .map_err(|_| format!("time_base の形式が不正です: {text}"))?;
    let denominator = parts[1]
        .parse::<i64>()
        .map_err(|_| format!("time_base の形式が不正です: {text}"))?;
    TimeBase::new(numerator, denominator).map_err(|_| format!("time_base の形式が不正です: {text}"))
}

fn parse_i64_field(text: &str, field: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .map_err(|_| format!("plan の {field} が 64bit 整数の文字列ではありません: {text}"))
}

fn parse_timestamp_field(text: &str, field: &str) -> Result<Timestamp, String> {
    // "O" 形式（末尾 Z / ±HH:MM）。DateTimeOffset.TryParse RoundtripKind 相当。
    let ticks = parse_round_trip_utc(text)
        .ok_or_else(|| format!("plan の {field} が日時として読めません: {text}"))?;
    Ok(Timestamp::from_utc_ticks(ticks))
}

/// `format_round_trip_utc` の逆。"O" 形式 `yyyy-MM-ddTHH:mm:ss.fffffffK` を
/// .NET epoch からの 100ns tick に直す。オフセットは UTC に換算する。
fn parse_round_trip_utc(text: &str) -> Option<i64> {
    let body = text.trim();
    if body.len() < 19 {
        return None;
    }
    let (main, offset_minutes) = if body.ends_with('Z') || body.ends_with('z') {
        (&body[..body.len() - 1], 0i64)
    } else if body.len() >= 6
        && (body.as_bytes()[body.len() - 6] == b'+' || body.as_bytes()[body.len() - 6] == b'-')
    {
        let sign = if body.as_bytes()[body.len() - 6] == b'+' {
            1
        } else {
            -1
        };
        let hours: i64 = body[body.len() - 5..body.len() - 3].parse().ok()?;
        let minutes: i64 = body[body.len() - 2..].parse().ok()?;
        (&body[..body.len() - 6], sign * (hours * 60 + minutes))
    } else {
        // オフセットなしはローカル時刻扱いになるが、plan は常に "O" で書くので拒否。
        return None;
    };

    let year: i64 = main[0..4].parse().ok()?;
    let month: i64 = main[5..7].parse().ok()?;
    let day: i64 = main[8..10].parse().ok()?;
    let hour: i64 = main[11..13].parse().ok()?;
    let minute: i64 = main[14..16].parse().ok()?;
    let second: i64 = main[17..19].parse().ok()?;
    let mut fraction_ticks = 0i64;
    if main.len() > 19 {
        if main.as_bytes()[19] != b'.' {
            return None;
        }
        let frac = &main[20..];
        if frac.is_empty() || frac.len() > 7 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        fraction_ticks = frac.parse::<i64>().ok()? * 10i64.pow(7 - frac.len() as u32);
    }

    // days-from-civil（0001-01-01 が day 0 になるよう 1 日引く）。
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_unix = era * 146_097 + doe - 719_468;
    const DAYS_UNIX_TO_DOTNET: i64 = 719_162; // 0001-01-01 → 1970-01-01
    let days = days_since_unix + DAYS_UNIX_TO_DOTNET;
    let utc_ticks = ((days * 24 + hour) * 60 + minute - offset_minutes) * 60 * 10_000_000
        + second * 10_000_000
        + fraction_ticks;
    Some(utc_ticks)
}

/// C# `PlanFile.Save`。
fn plan_file_save(path: &str, plan: &ExportPlan) -> Result<(), String> {
    let dto = PlanDto {
        schema_version: PLAN_SCHEMA_VERSION,
        plan_id: plan.plan_id.clone(),
        source: SourceDto {
            canonical_path: plan.source.canonical_path.clone(),
            volume_serial: plan.source.volume_serial.clone(),
            file_id: plan.source.file_id.clone(),
            size: plan.source.size.to_string(),
            last_write_time: format_round_trip_utc(plan.source.last_write_utc_ticks),
            captured_at: format_round_trip_utc(plan.source.captured_at_utc_ticks),
            sha256: plan.source.sha256.clone(),
        },
        index_version: plan.index_version,
        edit_revision: plan.edit_revision,
        movie_time_base: format_time_base(plan.movie_time_base),
        output_directory: plan.output_directory.clone(),
        created_at: format_round_trip_utc(plan.created_at.utc_ticks()),
        clips: plan
            .clips
            .iter()
            .map(|clip| ClipDto {
                range_id: clip.range_id.to_string(),
                output_file_name: clip.output_file_name.clone(),
                display_name: clip.display_name.clone(),
                ordinal_in_list: clip.ordinal_in_list,
                video_in_pts: clip.video_in_pts.to_string(),
                video_out_pts_exclusive: clip.video_out_pts_exclusive.to_string(),
                video_frame_count: clip.video_frame_count,
                video: VideoSelectionDto {
                    stream_index: clip.video.stream_index,
                    first_ordinal: clip.video.first_ordinal,
                    count: clip.video.count,
                    first_pts: clip.video.first_pts.to_string(),
                    last_end_pts: clip.video.last_end_pts.to_string(),
                },
                audio: clip
                    .audio
                    .iter()
                    .map(|audio| AudioSelectionDto {
                        stream_index: audio.stream_index,
                        first_ordinal: audio.first_ordinal,
                        count: audio.count,
                        priming_ordinal: audio.priming_ordinal,
                        priming_pts: audio.priming_pts.to_string(),
                        first_pts: audio.first_pts.to_string(),
                        last_end_pts: audio.last_end_pts.to_string(),
                        priming_is_presented: audio.priming_is_presented,
                    })
                    .collect(),
                sample_bytes: clip.sample_bytes.to_string(),
                estimated_bytes: clip.estimated_bytes.to_string(),
            })
            .collect(),
    };
    let json = serde_json::to_string_pretty(&dto).map_err(|e| e.to_string())?;
    if let Some(directory) = Path::new(path).parent()
        && !directory.as_os_str().is_empty()
    {
        std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, json).map_err(|e| e.to_string())
}

/// C# `PlanFile.Load`。
fn plan_file_load(path: &str) -> Result<ExportPlan, String> {
    if !Path::new(path).is_file() {
        return Err(format!("plan ファイルが見つかりません: {path}"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let dto: PlanDto = serde_json::from_str(&text)
        .map_err(|e| format!("plan ファイルを JSON として読めません: {path} / {e}"))?;
    if dto.schema_version != PLAN_SCHEMA_VERSION {
        return Err(format!(
            "plan の schemaVersion が未対応です: {}",
            dto.schema_version
        ));
    }
    if dto.clips.is_empty() {
        return Err("plan にクリップがありません。".to_string());
    }

    let source = SourceIdentity::new(
        dto.source.canonical_path,
        dto.source.volume_serial,
        dto.source.file_id,
        parse_i64_field(&dto.source.size, "source.size")?,
        parse_timestamp_field(&dto.source.last_write_time, "source.lastWriteTime")?,
        parse_timestamp_field(&dto.source.captured_at, "source.capturedAt")?,
        dto.source.sha256,
    );

    let clips = dto
        .clips
        .iter()
        .map(|clip| {
            Ok(cliptrim_core::ExportClip {
                range_id: Uuid::parse_str(&clip.range_id)
                    .map_err(|e| format!("plan の rangeId が不正です: {e}"))?,
                output_file_name: clip.output_file_name.clone(),
                display_name: clip.display_name.clone(),
                ordinal_in_list: clip.ordinal_in_list,
                video_in_pts: parse_i64_field(&clip.video_in_pts, "clips.videoInPts")?,
                video_out_pts_exclusive: parse_i64_field(
                    &clip.video_out_pts_exclusive,
                    "clips.videoOutPtsExclusive",
                )?,
                video_frame_count: clip.video_frame_count,
                video: cliptrim_core::VideoSelection {
                    stream_index: clip.video.stream_index,
                    first_ordinal: clip.video.first_ordinal,
                    count: clip.video.count,
                    first_pts: parse_i64_field(&clip.video.first_pts, "clips.video.firstPts")?,
                    last_end_pts: parse_i64_field(
                        &clip.video.last_end_pts,
                        "clips.video.lastEndPts",
                    )?,
                },
                audio: clip
                    .audio
                    .iter()
                    .map(|audio| {
                        Ok(cliptrim_core::AudioTrackSelection {
                            stream_index: audio.stream_index,
                            first_ordinal: audio.first_ordinal,
                            count: audio.count,
                            priming_ordinal: audio.priming_ordinal,
                            priming_pts: parse_i64_field(
                                &audio.priming_pts,
                                "clips.audio.primingPts",
                            )?,
                            first_pts: parse_i64_field(&audio.first_pts, "clips.audio.firstPts")?,
                            last_end_pts: parse_i64_field(
                                &audio.last_end_pts,
                                "clips.audio.lastEndPts",
                            )?,
                            priming_is_presented: audio.priming_is_presented,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                sample_bytes: parse_i64_field(&clip.sample_bytes, "clips.sampleBytes")?,
                estimated_bytes: parse_i64_field(&clip.estimated_bytes, "clips.estimatedBytes")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(ExportPlan {
        plan_id: dto.plan_id,
        source,
        index_version: dto.index_version,
        edit_revision: dto.edit_revision,
        movie_time_base: parse_time_base(&dto.movie_time_base)?,
        output_directory: dto.output_directory,
        clips,
        created_at: parse_timestamp_field(&dto.created_at, "createdAt")?,
    })
}

// ============================== storage アダプター ==============================

/// storage の `ExportTransaction` を media の trait に合わせる。
struct TransactionAdapter(cliptrim_storage::transaction::ExportTransaction);

impl ExportTransaction for TransactionAdapter {
    fn partial_path(&self) -> &str {
        self.0.partial_path()
    }

    fn desired_file_name(&self) -> &str {
        self.0.desired_file_name()
    }

    fn commit(
        &mut self,
        mut persist_record: Option<PersistRecord<'_>>,
    ) -> std::io::Result<CommittedOutput> {
        // storage 側の closure から media 側の型へ橋渡しする。
        let mut bridge = |committed: &domain::CommittedOutput| -> std::io::Result<()> {
            if let Some(record) = persist_record.as_deref_mut() {
                let media_committed = CommittedOutput {
                    path: committed.path.clone(),
                    file_name: committed.file_name.clone(),
                    identity: Win32FileIdentity {
                        volume_serial: committed.identity.volume_serial.clone(),
                        file_id: committed.identity.file_id.clone(),
                        size: committed.identity.size,
                        last_write_utc_ticks: committed.identity.last_write_utc_ticks,
                        captured_at_utc_ticks: committed.identity.captured_at_utc_ticks,
                    },
                };
                record(&media_committed)?;
            }
            Ok(())
        };
        let committed = self.0.commit(Some(&mut bridge))?;
        Ok(CommittedOutput {
            path: committed.path,
            file_name: committed.file_name,
            identity: Win32FileIdentity {
                volume_serial: committed.identity.volume_serial,
                file_id: committed.identity.file_id,
                size: committed.identity.size,
                last_write_utc_ticks: committed.identity.last_write_utc_ticks,
                captured_at_utc_ticks: committed.identity.captured_at_utc_ticks,
            },
        })
    }

    fn abort(&mut self) -> std::io::Result<()> {
        self.0.abort()
    }
}

struct TransactionFactoryAdapter {
    inner: StorageTransactionFactory,
}

impl ExportTransactionFactory for TransactionFactoryAdapter {
    fn begin(
        &self,
        output_directory: &str,
        plan_id: &str,
        range_id: Uuid,
        desired_file_name: &str,
    ) -> std::io::Result<Box<dyn ExportTransaction>> {
        self.inner
            .begin(output_directory, plan_id, range_id, desired_file_name)
            .map(|txn| Box::new(TransactionAdapter(txn)) as Box<dyn ExportTransaction>)
    }
}

/// `OutputReceiptStore` を media の `OutputReceiptSink` に合わせる
///（committed_at の型だけ変換。フィールドの意味は同じ）。
struct ReceiptSinkAdapter {
    inner: OutputReceiptStore,
}

impl OutputReceiptSink for ReceiptSinkAdapter {
    fn save(&self, receipt: &OutputReceipt) -> std::io::Result<()> {
        let committed_at = DateTimeOffset::from_unix_ms_utc(
            (receipt.committed_at.utc_ticks() - Timestamp::UNIX_EPOCH_TICKS) / 10_000,
        );
        self.inner.save(&domain::OutputReceipt {
            range_id: receipt.range_id,
            output_path: receipt.output_path.clone(),
            volume_serial: receipt.volume_serial.clone(),
            file_id: receipt.file_id.clone(),
            sha256: receipt.sha256.clone(),
            size: receipt.size,
            plan_id: receipt.plan_id.clone(),
            edit_revision: receipt.edit_revision,
            committed_at,
            verified_level: match receipt.verified_level {
                VerificationLevel::Standard => domain::VerificationLevel::Standard,
                VerificationLevel::Strong => domain::VerificationLevel::Strong,
            },
            verified: receipt.verified,
            source_sha256: receipt.source_sha256.clone(),
        })
    }
}

// ============================== export ==============================

/// C# `ExportCommand.RunAsync`。
pub fn export_command(line: &CommandLine) -> Result<u8, String> {
    let verify_level = parse_verification_level(line.value("verify"))?;
    let paths = ClipTrimPaths::from_base(line.value("data-dir"));
    let locator = Arc::new(MediaToolLocator::create_default());

    let plan = if let Some(plan_path) = line.value("plan") {
        let full = full_path(plan_path);
        let plan = plan_file_load(&full)?;
        if let Some(explicit_source) = line.value("source")
            && !full_path(explicit_source).eq_ignore_ascii_case(&plan.source.canonical_path)
        {
            return Err("--plan の元動画と --source が一致しません。".to_string());
        }
        let plan = if let Some(out) = line.value("out") {
            ExportPlan {
                output_directory: full_path(out),
                ..plan
            }
        } else {
            plan
        };
        eprintln!(
            "plan を読み込みました: {} クリップ planId={}",
            plan.clips.len(),
            plan.plan_id
        );
        plan
    } else {
        build_plan(line)?
    };

    // 既定は priming を物理保持する（technical-spec §7-2）。
    let include_priming = plan
        .clips
        .iter()
        .any(|clip| clip.audio.iter().any(|audio| audio.priming_ordinal >= 0));
    let estimate_working = std::cmp::max(
        WORKING_MINIMUM,
        (plan.total_estimated_bytes() as f64 * WORKING_RATIO).ceil() as i64,
    );
    let required_bytes = plan
        .total_estimated_bytes()
        .checked_add(estimate_working)
        .ok_or_else(|| "必要容量の見積もりが溢れました".to_string())?;
    let journal = ExportJournal::new(paths.clone(), None).map_err(|e| e.to_string())?;
    let inspector = StorageInspector::new(Some(Arc::new(journal)));
    let status = inspector
        .inspect(&plan.output_directory, required_bytes)
        .map_err(|e| e.to_string())?;
    eprintln!(
        "保存先: {} 空き={} 必要={} 書込可否={}",
        status.directory, status.free_bytes, required_bytes, status.can_write
    );
    if !status.is_usable() {
        let mut object = Map::new();
        object.insert("command".to_string(), Value::from("export"));
        object.insert("ok".to_string(), Value::from(false));
        object.insert("errorCode".to_string(), Value::from("storage-not-usable"));
        object.insert(
            "errorMessage".to_string(),
            Value::from(
                status
                    .problem
                    .clone()
                    .unwrap_or_else(|| "保存先の空き容量が足りません".to_string()),
            ),
        );
        object.insert(
            "outputDirectory".to_string(),
            Value::from(plan.output_directory.clone()),
        );
        object.insert("requiredBytes".to_string(), s(required_bytes));
        object.insert("freeBytes".to_string(), s(status.free_bytes));
        write_json(object);
        eprintln!(
            "保存を開始できません: {}",
            status.problem.unwrap_or_else(|| "空き容量不足".to_string())
        );
        return Ok(EXIT_ERROR);
    }

    print_plan(&plan);
    if include_priming {
        eprintln!(
            "AAC の直前 access unit（priming）を物理保存します。音声のみの MP4 を一時作成して 2 入力で保存し、保持できない素材では自動で単一入力へ戻します（--no-include-priming で無効化）。"
        );
    }

    let journal = ExportJournal::new(paths.clone(), None).map_err(|e| e.to_string())?;
    let receipts = OutputReceiptStore::new(paths).map_err(|e| e.to_string())?;
    let verifier = Arc::new(OutputVerifier::new(MediaToolLocator::create_default()));
    let exporter = FfmpegExportService::new(
        locator,
        verifier.clone(),
        Arc::new(TransactionFactoryAdapter {
            inner: StorageTransactionFactory::new(Some(Arc::new(journal))),
        }),
        Some(Arc::new(ReceiptSinkAdapter { inner: receipts })),
        None,
    );
    let cancel = CancelToken::new();
    let timer = Instant::now();
    let run = exporter.run(&plan, None, &cancel);
    let elapsed_ms = timer.elapsed().as_millis() as i64;

    let mut strong_reports: HashMap<Uuid, VerificationReport> = HashMap::new();
    if verify_level == VerificationLevel::Strong {
        for clip_result in run.clips.iter().filter(|clip| clip.succeeded) {
            let Some(clip) = plan
                .clips
                .iter()
                .find(|clip| clip.range_id == clip_result.range_id)
            else {
                continue;
            };
            eprintln!("[強検証] {}", clip.output_file_name);
            match verifier.verify(
                &plan,
                clip,
                &clip_result.output_path,
                VerificationLevel::Strong,
                &cancel,
            ) {
                Ok(report) => {
                    strong_reports.insert(clip.range_id, report);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    if let Some(plan_out) = line.value("plan-out") {
        plan_file_save(plan_out, &plan)?;
        eprintln!("plan を保存しました: {}", full_path(plan_out));
    }

    let clip_results: Vec<Value> = run
        .clips
        .iter()
        .map(|clip_result| {
            let strong = strong_reports.get(&clip_result.range_id);
            let mut object = Map::new();
            object.insert(
                "rangeId".to_string(),
                Value::from(clip_result.range_id.to_string()),
            );
            // null のキーは C# と同じく省略する（WhenWritingNull）。
            if let Some(name) = plan
                .clips
                .iter()
                .find(|clip| clip.range_id == clip_result.range_id)
                .map(|clip| clip.output_file_name.clone())
            {
                object.insert("outputFileName".to_string(), Value::from(name));
            }
            object.insert(
                "outputPath".to_string(),
                Value::from(clip_result.output_path.clone()),
            );
            object.insert("size".to_string(), s(clip_result.size));
            object.insert(
                "succeeded".to_string(),
                Value::from(clip_result.succeeded && strong.map(|r| r.passed).unwrap_or(true)),
            );
            let (code, message) = if clip_result.succeeded {
                if let Some(strong) = strong.filter(|r| !r.passed) {
                    (
                        Some("strong-verification-failed".to_string()),
                        Some(strong.summary()),
                    )
                } else {
                    (None, None)
                }
            } else {
                (
                    clip_result.error_code.clone(),
                    clip_result.error_message.clone(),
                )
            };
            if let Some(code) = code {
                object.insert("errorCode".to_string(), Value::from(code));
            }
            if let Some(message) = message {
                object.insert("errorMessage".to_string(), Value::from(message));
            }
            if let Some(report) = &clip_result.verification {
                object.insert("verification".to_string(), report_json(report));
            }
            if let Some(report) = strong {
                object.insert("strongVerification".to_string(), report_json(report));
            }
            if let Some(mode) = &clip_result.audio_priming_mode {
                object.insert("audioPrimingMode".to_string(), Value::from(mode.clone()));
            }
            Value::Object(object)
        })
        .collect();

    let exit = compute_exit_code(&run, verify_level, &strong_reports);

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("export"));
    object.insert("ok".to_string(), Value::from(exit == EXIT_SUCCESS));
    object.insert("planId".to_string(), Value::from(plan.plan_id.clone()));
    object.insert(
        "source".to_string(),
        Value::from(plan.source.canonical_path.clone()),
    );
    object.insert(
        "outputDirectory".to_string(),
        Value::from(plan.output_directory.clone()),
    );
    object.insert(
        "verifyLevel".to_string(),
        Value::from(verify_level.to_string()),
    );
    object.insert("elapsedMs".to_string(), s(elapsed_ms));
    object.insert("cancelled".to_string(), Value::from(run.cancelled));
    object.insert(
        "totalEstimatedBytes".to_string(),
        s(plan.total_estimated_bytes()),
    );
    object.insert("totalSampleBytes".to_string(), s(plan.total_sample_bytes()));
    object.insert("clips".to_string(), Value::Array(clip_results));
    let mut totals = Map::new();
    totals.insert("clips".to_string(), Value::from(run.clips.len() as i64));
    totals.insert(
        "succeeded".to_string(),
        Value::from(run.succeeded().len() as i64),
    );
    totals.insert("failed".to_string(), Value::from(run.failed().len() as i64));
    object.insert("totals".to_string(), Value::Object(totals));
    write_json(object);

    for clip_result in &run.clips {
        let name = plan
            .clips
            .iter()
            .find(|clip| clip.range_id == clip_result.range_id)
            .map(|clip| clip.output_file_name.clone())
            .unwrap_or_else(|| clip_result.range_id.to_string());
        if clip_result.succeeded {
            eprintln!(
                "[保存済み] {} size={} 検証={}",
                name,
                clip_result.size,
                clip_result
                    .verification
                    .as_ref()
                    .map(|r| r.summary())
                    .unwrap_or_default()
            );
        } else {
            eprintln!(
                "[失敗] {} {}: {}",
                name,
                clip_result.error_code.clone().unwrap_or_default(),
                clip_result.error_message.clone().unwrap_or_default()
            );
        }
    }
    eprintln!(
        "合計 {:.2} 秒、成功 {}/{}",
        elapsed_ms as f64 / 1000.0,
        run.succeeded().len(),
        run.clips.len()
    );
    Ok(exit)
}

/// C# `ExportCommand.ComputeExitCode`。
fn compute_exit_code(
    run: &ExportRunResult,
    level: VerificationLevel,
    strong_reports: &HashMap<Uuid, VerificationReport>,
) -> u8 {
    if run.cancelled {
        return EXIT_ERROR;
    }
    let mut exit = EXIT_SUCCESS;
    for clip in &run.clips {
        if clip.succeeded {
            continue;
        }
        if clip.error_code.as_deref() == Some(error_codes::VERIFICATION_FAILED) {
            if exit == EXIT_SUCCESS {
                exit = EXIT_VERIFICATION_FAILED;
            }
        } else {
            exit = EXIT_ERROR;
        }
    }
    if level == VerificationLevel::Strong
        && strong_reports.values().any(|report| !report.passed)
        && exit == EXIT_SUCCESS
    {
        exit = EXIT_VERIFICATION_FAILED;
    }
    exit
}

/// C# `ExportCommand.BuildPlanAsync`。
fn build_plan(line: &CommandLine) -> Result<ExportPlan, String> {
    let source_option = line
        .value("source")
        .ok_or_else(|| "export には --source <元動画> が必要です。".to_string())?;
    let out_option = line
        .value("out")
        .ok_or_else(|| "export には --out <保存先> が必要です。".to_string())?;
    let range_values = line.values("range");
    if range_values.is_empty() {
        return Err("export には --range <開始秒>-<終了秒> が1つ以上必要です。".to_string());
    }

    let source_path = resolve_input_path(source_option)?;
    let output_directory = full_path(out_option);
    let probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    let indexer = FfprobePacketIndexer::new(Some(probe), None);
    eprintln!("入力の解析とパケット索引の構築をしています...");
    let build = indexer
        .build_detailed(&source_path, None)
        .map_err(|e| e.to_string())?;
    let eligibility = build.eligibility();
    if !eligibility.is_supported {
        let issues = eligibility
            .issues
            .iter()
            .filter(|issue| issue.severity == EligibilitySeverity::Blocking)
            .map(|issue| issue.message.clone())
            .collect::<Vec<_>>()
            .join(" / ");
        return Err(format!(
            "この動画は現在の無劣化カット方式に対応していません。 {issues}"
        ));
    }

    let total_bytes = std::fs::metadata(&source_path)
        .map_err(|e| e.to_string())?
        .len() as i64;
    eprintln!("元動画の内容指紋を計算しています...");
    let mut last_percent = -1i64;
    let sha256 = fingerprint::compute_sha256(
        &source_path,
        Some(&mut |bytes: i64| {
            if total_bytes <= 0 {
                return;
            }
            let percent = (bytes * 100 / total_bytes).clamp(0, 100);
            if percent != last_percent && percent % 10 == 0 {
                last_percent = percent;
                eprintln!("SHA-256 {percent}%");
            }
        }),
    )
    .map_err(|e| e.to_string())?;

    // C# `build.Index.Source with { Sha256 = sha256 }` → PacketIndex 再構築。
    let identity = SourceIdentity {
        sha256,
        ..build.index.source().clone()
    };
    let index = cliptrim_core::PacketIndex::new(
        identity,
        build.index.tracks().to_vec(),
        build.index.safe_boundary_pts().to_vec(),
        build.index.movie_time_base(),
    )
    .map_err(|e| e.to_string())?;

    let video_time_base = index.video().time_base();
    let planner = cliptrim_core::CutPlanner::new(index.clone());
    let names = line.values("name");
    let mut clips = Vec::with_capacity(range_values.len());
    for (i, range) in range_values.iter().enumerate() {
        let (requested_in, requested_out) = parse_range(range, video_time_base)?;
        let start = planner.snap_start_pts(requested_in);
        let end = planner.snap_end_pts(requested_out, 0);
        if end <= start {
            return Err(format!("区間が空または逆転しています: {range}"));
        }
        let name = names.get(i).cloned();
        clips.push(CutRange {
            id: Uuid::new_v4(),
            name,
            requested_in_pts: Some(requested_in),
            requested_out_pts: Some(requested_out),
            start_pts: Some(start),
            end_pts: Some(end),
            video_time_base,
            origin: ClipOrigin::Manual,
            suggestion_id: None,
            review: ReviewState::NotRequired,
        });
    }

    let clip_set = ClipSet::new(clips.clone(), None, 1);
    let existing = cliptrim_core::ClipNaming::read_existing_names(&output_directory);
    let source_file_name = Path::new(&source_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| source_path.clone());
    let plan = ExportPlanBuilder::build(
        index,
        &clip_set,
        &source_file_name,
        &output_directory,
        &existing,
        None,
        Some(ExportPlanOptions {
            include_audio_priming: !line.flag("no-include-priming"),
        }),
    );
    if plan.clips.len() != clips.len() {
        return Err(
            "保存できないクリップが含まれています（開始/終了が未設定、空、または映像0フレーム）。"
                .to_string(),
        );
    }
    Ok(plan)
}

/// C# `ExportCommand.ParseRange`。
fn parse_range(text: &str, video_time_base: TimeBase) -> Result<(i64, i64), String> {
    let Some(separator) = text.find('-') else {
        return Err(format!(
            "範囲の形式が不正です（開始秒-終了秒で指定）: {text}"
        ));
    };
    if separator == 0 || separator == text.len() - 1 {
        return Err(format!(
            "範囲の形式が不正です（開始秒-終了秒で指定）: {text}"
        ));
    }
    let start = seconds_to_ticks(&text[..separator], video_time_base)?;
    let end = seconds_to_ticks(&text[separator + 1..], video_time_base)?;
    if end <= start {
        return Err(format!("範囲が逆転しています: {text}"));
    }
    Ok((start, end))
}

/// C# `SecondsToTicks`（decimal * den/num を AwayFromZero で丸める）。
fn seconds_to_ticks(text: &str, time_base: TimeBase) -> Result<i64, String> {
    let seconds: f64 = text
        .parse()
        .map_err(|_| format!("秒として読めません: {text}"))?;
    if seconds < 0.0 {
        return Err(format!("秒として読めません: {text}"));
    }
    let ticks = seconds * time_base.denominator() as f64 / time_base.numerator() as f64;
    Ok(ticks.round() as i64)
}

/// C# `PrintPlan`。
fn print_plan(plan: &ExportPlan) {
    eprintln!(
        "保存計画: {} クリップ / 見積 {} bytes / 元動画 {}",
        plan.clips.len(),
        plan.total_estimated_bytes(),
        plan.source.canonical_path
    );
    for clip in &plan.clips {
        let length =
            format_clock((clip.video_out_pts_exclusive - clip.video_in_pts) as f64 / 15360.0);
        let audio = clip
            .audio
            .iter()
            .map(|selection| {
                format!(
                    "stream{} ord{}..{} ({}件){}",
                    selection.stream_index,
                    selection.first_ordinal,
                    selection.first_ordinal + selection.count - 1,
                    selection.count,
                    if selection.priming_ordinal >= 0 {
                        format!("+priming{}", selection.priming_ordinal)
                    } else {
                        String::new()
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "  #{} {} in={} out={} 長さ={} 映像{}フレーム 音声[{}] sample={}",
            clip.ordinal_in_list,
            clip.output_file_name,
            clip.video_in_pts,
            clip.video_out_pts_exclusive,
            length,
            clip.video_frame_count,
            audio,
            clip.sample_bytes
        );
    }
}

/// C# `MediaMath.FormatClock`（mm:ss.mmm）。
fn format_clock(seconds: f64) -> String {
    let total_ms = (seconds * 1000.0).round() as i64;
    let minutes = total_ms / 60_000;
    let secs = (total_ms % 60_000) / 1000;
    let ms = total_ms % 1000;
    format!("{minutes:02}:{secs:02}.{ms:03}")
}

/// `Path.GetFullPath` 相当（存在しなくても正規化する）。
fn full_path(path: &str) -> String {
    let candidate = PathBuf::from(path);
    let absolute = if candidate.is_absolute() {
        candidate
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(candidate),
            Err(_) => candidate,
        }
    };
    absolute.to_string_lossy().into_owned()
}

// ============================== verify ==============================

/// C# `VerifyCommand.RunAsync`。
pub fn verify_command(line: &CommandLine) -> Result<u8, String> {
    if line.positionals.len() != 1 {
        return Err("verify には plan.json または出力フォルダーが必要です。".to_string());
    }

    let level = parse_verification_level(line.value("verify"))?;
    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let cancel = CancelToken::new();
    let target = &line.positionals[0];
    let mut clips: Vec<Value> = Vec::new();
    let mut passed = true;
    let mut base_output_directory = line.value("out").map(full_path);

    let target_path = Path::new(target);
    if target_path.is_file()
        && target_path
            .extension()
            .map(|ext| ext.eq_ignore_ascii_case("json"))
            .unwrap_or(false)
    {
        let plan = plan_file_load(&full_path(target))?;
        if base_output_directory.is_none() {
            base_output_directory = Some(plan.output_directory.clone());
        }
        let base = base_output_directory.clone().unwrap();
        for clip in &plan.clips {
            let output_path = Path::new(&base)
                .join(&clip.output_file_name)
                .to_string_lossy()
                .into_owned();
            eprintln!("[検証] {}", clip.output_file_name);
            let report = verifier
                .verify(&plan, clip, &output_path, level, &cancel)
                .map_err(|e| e.to_string())?;
            passed &= report.passed;
            clips.push(verify_clip_json(
                Some(clip.range_id),
                &clip.output_file_name,
                &output_path,
                &report,
            ));
        }
    } else if target_path.is_dir() {
        let directory = full_path(target);
        if base_output_directory.is_none() {
            base_output_directory = Some(directory.clone());
        }
        let base = base_output_directory.clone().unwrap();
        let plan_file = find_first(&directory, ".cliptrim-plan.json");
        if let Some(plan_file) = plan_file {
            return verify_plan_file(&verifier, &plan_file, level, &base, &cancel);
        }

        let files = find_mp4_files(&directory);
        if files.is_empty() {
            return Err(format!("検証対象の MP4 がありません: {directory}"));
        }
        eprintln!(
            "plan が見つからないため構造検証のみ行います（パケット照合は未実施。合格にしません）。"
        );
        for file in &files {
            let name = Path::new(file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            eprintln!("[構造検証] {name}");
            let report = verifier
                .verify_structure(file, level, &cancel)
                .map_err(|e| e.to_string())?;
            passed &= report.passed;
            clips.push(verify_clip_json(None, &name, file, &report));
        }
    } else {
        return Err(format!(
            "plan.json またはフォルダーが見つかりません: {target}"
        ));
    }

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("verify"));
    object.insert("target".to_string(), Value::from(full_path(target)));
    object.insert("verifyLevel".to_string(), Value::from(level.to_string()));
    object.insert("passed".to_string(), Value::from(passed));
    object.insert("clips".to_string(), Value::Array(clips));
    write_json(object);
    eprintln!(
        "{}",
        if passed {
            "検証に合格しました。"
        } else {
            "検証に失敗した出力があります。"
        }
    );
    Ok(if passed {
        EXIT_SUCCESS
    } else {
        EXIT_VERIFICATION_FAILED
    })
}

fn verify_clip_json(
    range_id: Option<Uuid>,
    output_file_name: &str,
    output_path: &str,
    report: &VerificationReport,
) -> Value {
    let mut object = Map::new();
    if let Some(range_id) = range_id {
        object.insert("rangeId".to_string(), Value::from(range_id.to_string()));
    }
    object.insert(
        "outputFileName".to_string(),
        Value::from(output_file_name.to_string()),
    );
    object.insert(
        "outputPath".to_string(),
        Value::from(output_path.to_string()),
    );
    object.insert(
        "exists".to_string(),
        Value::from(Path::new(output_path).is_file()),
    );
    object.insert("verification".to_string(), report_json(report));
    Value::Object(object)
}

/// C# `VerifyPlanFileAsync`。
fn verify_plan_file(
    verifier: &OutputVerifier,
    plan_file: &str,
    level: VerificationLevel,
    base_output_directory: &str,
    cancel: &CancelToken,
) -> Result<u8, String> {
    let plan = plan_file_load(plan_file)?;
    let mut clips = Vec::new();
    let mut passed = true;
    for clip in &plan.clips {
        let output_path = Path::new(base_output_directory)
            .join(&clip.output_file_name)
            .to_string_lossy()
            .into_owned();
        eprintln!("[検証] {}", clip.output_file_name);
        let report = verifier
            .verify(&plan, clip, &output_path, level, cancel)
            .map_err(|e| e.to_string())?;
        passed &= report.passed;
        clips.push(verify_clip_json(
            Some(clip.range_id),
            &clip.output_file_name,
            &output_path,
            &report,
        ));
    }

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("verify"));
    object.insert("target".to_string(), Value::from(plan_file.to_string()));
    object.insert("planId".to_string(), Value::from(plan.plan_id.clone()));
    object.insert("verifyLevel".to_string(), Value::from(level.to_string()));
    object.insert("passed".to_string(), Value::from(passed));
    object.insert("clips".to_string(), Value::Array(clips));
    write_json(object);
    eprintln!(
        "{}",
        if passed {
            "検証に合格しました。"
        } else {
            "検証に失敗した出力があります。"
        }
    );
    Ok(if passed {
        EXIT_SUCCESS
    } else {
        EXIT_VERIFICATION_FAILED
    })
}

/// 指定拡張子で終わる最初のファイル（`*.<suffix>` の C# EnumerateFiles 相当）。
fn find_first(directory: &str, suffix: &str) -> Option<String> {
    let entries = std::fs::read_dir(directory).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.to_lowercase().ends_with(&suffix.to_lowercase()) {
            return Some(entry.path().to_string_lossy().into_owned());
        }
    }
    None
}

fn find_mp4_files(directory: &str) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    entry
                        .path()
                        .extension()
                        .map(|ext| ext.eq_ignore_ascii_case("mp4"))
                        .unwrap_or(false)
                })
                .map(|entry| entry.path().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|a| a.to_lowercase());
    files
}
