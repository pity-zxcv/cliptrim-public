//! `export` / `verify` コマンド（C# `ExportCommand` / `VerifyCommand` / `PlanFile` の移植）。
//! 終了コード・JSON の形は C# と同じに揃える（差分試験: tests/differential/）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Map, Value};
use uuid::Uuid;

use cliptrim_core::capacity::{WORKING_MINIMUM, WORKING_RATIO};
use cliptrim_core::{
    ClipOrigin, ClipSet, CutRange, EligibilitySeverity, ExportPlan, ExportPlanBuilder,
    ExportPlanOptions, ExportRunResult, ReviewState, SourceIdentity, TimeBase, VerificationLevel,
    VerificationReport,
};
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::datetime::format_round_trip_utc;
use cliptrim_media::export::{OutputVerifier, error_codes};
use cliptrim_media::probe::fingerprint;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_pipeline::ExportServices;
use cliptrim_storage::paths::ClipTrimPaths;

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
// C# `PlanFile` と同じ JSON。実装は cliptrim-pipeline（画面の Backend と共有する）。

fn plan_file_save(path: &str, plan: &ExportPlan) -> Result<(), String> {
    cliptrim_pipeline::plan_file::save_new(path, plan)
}

fn plan_file_load(path: &str) -> Result<ExportPlan, String> {
    cliptrim_pipeline::plan_file::load(path)
}

// ============================== export ==============================

/// C# `ExportCommand.RunAsync`。
pub fn export_command(line: &CommandLine) -> Result<u8, String> {
    if let Some(path) = line.value("plan-out") {
        cliptrim_storage::atomic_json::check_new_path(Path::new(path))
            .map_err(|e| format!("--plan-out: {e}"))?;
    }
    let verify_level = parse_verification_level(line.value("verify"))?;
    let paths = ClipTrimPaths::from_base(line.value("data-dir"));
    let locator = Arc::new(MediaToolLocator::create_default());

    let (mut plan, video_time_base) = if let Some(plan_path) = line.value("plan") {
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
        validate_plan_output_names(&plan)?;
        eprintln!(
            "plan を読み込みました: {} クリップ planId={}",
            plan.clips.len(),
            plan.plan_id
        );
        let time_base = crate::tooling::probe_document(&plan.source.canonical_path)
            .ok()
            .and_then(|probe| probe.result.video().map(|v| v.time_base));
        (plan, time_base)
    } else {
        let (plan, time_base) = build_plan(line)?;
        (plan, Some(time_base))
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
    let services = ExportServices::with_parts(
        paths,
        locator,
        Arc::new(OutputVerifier::new(MediaToolLocator::create_default())),
        None,
    )
    .map_err(|e| e.to_string())?;
    let status = services
        .inspect_storage(&plan.output_directory, required_bytes)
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

    let _plan_lease = services
        .reserve_plan_id(&mut plan)
        .map_err(|e| format!("保存記録を確保できません: {e}"))?;
    print_plan(&plan, video_time_base);
    if include_priming {
        eprintln!(
            "AAC の直前 access unit（priming）を物理保存します。音声のみの MP4 を一時作成して 2 入力で保存し、保持できない素材では自動で単一入力へ戻します（--no-include-priming で無効化）。"
        );
    }

    let cancel = CancelToken::new();
    let timer = Instant::now();
    let run = services.exporter().run(&plan, None, &cancel);
    let elapsed_ms = timer.elapsed().as_millis() as i64;
    let exported = run.plan_as_exported(&plan);

    let mut strong_reports: HashMap<Uuid, VerificationReport> = HashMap::new();
    if verify_level == VerificationLevel::Strong && run.clips.iter().any(|c| c.succeeded) {
        let verification = services.verifier().for_plan(&exported);
        for clip_result in run.clips.iter().filter(|clip| clip.succeeded) {
            let Some(clip) = exported
                .clips
                .iter()
                .find(|clip| clip.range_id == clip_result.range_id)
            else {
                continue;
            };
            eprintln!("[強検証] {}", clip.output_file_name);
            match verification.verify(
                clip,
                &clip_result.output_path,
                VerificationLevel::Strong,
                &cancel,
            ) {
                Ok(report) => {
                    strong_reports.insert(clip.range_id, report);
                }
                Err(error) => {
                    eprintln!("[強検証エラー] {}: {error}", clip.output_file_name);
                    strong_reports.insert(
                        clip.range_id,
                        VerificationReport {
                            completed_at: cliptrim_core::Timestamp::from_system_time(
                                std::time::SystemTime::now(),
                            ),
                            level: VerificationLevel::Strong,
                            passed: false,
                            checks: vec![cliptrim_core::VerificationCheck::new(
                                cliptrim_core::VerificationCheckCode::FullDecode,
                                false,
                                error.to_string(),
                            )],
                            tool_name: "cliptrim-cli".to_string(),
                            tool_version: env!("CARGO_PKG_VERSION").to_string(),
                        },
                    );
                }
            }
        }
    }

    let exit = compute_exit_code(&run, verify_level, &strong_reports);
    if exit == EXIT_SUCCESS
        && run.completed_plan(&plan)
        && let Some(plan_out) = line.value("plan-out")
    {
        plan_file_save(plan_out, &exported)?;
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
            if let Some(name) = exported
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
        let name = exported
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
fn build_plan(line: &CommandLine) -> Result<(ExportPlan, TimeBase), String> {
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
    eprintln!("入力の解析とパケット索引の構築をしています...");
    let build = crate::tooling::build_index_detailed(&source_path)?;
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
        build.index.iter_tracks().cloned().collect(),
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
    Ok((plan, video_time_base))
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
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(format!("秒として読めません: {text}"));
    }
    let ticks = seconds * time_base.denominator() as f64 / time_base.numerator() as f64;
    let rounded = ticks.round();
    if !rounded.is_finite() || rounded < 0.0 || rounded >= i64::MAX as f64 {
        return Err(format!("秒として読めません: {text}"));
    }
    Ok(rounded as i64)
}

/// C# `PrintPlan`。
fn print_plan(plan: &ExportPlan, video_time_base: Option<TimeBase>) {
    eprintln!(
        "保存計画: {} クリップ / 見積 {} bytes / 元動画 {}",
        plan.clips.len(),
        plan.total_estimated_bytes(),
        plan.source.canonical_path
    );
    for clip in &plan.clips {
        let length = clip
            .video_out_pts_exclusive
            .checked_sub(clip.video_in_pts)
            .zip(video_time_base)
            .map(|(ticks, base)| format_clock(base.to_seconds(ticks)))
            .unwrap_or_else(|| "不明".to_string());
        let audio = clip
            .audio
            .iter()
            .map(|selection| {
                format!(
                    "stream{} ord{}..{} ({}件){}",
                    selection.stream_index,
                    selection.first_ordinal,
                    i64::from(selection.first_ordinal) + i64::from(selection.count) - 1,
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
    if !line.has_single_argument() {
        return Err("verify には plan.json または出力フォルダーが必要です。".to_string());
    }

    let level = parse_verification_level(line.value("verify"))?;
    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let cancel = CancelToken::new();
    let target = line.argument(0).expect("checked argument count");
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
        validate_plan_output_names(&plan)?;
        if base_output_directory.is_none() {
            base_output_directory = Some(plan.output_directory.clone());
        }
        let base = base_output_directory.clone().unwrap();
        let verification = verifier.for_plan(&plan);
        for clip in &plan.clips {
            let output_path = Path::new(&base)
                .join(&clip.output_file_name)
                .to_string_lossy()
                .into_owned();
            eprintln!("[検証] {}", clip.output_file_name);
            let report = verification
                .verify(clip, &output_path, level, &cancel)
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
        let plan_file = single_plan(&directory)?;
        if let Some(plan_file) = plan_file {
            eprintln!("検証対象は次の計画に記録された出力のみです: {plan_file}");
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

/// 計画ファイルから読む出力名は、出力フォルダー内の単一ファイル名に限る。
/// `..\\` や絶対パスで `--out` の外へ書かない。
fn validate_plan_output_names(plan: &ExportPlan) -> Result<(), String> {
    use std::path::Component;
    let mut seen = std::collections::HashSet::new();
    for clip in &plan.clips {
        let name = &clip.output_file_name;
        let plain = !name.trim().is_empty() && !name.contains(['/', '\\', ':', '\0']) && {
            let mut components = Path::new(name).components();
            matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
        };
        if !plain {
            return Err(format!("plan の出力ファイル名が不正です: {name}"));
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(format!("plan に重複した出力ファイル名があります: {name}"));
        }
    }
    Ok(())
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
    validate_plan_output_names(&plan)?;
    let mut clips = Vec::new();
    let mut passed = true;
    let verification = verifier.for_plan(&plan);
    for clip in &plan.clips {
        let output_path = Path::new(base_output_directory)
            .join(&clip.output_file_name)
            .to_string_lossy()
            .into_owned();
        eprintln!("[検証] {}", clip.output_file_name);
        let report = verification
            .verify(clip, &output_path, level, cancel)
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

fn single_plan(directory: &str) -> Result<Option<String>, String> {
    let mut found = None;
    for entry in std::fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".cliptrim-plan.json")
        {
            if found.is_some() {
                return Err(
                    "保存計画が複数あります。検証する計画ファイルを指定してください。".into(),
                );
            }
            found = Some(entry.path().to_string_lossy().into_owned());
        }
    }
    Ok(found)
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
