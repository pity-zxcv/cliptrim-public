//! 保存・強検証・元の録画の削除・保存先。組み立ては cliptrim-pipeline の `ExportServices`
//! （cli `export` と同じ順序: 索引 → SHA-256 → 吸着 → 保存計画 → 空きの確認 → ffmpeg
//! `-c copy` → 標準検証 → receipt）。画面だけでなくここでも安全の規則を守る（fail-closed）。

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use uuid::Uuid;

use cliptrim_core::capacity::{WORKING_MINIMUM, WORKING_RATIO};
use cliptrim_core::{
    ClipNaming, ClipSet, CutPlanner, CutRange, ExportClipResult, ExportPlan, ExportPlanBuilder,
    ExportPlanOptions, ExportProgress, ExportRunResult, MediaTime, PacketIndex, ReviewState,
    SourceIdentity, TimeBase, Timestamp,
};
use cliptrim_media::CancelToken;
use cliptrim_media::export::strong_verification::StrongVerificationService;
use cliptrim_media::probe::fingerprint;
use cliptrim_pipeline::{ReceiptVerificationService, SpawnStrongVerification, plan_file};

use super::ledger::{SavedAttention, SavedClip, SavedRecord};
use super::{Shared, VerifyEntry, attention, file_key};
use crate::backend::*;

// ───────────────────────── 保存先 ─────────────────────────

fn effective_output_dir(s: &Shared) -> Option<(PathBuf, bool)> {
    if let Some(d) = s.settings.last_output_directory() {
        return Some((PathBuf::from(d), false));
    }
    let dir = s.st.lock().unwrap().dir.clone()?;
    Some((dir.join("Clips"), true))
}

pub(super) fn output_dir(s: &Arc<Shared>) -> Option<OutputDirInfo> {
    let (dir, is_default) = effective_output_dir(s)?;
    let status = s
        .services
        .as_ref()
        .and_then(|svc| svc.inspect_storage(&dir.to_string_lossy(), 0).ok());
    let mut problem = status.as_ref().and_then(|st| st.problem.clone());
    if problem.is_none() {
        problem = s.st.lock().unwrap().output_problem.clone();
    }
    Some(OutputDirInfo {
        dir,
        is_default,
        free_bytes: status.map(|st| st.free_bytes),
        problem,
    })
}

// ───────────────────────── 保存 ─────────────────────────

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn approved_ticks(range: &TimeRange, target: TimeBase) -> Result<(i64, i64), String> {
    let start = range
        .start
        .convert(target)
        .map_err(|e| e.to_string())?
        .ticks();
    let end = range
        .end
        .convert(target)
        .map_err(|e| e.to_string())?
        .ticks();
    Ok((start, end))
}

/// 確認画面で確かめた実体と正規化済み範囲を、保存の要求と現在の実体に照合する。
fn validate_export_approval(req: &ExportRequest) -> Result<(), String> {
    if !same_path(&req.approval.path, &req.source) {
        return Err("確認した録画と保存する録画が違います".to_string());
    }
    if req.approval.ranges.len() != req.clips.len() {
        return Err("確認した範囲と保存する範囲が違います".to_string());
    }
    for (approved, clip) in req.approval.ranges.iter().zip(&req.clips) {
        let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
            return Err("保存する範囲がありません".to_string());
        };
        let (approved_start, approved_end) = approved_ticks(approved, clip.video_time_base)?;
        if approved_start != start || approved_end != end {
            return Err("確認した範囲と保存する範囲が違います".to_string());
        }
    }
    let (size, mtime) = file_key(&req.source);
    if size != req.approval.size || mtime != req.approval.last_write_time.utc_ticks() {
        return Err(crate::backend::REASON_SOURCE_CHANGED.to_string());
    }
    Ok(())
}

pub(super) fn start_export(s: &Arc<Shared>, req: &ExportRequest) -> BackendResult<JobId> {
    // 範囲ごとの確認済みフラグ（ui-spec v4 §13.1-11）。未確認が 1 つでもあれば拒否。
    if req.clips.is_empty() || req.clips.iter().any(|c| !c.is_complete()) {
        return Err(BackendError::ExportRejected(
            "保存する範囲がありません".to_string(),
        ));
    }
    if req.clips.iter().any(|c| c.review != ReviewState::Approved) {
        return Err(BackendError::ExportRejected(
            "確かめていない範囲があります".to_string(),
        ));
    }
    if s.services.is_none() {
        return Err(BackendError::ExportRejected(
            "保存の準備ができていません".to_string(),
        ));
    }
    if !req.source.is_file() {
        return Err(BackendError::NotFound(req.source.display().to_string()));
    }
    if s.listed(&req.source).is_some_and(|l| l.is_writing) {
        return Err(BackendError::StillWriting(req.source.display().to_string()));
    }
    if let Err(message) = validate_export_approval(req) {
        return Err(BackendError::ExportRejected(message));
    }
    if s.ledger
        .get(
            &req.source,
            req.approval.size,
            req.approval.last_write_time.utc_ticks(),
        )
        .is_some_and(|r| r.deleted)
    {
        return Err(BackendError::ExportRejected(
            "元の録画を削除済みです".to_string(),
        ));
    }
    {
        let mut st = s.st.lock().unwrap();
        if st.exporting.get(&req.source).is_some_and(|e| e.running) {
            return Err(BackendError::ExportRejected(
                "この録画は保存しています".to_string(),
            ));
        }
        st.failed.remove(&req.source);
        st.skipped.remove(&req.source);
        st.export_keys.insert(
            req.source.clone(),
            (req.approval.size, req.approval.last_write_time.utc_ticks()),
        );
        st.exporting.insert(
            req.source.clone(),
            ExportState {
                running: true,
                progress: ExportProgress::preparing(None),
                result: None,
            },
        );
    }
    let cancel = CancelToken::new();
    let job = s.new_job(Some(cancel.clone()));
    s.emit(BackendEvent::ExportChanged {
        path: req.source.clone(),
    });
    s.emit(BackendEvent::RecordingsChanged);
    let (s2, req) = (s.clone(), req.clone());
    let source = req.source.clone();
    let key = (req.approval.size, req.approval.last_write_time.utc_ticks());
    match std::thread::Builder::new()
        .name("cliptrim-export".into())
        .spawn(move || {
            let outcome = run_export(&s2, &req, &cancel, job);
            finish_export(&s2, &req, outcome, job);
        }) {
        Ok(_) => Ok(job),
        Err(e) => Err(export_spawn_failed(s, source, key, job, e)),
    }
}

/// 起動できなかった保存を「保存中」のまま残さず、失敗で終端化する。
fn export_spawn_failed(
    s: &Arc<Shared>,
    source: PathBuf,
    key: (i64, i64),
    job: JobId,
    error: std::io::Error,
) -> BackendError {
    let message = "保存を始められませんでした".to_string();
    {
        let mut st = s.st.lock().unwrap();
        st.failed.insert(source.clone(), key);
        if let Some(export) = st.exporting.get_mut(&source) {
            export.running = false;
        }
    }
    s.set_job(
        job,
        JobStatus::Failed {
            message: message.clone(),
        },
    );
    s.emit(BackendEvent::ExportChanged {
        path: source.clone(),
    });
    s.emit(BackendEvent::ExportFinished {
        path: source,
        succeeded: false,
        message: Some(message),
    });
    BackendError::Io(error)
}

/// 保存の結果（成功なら計画と実行結果）。
type ExportOutcomeResult = Result<(ExportPlan, ExportRunResult), String>;

fn run_export(
    s: &Arc<Shared>,
    req: &ExportRequest,
    cancel: &CancelToken,
    job: JobId,
) -> ExportOutcomeResult {
    let services = s.services.as_ref().ok_or("保存の準備ができていません")?;
    let path = &req.source;
    validate_export_approval(req)?;
    let set_stage = |message: &str| {
        s.set_job(
            job,
            JobStatus::Running {
                fraction: None,
                message: Some(message.to_string()),
            },
        );
    };
    set_stage("索引を確かめています");
    let cached = s.with_media(path, |m| m.index.clone().zip(m.index_eligibility.clone()));
    let (index, eligibility) = match cached {
        Some(x) => x,
        None => {
            let (i, e) = super::media::build_index(path)?;
            (Arc::new(i), e)
        }
    };
    if !eligibility.is_supported {
        let why = eligibility
            .blocking()
            .map(|i| i.message.clone())
            .collect::<Vec<_>>()
            .join(" / ");
        return Err(format!("この録画は保存できない形式です {why}"));
    }
    // 録画の実体が開いたときと同じか（不変条件 4 の材料: パス・大きさ・更新時刻）。
    let src = index.source().clone();
    let (size, mtime) = file_key(path);
    if size != src.size || mtime != src.last_write_utc_ticks {
        return Err(crate::backend::REASON_SOURCE_CHANGED.to_string());
    }
    set_stage("元の録画の指紋を計算しています");
    let sha256 =
        fingerprint::compute_sha256(&path.to_string_lossy(), None).map_err(|e| e.to_string())?;
    cancel.check().map_err(|e| e.to_string())?;
    let identity = SourceIdentity { sha256, ..src };
    let index = PacketIndex::new(
        identity,
        index.tracks().to_vec(),
        index.safe_boundary_pts().to_vec(),
        index.movie_time_base(),
    )
    .map_err(|e| e.to_string())?;
    let tb = index.video().time_base();
    let planner = CutPlanner::new(index.clone());
    let mut clips: Vec<CutRange> = Vec::with_capacity(req.clips.len());
    for (i, c) in req.clips.iter().enumerate() {
        let (Some(a), Some(b)) = (c.start_pts, c.end_pts) else {
            continue;
        };
        let a = cliptrim_core::rescale(a, c.video_time_base, tb).map_err(|e| e.to_string())?;
        let b = cliptrim_core::rescale(b, c.video_time_base, tb).map_err(|e| e.to_string())?;
        // 画面は吸着済みだが、保存計画の吸着は core で決め直す（見えている範囲 = 保存する範囲）。
        let start = planner.snap_start_pts(a);
        let end = planner.snap_end_pts(b, 0);
        if end <= start {
            return Err("範囲が空です".to_string());
        }
        let Some(approved) = req.approval.ranges.get(i) else {
            return Err("確認した範囲と保存する範囲が違います".to_string());
        };
        let (approved_start, approved_end) = approved_ticks(approved, tb)?;
        if approved_start != start || approved_end != end {
            return Err("確認した範囲と保存する範囲が違います".to_string());
        }
        clips.push(CutRange {
            id: c.id,
            name: None,
            requested_in_pts: Some(a),
            requested_out_pts: Some(b),
            start_pts: Some(start),
            end_pts: Some(end),
            video_time_base: tb,
            origin: c.origin,
            suggestion_id: c.suggestion_id,
            review: c.review,
        });
    }
    let out_dir = req.output_dir.to_string_lossy().into_owned();
    let _ = std::fs::create_dir_all(&req.output_dir);
    let existing = ClipNaming::read_existing_names(&out_dir);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clip_set = ClipSet::new(clips.clone(), None, 1);
    let plan = ExportPlanBuilder::build(
        index,
        &clip_set,
        &file_name,
        &out_dir,
        &existing,
        None,
        Some(ExportPlanOptions {
            include_audio_priming: true,
        }),
    );
    if plan.clips.len() != clips.len() {
        return Err("保存できない範囲があります".to_string());
    }
    // 空きの確認（cli export と同じ: 見積もり + 作業余裕）。足りなければ保存を止める。
    let working =
        WORKING_MINIMUM.max((plan.total_estimated_bytes() as f64 * WORKING_RATIO).ceil() as i64);
    let required = plan.total_estimated_bytes().saturating_add(working);
    let status = services
        .inspect_storage(&out_dir, required)
        .map_err(|e| e.to_string())?;
    if !status.is_usable() {
        let why = status
            .problem
            .unwrap_or_else(|| crate::backend::REASON_NO_SPACE.to_string());
        s.st.lock().unwrap().output_problem = Some(why.clone());
        s.emit(BackendEvent::SettingsChanged);
        return Err(why);
    }
    set_stage("保存しています");
    // 保存器がソースを開く直前にも、確認した実体と範囲を照合する。
    validate_export_approval(req)?;
    let s3 = s.clone();
    let src_path = path.clone();
    let progress = move |p: ExportProgress| {
        if let Some(e) = s3.st.lock().unwrap().exporting.get_mut(&src_path) {
            e.progress = p;
        }
        s3.emit(BackendEvent::ExportChanged {
            path: src_path.clone(),
        });
    };
    let run = services.run_export(&plan, Some(&progress), cancel);
    Ok((plan, run))
}

fn finish_export(s: &Arc<Shared>, req: &ExportRequest, outcome: ExportOutcomeResult, job: JobId) {
    let path = &req.source;
    let key = (req.approval.size, req.approval.last_write_time.utc_ticks());
    let mut ledger_write_failed = false;
    let (succeeded, message) = match outcome {
        Ok((plan, run)) if run.completed_plan(&plan) => {
            let record = match remember(s, req, &plan, &run) {
                Ok(record) => Some(record),
                Err(error) => {
                    ledger_write_failed = true;
                    eprintln!("保存履歴を書けませんでした: {error}");
                    None
                }
            };
            // 学習の記録（範囲数の判定は記録係が行う。fail-open）。
            if let Some(l) = s.learning.get() {
                let recorder = l.recorder.clone();
                let (plan, run) = (plan.clone(), run.clone());
                let _ = std::thread::Builder::new()
                    .name("record-commit".into())
                    .spawn(move || {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            recorder.record_commit(&plan, &run)
                        }));
                    });
            }
            let mut st = s.st.lock().unwrap();
            st.output_problem = None;
            st.runs.insert(path.clone(), run.clone());
            if let Some(record) = record {
                st.verify.insert(
                    path.clone(),
                    VerifyEntry {
                        state: VerificationState::None,
                        plan_id: Some(record.plan_id.clone()),
                        generation: Some(record.generation),
                    },
                );
            } else {
                // 履歴を書けなかった保存は片付けの材料にしない（再起動後と食い違わないように）。
                st.verify.remove(path);
            }
            if let Some(e) = st.exporting.get_mut(path) {
                e.running = false;
                e.result = Some(outcome_of(&run));
            }
            drop(st);
            // ハイライトエディタの共有キャッシュだけを裏で温める。失敗しても保存へは返さない。
            if crate::ui_prefs::load().highlight_preanalysis {
                s.preanalysis.enqueue(run.clips.iter().filter_map(|clip| {
                    clip.succeeded
                        .then(|| PathBuf::from(&clip.output_path))
                        .filter(|path| path.is_file())
                }));
            }
            (true, None)
        }
        Ok((_, run)) => {
            let message = run
                .clips
                .iter()
                .find(|c| !c.succeeded)
                .and_then(|c| c.error_message.clone())
                .unwrap_or_else(|| {
                    if run.cancelled {
                        "取り消しました".to_string()
                    } else {
                        "保存できませんでした".to_string()
                    }
                });
            let mut st = s.st.lock().unwrap();
            st.failed.insert(path.clone(), key);
            if let Some(e) = st.exporting.get_mut(path) {
                e.running = false;
                e.result = Some(outcome_of(&run));
            }
            (false, Some(message))
        }
        Err(message) => {
            let mut st = s.st.lock().unwrap();
            st.failed.insert(path.clone(), key);
            if let Some(e) = st.exporting.get_mut(path) {
                e.running = false;
            }
            (false, Some(message))
        }
    };
    s.set_job(
        job,
        if succeeded {
            JobStatus::Completed
        } else {
            JobStatus::Failed {
                message: message.clone().unwrap_or_default(),
            }
        },
    );
    s.emit(BackendEvent::ExportChanged { path: path.clone() });
    s.emit(BackendEvent::ExportFinished {
        path: path.clone(),
        succeeded,
        message,
    });
    s.emit(BackendEvent::RecordingsChanged);
    if ledger_write_failed {
        s.emit(BackendEvent::Notice {
            message: "保存しましたが、保存履歴を書けませんでした".to_string(),
        });
    }
    if succeeded && !ledger_write_failed {
        // 保存のすぐあとに強検証（backend が自分で始める。ui-spec v4 §12 の推奨）。
        enqueue_verification(s, path);
    }
}

fn outcome_of(run: &ExportRunResult) -> ExportOutcome {
    ExportOutcome {
        cancelled: run.cancelled,
        clips: run
            .clips
            .iter()
            .map(|c| ExportedClip {
                range_id: c.range_id,
                output_path: PathBuf::from(&c.output_path),
                succeeded: c.succeeded,
                size: c.size,
                error_code: c.error_code.clone(),
                error_message: c.error_message.clone(),
            })
            .collect(),
    }
}

/// 保存の控え（計画ファイル・範囲・出力・盛り上がり）を書く。
/// 控える計画は、実際に書き出した構成にする。音声の先行サンプルを保持できず単一入力へ
/// 戻した範囲は `effective_clip` が実物で、元の計画のまま控えると再起動後の強検証が通らない。
fn plan_as_exported(plan: &ExportPlan, run: &ExportRunResult) -> ExportPlan {
    let mut exported = plan.clone();
    for clip in &mut exported.clips {
        if let Some(effective) = run
            .clips
            .iter()
            .find(|r| r.range_id == clip.range_id)
            .and_then(|r| r.effective_clip.as_ref())
        {
            *clip = effective.clone();
        }
    }
    exported
}

fn remember(
    s: &Arc<Shared>,
    req: &ExportRequest,
    plan: &ExportPlan,
    run: &ExportRunResult,
) -> Result<SavedRecord, String> {
    let plan_path = s.ledger.plan_path(&plan.plan_id);
    if let Err(e) = plan_file::save(&plan_path.to_string_lossy(), &plan_as_exported(plan, run)) {
        return Err(format!("保存計画を控えられませんでした: {e}"));
    }
    let tb = plan.movie_time_base;
    let video_tb = plan
        .clips
        .first()
        .map(|_| {
            s.index_of(&req.source)
                .map(|i| i.video().time_base())
                .unwrap_or(tb)
        })
        .unwrap_or(tb);
    let ranges: Vec<(i64, i64)> = plan
        .clips
        .iter()
        .map(|c| (c.video_in_pts, c.video_out_pts_exclusive))
        .collect();
    let duration_ticks = s
        .with_media(&req.source, |m| m.probe.as_ref().map(|p| p.duration_ticks))
        .unwrap_or_else(|| ranges.iter().map(|r| r.1).max().unwrap_or(0));
    // 枠の外の盛り上がり（提案のスコア、無ければ波形）。
    let (boundaries, scores, peaks) = s.with_media(&req.source, |m| {
        (
            m.index
                .as_ref()
                .map(|i| {
                    i.safe_boundary_pts()
                        .iter()
                        .map(|p| video_tb.to_seconds(*p))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            m.suggestion
                .as_ref()
                .map(|v| v.segment_scores.clone())
                .unwrap_or_default(),
            m.wave
                .as_ref()
                .map(|w| w.peaks.to_vec())
                .unwrap_or_default(),
        )
    });
    let kept_s: Vec<(f64, f64)> = ranges
        .iter()
        .map(|(a, b)| (video_tb.to_seconds(*a), video_tb.to_seconds(*b)))
        .collect();
    let candidates = attention::find(
        &boundaries,
        video_tb.to_seconds(duration_ticks),
        &kept_s,
        &scores,
        &peaks,
    );
    let record = SavedRecord {
        source_path: req.source.to_string_lossy().into_owned(),
        size: plan.source.size,
        last_write_utc_ticks: plan.source.last_write_utc_ticks,
        time_base: (video_tb.numerator(), video_tb.denominator()),
        duration_ticks,
        ranges,
        plan_id: plan.plan_id.clone(),
        plan_file: plan_path.to_string_lossy().into_owned(),
        clips: run
            .clips
            .iter()
            .map(|c| SavedClip {
                range_id: c.range_id.to_string(),
                output_path: c.output_path.clone(),
                size: c.size,
            })
            .collect(),
        completed_at_utc_ticks: run.completed_at.utc_ticks(),
        kept_bytes: run.clips.iter().map(|c| c.size).sum(),
        attention: candidates
            .iter()
            .map(|c| SavedAttention {
                at: video_tb.from_seconds(c.start),
                label: c.label.clone(),
                dismissed: false,
            })
            .collect(),
        generation: 0,
        deleted: false,
    };
    s.ledger
        .upsert(record)
        .map_err(|error| format!("saved.json を書けませんでした: {error}"))
}

/// 控えから計画と実行結果を組み立てる（再起動後の強検証・削除用）。
fn plan_and_run(
    s: &Arc<Shared>,
    path: &Path,
) -> Option<(SavedRecord, ExportPlan, ExportRunResult)> {
    let record = s.ledger.get_by_path(path)?;
    let plan = plan_file::load(&record.plan_file).ok()?;
    if plan.plan_id != record.plan_id
        || !same_path(Path::new(&plan.source.canonical_path), path)
        || plan.source.size != record.size
        || plan.source.last_write_utc_ticks != record.last_write_utc_ticks
    {
        return None;
    }
    let in_memory =
        s.st.lock()
            .unwrap()
            .runs
            .get(path)
            .filter(|r| r.plan_id == plan.plan_id)
            .cloned();
    let run = in_memory.unwrap_or_else(|| ExportRunResult {
        plan_id: record.plan_id.clone(),
        clips: record
            .clips
            .iter()
            .filter_map(|c| {
                Some(ExportClipResult {
                    range_id: Uuid::parse_str(&c.range_id).ok()?,
                    output_path: c.output_path.clone(),
                    succeeded: true,
                    size: c.size,
                    verification: None,
                    error_code: None,
                    error_message: None,
                    audio_priming_mode: None,
                    effective_clip: None,
                })
            })
            .collect(),
        cancelled: false,
        completed_at: Timestamp::from_utc_ticks(record.completed_at_utc_ticks),
    });
    Some((record, plan, run))
}

// ───────────────────────── 強検証 ─────────────────────────

/// 照合の状態（receipt が全部 Strong なら Ready。保存領域が正本）。
pub(super) fn verification_of(s: &Arc<Shared>, path: &Path) -> VerificationState {
    if let Some(v) = s.st.lock().unwrap().verify.get(path) {
        return v.state.clone();
    }
    // receipt は保存の記録と範囲があるときだけ読む（録画だけが並ぶ起動時はディスクを見ない）。
    let has_saved_clip = s.ledger.get_by_path(path).is_some_and(|record| {
        record
            .clips
            .iter()
            .any(|c| Uuid::parse_str(&c.range_id).is_ok())
    });
    let receipts = if has_saved_clip {
        s.services
            .as_ref()
            .map(|services| services.load_receipts())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    verification_of_uncached(s, path, &receipts)
}

fn receipts_ready(
    s: &Arc<Shared>,
    path: &Path,
    receipts: &[cliptrim_storage::domain::OutputReceipt],
) -> VerificationState {
    let Some(record) = s.ledger.get_by_path(path) else {
        return VerificationState::None;
    };
    let wanted: Vec<Uuid> = record
        .clips
        .iter()
        .filter_map(|c| Uuid::parse_str(&c.range_id).ok())
        .collect();
    if wanted.is_empty() || wanted.len() != record.clips.len() {
        return VerificationState::None;
    }
    let strong = wanted.iter().all(|id| {
        receipts.iter().any(|r| {
            r.plan_id == record.plan_id
                && r.range_id == *id
                && r.verified
                && r.verified_level == cliptrim_storage::domain::VerificationLevel::Strong
        })
    });
    if strong {
        VerificationState::Ready
    } else {
        VerificationState::None
    }
}

fn verification_of_uncached(
    s: &Arc<Shared>,
    path: &Path,
    receipts: &[cliptrim_storage::domain::OutputReceipt],
) -> VerificationState {
    if s.services.is_none() {
        return VerificationState::None;
    }
    let state = receipts_ready(s, path, receipts);
    let (plan_id, generation) = s
        .ledger
        .get_by_path(path)
        .map(|r| (Some(r.plan_id), Some(r.generation)))
        .unwrap_or((None, None));
    s.st.lock().unwrap().verify.insert(
        path.to_path_buf(),
        VerifyEntry {
            state: state.clone(),
            plan_id,
            generation,
        },
    );
    state
}

pub(super) fn enqueue_verification(s: &Arc<Shared>, path: &Path) {
    let Some(record) = s.ledger.get_by_path(path) else {
        return;
    };
    if record.deleted {
        return;
    }
    match verification_of(s, path) {
        VerificationState::Ready | VerificationState::Running { .. } => return,
        _ => {}
    }
    let (lock, cv) = &s.verify_queue;
    let mut q = lock.lock().unwrap();
    if !q.iter().any(|p| p == path) {
        q.push_back(path.to_path_buf());
        s.st.lock().unwrap().verify.insert(
            path.to_path_buf(),
            VerifyEntry {
                state: VerificationState::Running {
                    fraction: Some(0.0),
                },
                plan_id: Some(record.plan_id.clone()),
                generation: Some(record.generation),
            },
        );
        s.emit(BackendEvent::VerificationChanged {
            path: path.to_path_buf(),
        });
    }
    cv.notify_all();
}

/// 強検証のスレッド（一度に 1 本。`ReceiptVerificationService` は実行中の 1 件だけを見る）。
pub(super) fn spawn_verifier(s: &Arc<Shared>) {
    let weak = Arc::downgrade(s);
    std::thread::Builder::new()
        .name("cliptrim-verify".into())
        .spawn(move || {
            loop {
                let next = {
                    let Some(s) = weak.upgrade() else { return };
                    let (lock, cv) = &s.verify_queue;
                    let mut q = lock.lock().unwrap();
                    while q.is_empty() && !s.shutdown.load(Ordering::SeqCst) {
                        q = cv.wait_timeout(q, Duration::from_secs(1)).unwrap().0;
                        if Arc::strong_count(&s) <= 1 {
                            return;
                        }
                    }
                    if s.shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    q.pop_front()
                };
                let Some(path) = next else { continue };
                let Some(s) = weak.upgrade() else { return };
                verify_one(&s, &path);
            }
        })
        .expect("強検証のスレッドを作れません");
}

fn set_verify(s: &Arc<Shared>, path: &Path, state: VerificationState) {
    let mut st = s.st.lock().unwrap();
    let mut entry = st.verify.get(path).cloned().unwrap_or(VerifyEntry {
        state: VerificationState::None,
        plan_id: None,
        generation: None,
    });
    entry.state = state;
    st.verify.insert(path.to_path_buf(), entry);
}

fn set_verify_ready(s: &Arc<Shared>, path: &Path, plan_id: String, generation: u64) {
    s.st.lock().unwrap().verify.insert(
        path.to_path_buf(),
        VerifyEntry {
            state: VerificationState::Ready,
            plan_id: Some(plan_id),
            generation: Some(generation),
        },
    );
}

fn verify_one(s: &Arc<Shared>, path: &Path) {
    let fail = |message: String| {
        set_verify(s, path, VerificationState::Failed { message });
        s.emit(BackendEvent::VerificationChanged {
            path: path.to_path_buf(),
        });
        s.emit(BackendEvent::RecordingsChanged);
    };
    let Some(services) = s.services.as_ref() else {
        return fail("保存の準備ができていません".into());
    };
    let Some((record, plan, run)) = plan_and_run(s, path) else {
        return fail("保存の記録を読めませんでした".into());
    };
    let verified_plan_id = record.plan_id.clone();
    let verified_from_generation = record.generation;
    let (exit_tx, exit_rx) = mpsc::channel::<bool>();
    let inner = Arc::new(StrongVerificationService::new(services.verifier().clone()));
    let driver = SpawnStrongVerification::with_spawn(inner, {
        let exit_tx = exit_tx.clone();
        move |work| {
            let exit_tx = exit_tx.clone();
            let thread_tx = exit_tx.clone();
            let spawned = std::thread::Builder::new()
                .name("cliptrim-strong-verify".into())
                .spawn(move || {
                    let panicked =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err();
                    let _ = thread_tx.send(panicked);
                });
            if spawned.is_err() {
                let _ = exit_tx.send(true);
            }
        }
    });
    let service = ReceiptVerificationService::new(Arc::new(driver), services.receipts().clone());
    let (tx, rx) = mpsc::channel::<cliptrim_core::StrongVerificationState>();
    let s2 = s.clone();
    let p2 = path.to_path_buf();
    service.set_on_state_changed(Some(Arc::new(move |state| {
        if state.running {
            set_verify(
                &s2,
                &p2,
                VerificationState::Running {
                    fraction: state.fraction,
                },
            );
            s2.emit(BackendEvent::VerificationProgress {
                path: p2.clone(),
                fraction: state.fraction,
            });
        } else {
            let _ = tx.send(state);
        }
    })));
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        service.start(&run, &plan, None)
    }))
    .is_err()
    {
        return fail("保存したクリップの確認を始められませんでした".into());
    }
    // 強検証は全復号なので数分かかることがある。終わりの通知を待つ。
    // worker が終了したのに終端の状態が無いときも失敗で終端化する。
    let mut worker_ended_without_terminal = false;
    let last = loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(state) => break Some(state),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if s.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                match exit_rx.try_recv() {
                    Ok(_) | Err(mpsc::TryRecvError::Disconnected) => {
                        worker_ended_without_terminal = true;
                        break None;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };
    match last {
        Some(state) if state.ready => {
            // 照合の世代を進める（片付けで見せた世代と照らす）。検証の途中で
            // 保存し直されていたら、この古い結果は新しい保存へ適用しない。
            let mut generation = None;
            let updated = s.ledger.update(path, |r| {
                if r.plan_id == verified_plan_id
                    && r.generation == verified_from_generation
                    && !r.deleted
                {
                    r.generation += 1;
                    generation = Some(r.generation);
                }
            });
            if let Err(error) = updated {
                eprintln!("保存履歴を書けませんでした: {error}");
                // 「確認中…」のまま残さない。次に片付けを開いたとき確かめ直せる。
                return fail("保存履歴を書けませんでした".into());
            }
            let Some(generation) = generation else {
                return;
            };
            set_verify_ready(s, path, verified_plan_id.clone(), generation);
            s.emit(BackendEvent::VerificationChanged {
                path: path.to_path_buf(),
            });
            s.emit(BackendEvent::RecordingsChanged);
        }
        Some(state) => fail(
            state
                .message
                .unwrap_or_else(|| "保存したクリップを確かめられませんでした".into()),
        ),
        None => fail(
            if worker_ended_without_terminal {
                "保存したクリップの確認が途中で止まりました"
            } else {
                "保存したクリップを確かめられませんでした"
            }
            .into(),
        ),
    }
}

// ───────────────────────── 片付け ─────────────────────────

pub(super) fn deletable(s: &Arc<Shared>) -> Vec<DeletableRecording> {
    let listing = s.st.lock().unwrap().listing.clone();
    let mut out = Vec::new();
    // receipt は 1 回だけ読む。件数が増えると、録画ごとの読み直しが起動時の主スレッドに効く。
    let mut receipts: Option<Vec<cliptrim_storage::domain::OutputReceipt>> = None;
    for l in &listing {
        let Some(r) = s.ledger.get(&l.path, l.size, l.last_write.utc_ticks()) else {
            continue;
        };
        if r.deleted
            || s.st
                .lock()
                .unwrap()
                .exporting
                .get(&l.path)
                .is_some_and(|e| e.running)
        {
            continue;
        }
        let tb = TimeBase::new(r.time_base.0, r.time_base.1).unwrap_or(TimeBase::SECONDS);
        // ガードは match の腕に入る前に手放す。scrutinee の一時オブジェクトは腕の実行中も
        // 生きる（edition 2024 でも）ため、このまま match すると verification_of_uncached
        // の再取得で同じスレッドが止まる。
        let cached =
            s.st.lock()
                .unwrap()
                .verify
                .get(&l.path)
                .map(|v| v.state.clone());
        let verification = match cached {
            Some(state) => state,
            None => {
                let receipts = receipts.get_or_insert_with(|| {
                    s.services
                        .as_ref()
                        .map(|services| services.load_receipts())
                        .unwrap_or_default()
                });
                verification_of_uncached(s, &l.path, receipts)
            }
        };
        out.push(DeletableRecording {
            path: l.path.clone(),
            file_name: l.file_name.clone(),
            saved_ranges: r
                .ranges
                .iter()
                .map(|(a, b)| TimeRange {
                    start: MediaTime::new(*a, tb),
                    end: MediaTime::new(*b, tb),
                })
                .collect(),
            freed_bytes: r.freed_bytes(),
            verification,
            verification_generation: r.generation,
            attention: r
                .attention
                .iter()
                .map(|a| AttentionFlag {
                    at: MediaTime::new(a.at, tb),
                    label: a.label.clone(),
                    dismissed: a.dismissed,
                })
                .collect(),
        });
    }
    out
}

/// 削除の受付時に固定する対象。worker と共有違反の再試行はこの計画・世代だけを見る。
#[derive(Debug, Clone, PartialEq, Eq)]
struct RemovalTicket {
    plan_id: String,
    verification_generation: u64,
}

fn load_removal_target(
    s: &Arc<Shared>,
    path: &Path,
    ticket: &RemovalTicket,
) -> Result<(SavedRecord, ExportPlan, ExportRunResult), String> {
    let (size, mtime) = file_key(path);
    let record = s
        .ledger
        .get(path, size, mtime)
        .ok_or_else(|| "確かめた内容が変わりました".to_string())?;
    if record.deleted
        || record.plan_id != ticket.plan_id
        || record.generation != ticket.verification_generation
    {
        return Err("確かめた内容が変わりました".to_string());
    }
    let verified =
        s.st.lock()
            .unwrap()
            .verify
            .get(path)
            .cloned()
            .ok_or_else(|| "確かめた内容が変わりました".to_string())?;
    if verified.state != VerificationState::Ready
        || verified.plan_id.as_deref() != Some(ticket.plan_id.as_str())
        || verified.generation != Some(ticket.verification_generation)
    {
        return Err("確かめた内容が変わりました".to_string());
    }
    if !record.attention_cleared() {
        return Err("枠の外の盛り上がりを確かめていません".to_string());
    }
    let Some((record, plan, run)) = plan_and_run(s, path) else {
        return Err("保存の記録を読めませんでした".to_string());
    };
    if record.plan_id != ticket.plan_id
        || record.generation != ticket.verification_generation
        || plan.plan_id != ticket.plan_id
    {
        return Err("確かめた内容が変わりました".to_string());
    }
    Ok((record, plan, run))
}

const REASON_EXPORTING: &str = "この録画は保存しています";

/// 保存の途中で元の録画を動かさない（書き出しの読み元が無くなる）。
fn is_exporting(s: &Shared, path: &Path) -> bool {
    s.st.lock()
        .unwrap()
        .exporting
        .get(path)
        .is_some_and(|e| e.running)
}

fn matches_trash_target(path: &Path, expected: (i64, i64)) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_file()
            && meta.len() as i64 == expected.0
            && meta
                .modified()
                .is_ok_and(|time| Timestamp::from_system_time(time).utc_ticks() == expected.1)
    })
}

/// 元の録画をごみ箱に移す（いらないと決めたときの軽い削除）。
/// `delete_source` と違って強検証・照合・保存の記録は要らない。ごみ箱から戻せるので
/// 開いた録画と一覧・実体が一致し、書き込み中でないことを確かめる。
/// 保存履歴（台帳）は触らない: 一覧はフォルダーの実体を読むので消えた録画は自然に
/// 下がり、ごみ箱から戻せば保存済みの状態ごと元どおり並ぶ。
pub(super) fn trash_source(s: &Arc<Shared>, source: &SourceIdentity) -> BackendResult<JobId> {
    let path = Path::new(&source.canonical_path);
    let expected = (source.size, source.last_write_utc_ticks);
    let reject = |m: &str| Err(BackendError::RemovalRejected(m.to_string()));
    let listed =
        s.st.lock()
            .unwrap()
            .listing
            .iter()
            .find(|l| l.path == path)
            .cloned();
    let Some(listed) = listed else {
        return reject("一覧にない録画です");
    };
    if listed.is_writing {
        return reject("録画を書き込み中です");
    }
    if is_exporting(s, path) {
        return reject(REASON_EXPORTING);
    }
    if (listed.size, listed.last_write.utc_ticks()) != expected
        || !matches_trash_target(path, expected)
    {
        return reject(REASON_SOURCE_CHANGED);
    }
    let size = listed.size.max(0);
    let job = s.new_job(None);
    let (s2, p) = (s.clone(), path.to_path_buf());
    let source = source.clone();
    std::thread::Builder::new()
        .spawn(move || {
            // 保存済み録画をごみ箱へ移す前に、学習の特徴量永続化が終わるのを待つ（fail-open）。
            // 索引キャッシュはこの後に破棄することで再索引を避ける。
            if let Some(l) = s2.learning.get()
                && s2.ledger.get(&p, expected.0, expected.1).is_some()
            {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    l.recorder.ensure_features_persisted(&source)
                }));
            }
            s2.st.lock().unwrap().media.remove(&p);
            let moved = super::recycle::move_recording(&source);
            let trashed = moved.is_ok();
            let message = moved
                .map(|item| {
                    let mut st = s2.st.lock().unwrap();
                    // フォルダーの見張りを待たずに外す。待つ間に「これから」へ戻って見える。
                    st.listing
                        .retain(|l| l.path != p || (l.size, l.last_write.utc_ticks()) != expected);
                    st.trashed.insert(p.clone(), item);
                })
                .err();
            s2.set_job(
                job,
                if trashed {
                    JobStatus::Completed
                } else {
                    JobStatus::Failed {
                        message: message.clone().unwrap_or_default(),
                    }
                },
            );
            s2.emit(BackendEvent::SourceRemoved {
                path: p.clone(),
                removed: trashed,
                freed_bytes: if trashed { size } else { 0 },
                message,
            });
            s2.emit(BackendEvent::RecordingsChanged);
        })
        .map_err(|error| {
            s.set_job(
                job,
                JobStatus::Failed {
                    message: error.to_string(),
                },
            );
            BackendError::Io(error)
        })?;
    Ok(job)
}

/// このアプリがごみ箱に移した録画を、元の場所と名前に戻す。
pub(super) fn restore_trashed(s: &Arc<Shared>, path: &Path) -> BackendResult<()> {
    let item = s.st.lock().unwrap().trashed.get(path).cloned();
    let Some(item) = item else {
        return Err(BackendError::NotFound(path.display().to_string()));
    };
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::Builder::new()
        .spawn(move || {
            let message = item.restore().err();
            if message.is_none() {
                s2.st.lock().unwrap().trashed.remove(&p);
                super::media::refresh_listing(&s2);
            }
            s2.emit(BackendEvent::SourceRestored { path: p, message });
            s2.emit(BackendEvent::RecordingsChanged);
        })
        .map_err(BackendError::Io)?;
    Ok(())
}

pub(super) fn delete_source(
    s: &Arc<Shared>,
    path: &Path,
    confirmation: &RemovalConfirmation,
) -> BackendResult<JobId> {
    let reject = |m: &str| Err(BackendError::RemovalRejected(m.to_string()));
    if !confirmation.user_confirmed {
        return reject("削除の確認がありません");
    }
    let (size, mtime) = file_key(path);
    let Some(record) = s.ledger.get(path, size, mtime) else {
        return reject("保存の記録がありません");
    };
    if record.deleted {
        return reject("削除済みです");
    }
    if is_exporting(s, path) {
        return reject(REASON_EXPORTING);
    }
    if record.generation != confirmation.verification_generation {
        return reject("確かめた内容が変わりました");
    }
    if verification_of(s, path) != VerificationState::Ready {
        return reject("保存したクリップをまだ確かめていません");
    }
    let verified = s.st.lock().unwrap().verify.get(path).cloned();
    let Some(verified) = verified else {
        return reject("保存したクリップをまだ確かめていません");
    };
    if verified.plan_id.as_deref() != Some(record.plan_id.as_str())
        || verified.generation != Some(record.generation)
    {
        return reject("確かめた内容が変わりました");
    }
    if !record.attention_cleared() {
        return reject("枠の外の盛り上がりを確かめていません");
    }
    if s.services.is_none() {
        return reject("保存の準備ができていません");
    }
    let ticket = RemovalTicket {
        plan_id: record.plan_id.clone(),
        verification_generation: confirmation.verification_generation,
    };
    let job = s.new_job(None);
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let result = remove(&s2, &p, &ticket);
        let (removed, freed, message) = match result {
            Ok(freed) => (true, freed, None),
            Err(m) => (false, 0, Some(m)),
        };
        s2.set_job(
            job,
            if removed {
                JobStatus::Completed
            } else {
                JobStatus::Failed {
                    message: message.clone().unwrap_or_default(),
                }
            },
        );
        s2.emit(BackendEvent::SourceRemoved {
            path: p.clone(),
            removed,
            freed_bytes: freed,
            message,
        });
        s2.emit(BackendEvent::RecordingsChanged);
    });
    Ok(job)
}

fn remove(s: &Arc<Shared>, path: &Path, ticket: &RemovalTicket) -> Result<i64, String> {
    remove_inner(s, path, ticket, None)
}

fn remove_inner(
    s: &Arc<Shared>,
    path: &Path,
    ticket: &RemovalTicket,
    before_removal: Option<&dyn Fn()>,
) -> Result<i64, String> {
    let services = s.services.as_ref().ok_or("保存の準備ができていません")?;
    // プレーヤーが閉じるのは非同期なので、共有違反（in-use）のときだけ少し待つ。
    // 待ちは台帳の臨界区間の外に置き、待っている間も同じ録画の更新を止めない。
    let mut features_persisted = false;
    let mut fallback_freed = 0;
    let mut last = None;
    let mut before_removal = before_removal;
    for attempt in 0..=10 {
        let (record, plan, _run) = load_removal_target(s, path, ticket)?;
        // 学習の特徴量の書き込みが終わってから索引キャッシュを破棄して消す（fail-open）。
        // 先に media.remove すると削除直前にフル再索引が走ってタイムアウトしやすくなる。
        if !features_persisted {
            if let Some(l) = s.learning.get() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    l.recorder.ensure_features_persisted(&plan.source)
                }));
            }
            s.st.lock().unwrap().media.remove(path);
            features_persisted = true;
        }
        fallback_freed = record.freed_bytes();
        if let Some(hook) = before_removal.take() {
            hook();
        }
        let result = s.ledger.with_path_lock(path, |permit| {
            let (record, plan, run) = load_removal_target(s, path, ticket)?;
            let result =
                services.remove_source(&plan, &run, true, record.attention_cleared(), None);
            if result.removed
                && let Err(error) = s.ledger.update_while_locked(permit, |r| r.deleted = true)
            {
                eprintln!("保存履歴を書けませんでした: {error}");
                s.emit(BackendEvent::Notice {
                    message: "削除しましたが、保存履歴を書けませんでした".to_string(),
                });
            }
            Ok::<_, String>(result)
        })?;
        if result.removed || result.error_code.as_deref() != Some("in-use") || attempt == 10 {
            last = Some(result);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    let result = last.expect("削除を試しました");
    if !result.removed {
        return Err(result
            .error_message
            .unwrap_or_else(|| "削除できませんでした".to_string()));
    }
    let mut st = s.st.lock().unwrap();
    st.verify.remove(path);
    st.runs.remove(path);
    if st.current.as_deref() == Some(path) {
        st.current = None;
    }
    st.listing.retain(|l| l.path != path);
    Ok(if result.freed_bytes > 0 {
        result.freed_bytes
    } else {
        fallback_freed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use cliptrim_core::VideoSelection;
    use cliptrim_storage::domain;
    use cliptrim_storage::dotnet_time::DateTimeOffset;
    use cliptrim_storage::paths::ClipTrimPaths;
    use cliptrim_storage::win32;

    use crate::real::RealBackend;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "ct-s-{tag}-{}",
                &Uuid::new_v4().simple().to_string()[..12]
            ));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct RemovalFixture {
        backend: RealBackend,
        _root: TempRoot,
        source: PathBuf,
        ticket: RemovalTicket,
        receipt_path: PathBuf,
    }

    fn removal_fixture(tag: &str) -> RemovalFixture {
        let root = TempRoot::new(tag);
        let paths = ClipTrimPaths::from_root(root.0.join("appdata"));
        let backend = RealBackend::open(paths);
        let s = backend.s.clone();
        let source = root.0.join("source.mp4");
        let output = root.0.join("clip.mp4");
        std::fs::write(&source, vec![7u8; 128]).unwrap();
        std::fs::write(&output, vec![9u8; 64]).unwrap();

        let source_identity = win32::read_file_identity(&source).unwrap();
        let source_sha = fingerprint::compute_sha256(&source.to_string_lossy(), None).unwrap();
        let source_identity = SourceIdentity::new(
            source.to_string_lossy().into_owned(),
            source_identity.volume_serial,
            source_identity.file_id,
            source_identity.size,
            Timestamp::from_utc_ticks(source_identity.last_write_utc_ticks),
            Timestamp::now(),
            source_sha,
        );
        let range_id = Uuid::new_v4();
        let source_name = source.to_string_lossy().into_owned();
        let output_name = output.to_string_lossy().into_owned();
        let clip = cliptrim_core::ExportClip {
            range_id,
            output_file_name: output_name.clone(),
            display_name: "clip01".to_string(),
            ordinal_in_list: 1,
            video_in_pts: 0,
            video_out_pts_exclusive: 1,
            video_frame_count: 1,
            video: VideoSelection {
                stream_index: 0,
                first_ordinal: 0,
                count: 1,
                first_pts: 0,
                last_end_pts: 1,
            },
            audio: Vec::new(),
            sample_bytes: 64,
            estimated_bytes: 64,
        };
        let plan_id = format!("plan-{}", Uuid::new_v4().simple());
        let plan = ExportPlan {
            plan_id: plan_id.clone(),
            source: source_identity.clone(),
            index_version: 1,
            edit_revision: 1,
            movie_time_base: TimeBase::new_unchecked(1, 240),
            output_directory: root.0.to_string_lossy().into_owned(),
            clips: vec![clip],
            created_at: Timestamp::now(),
        };
        let plan_path = s.ledger.plan_path(&plan_id);
        std::fs::create_dir_all(plan_path.parent().unwrap()).unwrap();
        plan_file::save(&plan_path.to_string_lossy(), &plan).unwrap();

        let output_identity = win32::read_file_identity(&output).unwrap();
        let output_sha = fingerprint::compute_sha256(&output_name, None).unwrap();
        let receipt = domain::OutputReceipt {
            range_id,
            output_path: output_name,
            volume_serial: output_identity.volume_serial,
            file_id: output_identity.file_id,
            sha256: output_sha,
            size: output_identity.size,
            plan_id: plan_id.clone(),
            edit_revision: 1,
            committed_at: DateTimeOffset::utc_now(),
            verified_level: domain::VerificationLevel::Strong,
            verified: true,
            source_sha256: source_identity.sha256.clone(),
        };
        let services = s.services.as_ref().expect("保存サービス");
        services
            .receipts()
            .save_with_source(&receipt, Some(source_name.as_str()))
            .unwrap();
        let receipt_path = services.receipts().get_path(&plan_id, range_id);

        let record = SavedRecord {
            source_path: source.to_string_lossy().into_owned(),
            size: source_identity.size,
            last_write_utc_ticks: source_identity.last_write_utc_ticks,
            time_base: (1, 240),
            duration_ticks: 1,
            ranges: vec![(0, 1)],
            plan_id: plan_id.clone(),
            plan_file: plan_path.to_string_lossy().into_owned(),
            clips: vec![SavedClip {
                range_id: range_id.to_string(),
                output_path: output.to_string_lossy().into_owned(),
                size: output_identity.size,
            }],
            completed_at_utc_ticks: Timestamp::now().utc_ticks(),
            kept_bytes: output_identity.size,
            attention: Vec::new(),
            generation: 1,
            deleted: false,
        };
        s.ledger.upsert(record).unwrap();
        s.st.lock().unwrap().verify.insert(
            source.clone(),
            VerifyEntry {
                state: VerificationState::Ready,
                plan_id: Some(plan_id.clone()),
                generation: Some(1),
            },
        );
        RemovalFixture {
            backend,
            _root: root,
            source,
            ticket: RemovalTicket {
                plan_id,
                verification_generation: 1,
            },
            receipt_path,
        }
    }

    fn mutate_after_validation(
        fixture: &RemovalFixture,
        mutate: impl Fn() + Send + 'static,
    ) -> Result<i64, String> {
        let s = fixture.backend.s.clone();
        let source = fixture.source.clone();
        let ticket = fixture.ticket.clone();
        std::thread::spawn(move || remove_inner(&s, &source, &ticket, Some(&mutate)))
            .join()
            .unwrap()
    }

    #[test]
    fn hold_overrides_failure_only_for_the_same_recording() {
        let root = TempRoot::new("hold-failed");
        let backend = RealBackend::open(ClipTrimPaths::from_root(root.0.join("appdata")));
        let path = root.0.join("replay.mp4");
        {
            let mut st = backend.s.st.lock().unwrap();
            st.listing.push(crate::real::Listed {
                path: path.clone(),
                file_name: "replay.mp4".into(),
                size: 42,
                last_write: Timestamp::from_utc_ticks(123),
                is_writing: false,
            });
            st.failed.insert(path.clone(), (42, 123));
        }
        let state = || crate::real::media::items(&backend.s)[0].state;
        assert_eq!(state(), RecordingState::Failed);
        backend.skip_recording(&path);
        assert_eq!(state(), RecordingState::Skipped);
        backend.unskip_recording(&path);
        assert_eq!(state(), RecordingState::Failed);
        backend.skip_recording(&path);
        backend.s.st.lock().unwrap().listing[0].last_write = Timestamp::from_utc_ticks(124);
        assert_eq!(state(), RecordingState::Unprocessed);
        {
            let mut st = backend.s.st.lock().unwrap();
            st.export_keys.insert(path.clone(), (42, 123));
            st.exporting.insert(
                path.clone(),
                ExportState {
                    running: true,
                    progress: ExportProgress::preparing(None),
                    result: None,
                },
            );
        }
        assert_eq!(state(), RecordingState::Unprocessed);
        backend.s.st.lock().unwrap().listing[0].last_write = Timestamp::from_utc_ticks(123);
        assert_eq!(state(), RecordingState::Exporting);
    }

    #[test]
    fn export_spawn_failure_is_terminal() {
        let root = TempRoot::new("spawn-fail");
        let paths = ClipTrimPaths::from_root(root.0.join("appdata"));
        let backend = RealBackend::open(paths);
        let source = root.0.join("source.mp4");
        std::fs::write(&source, b"source").unwrap();
        let job = backend.s.new_job(None);
        backend.s.st.lock().unwrap().exporting.insert(
            source.clone(),
            ExportState {
                running: true,
                progress: ExportProgress::preparing(None),
                result: None,
            },
        );

        let error = export_spawn_failed(
            &backend.s,
            source.clone(),
            file_key(&source),
            job,
            std::io::Error::new(std::io::ErrorKind::ResourceBusy, "spawn refused"),
        );
        assert!(matches!(error, BackendError::Io(_)));
        {
            let st = backend.s.st.lock().unwrap();
            assert!(!st.exporting[&source].running, "保存中で残さない");
            assert_eq!(st.failed[&source], file_key(&source));
            assert!(matches!(st.jobs[&job.0].status, JobStatus::Failed { .. }));
        }
        let events = backend.drain_events();
        assert!(events.iter().any(|e| matches!(
            e,
            BackendEvent::ExportFinished {
                path,
                succeeded: false,
                ..
            } if path == &source
        )));
    }

    #[test]
    fn removal_refuses_plan_redirected_to_another_path() {
        let fixture = removal_fixture("redirect");
        let s = &fixture.backend.s;
        let record = s.ledger.get_by_path(&fixture.source).unwrap();
        let mut plan = plan_file::load(&record.plan_file).unwrap();
        plan.source.canonical_path.push_str(".other");
        plan_file::save(&record.plan_file, &plan).unwrap();
        assert!(load_removal_target(s, &fixture.source, &fixture.ticket).is_err());
        assert!(fixture.source.is_file());
    }

    #[test]
    fn source_is_not_moved_or_deleted_while_exporting() {
        let fixture = removal_fixture("exporting");
        let s = &fixture.backend.s;
        fixture
            .backend
            .set_recordings_dir(fixture._root.0.clone())
            .unwrap();
        let record = s.ledger.get_by_path(&fixture.source).unwrap();
        let source = plan_file::load(&record.plan_file).unwrap().source;
        s.st.lock()
            .unwrap()
            .listing
            .iter_mut()
            .for_each(|l| l.is_writing = false);
        s.st.lock().unwrap().exporting.insert(
            fixture.source.clone(),
            ExportState {
                running: true,
                progress: ExportProgress::preparing(None),
                result: None,
            },
        );
        let confirmation = RemovalConfirmation {
            user_confirmed: true,
            verification_generation: 1,
        };
        for result in [
            trash_source(s, &source),
            delete_source(s, &fixture.source, &confirmation),
        ] {
            assert!(
                matches!(&result, Err(BackendError::RemovalRejected(m)) if m == REASON_EXPORTING),
                "{result:?}"
            );
        }
        assert!(fixture.source.is_file());
    }

    #[test]
    fn stale_trash_target_is_rejected_even_if_listing_has_not_refreshed() {
        let root = TempRoot::new("stale-trash");
        let path = root.0.join("source.mp4");
        std::fs::write(&path, b"first").unwrap();
        let key = file_key(&path);
        assert!(matches_trash_target(&path, key));
        std::fs::write(&path, b"replacement").unwrap();
        assert!(!matches_trash_target(&path, key));
    }

    #[test]
    fn deletion_retry_refuses_resave_of_same_source() {
        let fixture = removal_fixture("resave");
        let s = fixture.backend.s.clone();
        let source = fixture.source.clone();
        let result = mutate_after_validation(&fixture, move || {
            s.ledger
                .update(&source, |r| {
                    r.plan_id = "resaved-plan".to_string();
                    r.generation += 1;
                })
                .unwrap();
        });
        assert_eq!(result.unwrap_err(), "確かめた内容が変わりました");
        assert!(fixture.source.is_file(), "再保存後の元動画は消さない");
    }

    #[test]
    fn deletion_retry_refuses_source_file_swap() {
        let fixture = removal_fixture("swap");
        let source = fixture.source.clone();
        let result = mutate_after_validation(&fixture, move || {
            // 同じパスの内容を別の録画へ書き換える。
            std::fs::write(&source, vec![3u8; 256]).unwrap();
        });
        let err = result.unwrap_err();
        assert_eq!(err, "確かめた内容が変わりました");
        assert!(fixture.source.is_file(), "差し替えた実体を消さない");
    }

    #[test]
    fn deletion_retry_refuses_receipt_swap() {
        let fixture = removal_fixture("receipt");
        let receipt_path = fixture.receipt_path.clone();
        let result = mutate_after_validation(&fixture, move || {
            std::fs::write(&receipt_path, br#"{"schemaVersion":1}"#).unwrap();
        });
        let err = result.unwrap_err();
        assert!(err.contains("保存記録") || err.contains("削除"), "{err}");
        assert!(fixture.source.is_file(), "receipt が変われば消さない");
    }

    use crate::backend::ExportApproval;
    use cliptrim_core::{ExportClipResult, ExportRunResult};
    use cliptrim_storage::atomic_json;

    struct FactoryReset;

    impl Drop for FactoryReset {
        fn drop(&mut self) {
            atomic_json::set_temp_stream_factory(None);
        }
    }

    #[test]
    fn export_success_with_failed_ledger_write_notifies_and_does_not_offer_cleanup() {
        let fixture = removal_fixture("ledger-write-fail");
        let s = fixture.backend.s.clone();
        let record = s.ledger.get_by_path(&fixture.source).unwrap();
        let plan = plan_file::load(&record.plan_file).unwrap();
        let ledger_file = Path::new(&record.plan_file)
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("saved.json");
        let before = std::fs::read(&ledger_file).unwrap();
        let app_dir = ledger_file.parent().unwrap().to_path_buf();

        let _reset = FactoryReset;
        atomic_json::set_temp_stream_factory(Some(std::sync::Arc::new(move |path: &Path| {
            if path.starts_with(&app_dir) {
                Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "simulated full disk",
                ))
            } else {
                atomic_json::open_exclusive_write(path)
                    .map(|file| Box::new(file) as Box<dyn atomic_json::TempWrite>)
            }
        })));

        let run = ExportRunResult {
            plan_id: plan.plan_id.clone(),
            clips: record
                .clips
                .iter()
                .map(|clip| ExportClipResult {
                    range_id: Uuid::parse_str(&clip.range_id).unwrap(),
                    output_path: clip.output_path.clone(),
                    succeeded: true,
                    size: clip.size,
                    verification: None,
                    error_code: None,
                    error_message: None,
                    audio_priming_mode: None,
                    effective_clip: plan
                        .clips
                        .iter()
                        .find(|planned| planned.range_id.to_string() == clip.range_id)
                        .cloned(),
                })
                .collect(),
            cancelled: false,
            completed_at: Timestamp::now(),
        };
        let request = ExportRequest {
            source: fixture.source.clone(),
            clips: Vec::new(),
            output_dir: fixture._root.0.clone(),
            approval: ExportApproval {
                path: fixture.source.clone(),
                size: 0,
                last_write_time: Timestamp::from_utc_ticks(0),
                ranges: Vec::new(),
            },
        };
        let job = s.new_job(None);

        finish_export(&s, &request, Ok((plan, run)), job);

        let events = fixture.backend.drain_events();
        assert!(
            events.iter().any(|event| matches!(
                event,
                BackendEvent::Notice { message }
                    if message.contains("保存履歴を書けませんでした")
            )),
            "書き込み失敗を利用者へ通知する: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                BackendEvent::ExportFinished {
                    succeeded: true,
                    ..
                }
            )),
            "動画の保存成功と履歴の失敗は分ける"
        );
        assert!(
            !s.st.lock().unwrap().verify.contains_key(&fixture.source),
            "履歴に残らなかった保存を片付け対象にしない"
        );
        assert_eq!(std::fs::read(&ledger_file).unwrap(), before);
        assert_eq!(s.ledger.all().len(), 1, "メモリだけ新しい履歴にしない");
    }

    #[test]
    fn restarted_verification_uses_the_clip_that_was_actually_exported() {
        let fixture = removal_fixture("effective-clip");
        let s = fixture.backend.s.clone();
        let record = s.ledger.get_by_path(&fixture.source).unwrap();
        let mut plan = plan_file::load(&record.plan_file).unwrap();
        let audio = |priming_ordinal| cliptrim_core::AudioTrackSelection {
            stream_index: 1,
            first_ordinal: 733,
            count: 1417,
            priming_ordinal,
            priming_pts: 748_080,
            first_pts: 749_104,
            last_end_pts: 2_200_112,
            priming_is_presented: false,
        };
        plan.clips[0].audio = vec![audio(732)];
        let mut effective = plan.clips[0].clone();
        effective.audio = vec![audio(-1)];
        let run = ExportRunResult {
            plan_id: plan.plan_id.clone(),
            clips: vec![ExportClipResult {
                range_id: plan.clips[0].range_id,
                output_path: record.clips[0].output_path.clone(),
                succeeded: true,
                size: record.clips[0].size,
                verification: None,
                error_code: None,
                error_message: None,
                audio_priming_mode: Some("fallback-single-input".into()),
                effective_clip: Some(effective.clone()),
            }],
            cancelled: false,
            completed_at: Timestamp::now(),
        };
        let request = ExportRequest {
            source: fixture.source.clone(),
            clips: Vec::new(),
            output_dir: fixture._root.0.clone(),
            approval: ExportApproval {
                path: fixture.source.clone(),
                size: 0,
                last_write_time: Timestamp::from_utc_ticks(0),
                ranges: Vec::new(),
            },
        };

        remember(&s, &request, &plan, &run).unwrap();

        // runs に無い = 再起動後。検証は控えた計画だけを頼りにする。
        s.st.lock().unwrap().runs.clear();
        let (_, restored, _) = plan_and_run(&s, &fixture.source).unwrap();
        assert_eq!(restored.clips[0].audio, effective.audio);
    }
}
