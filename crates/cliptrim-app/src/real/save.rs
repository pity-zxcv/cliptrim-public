//! 保存・強検証・元の録画の削除・保存先。組み立ては cliptrim-pipeline の `ExportServices`
//! （cli `export` と同じ順序: 索引 → SHA-256 → 吸着 → 保存計画 → 空きの確認 → ffmpeg
//! `-c copy` → 標準検証 → receipt）。画面だけでなくここでも安全の規則を守る（fail-closed）。

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, mpsc};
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
        ensure_export_available(&st, &req.source)?;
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
            // 保存は 1 本ずつ直列化して空き容量チェックと診断値の競合を防ぐ。
            let _export_guard = s2.export_gate.lock().unwrap_or_else(|e| e.into_inner());
            cancel_verification_for(&s2, &req.source);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_export(&s2, &req, &cancel, job)
            }))
            .unwrap_or_else(|_| Err("保存処理中に予期しないエラーが発生しました".to_string()));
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

/// 保存の結果（成功なら計画・実行結果・映像の time_base）。
type ExportOutcomeResult = Result<(ExportPlan, ExportRunResult, TimeBase), String>;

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
    let sha256 = fingerprint::compute_sha256_cancellable(&path.to_string_lossy(), cancel, None)
        .map_err(|e| e.to_string())?;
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
    let mut plan = ExportPlanBuilder::build(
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
    let _plan_lease = services
        .reserve_plan_id(&mut plan)
        .map_err(|e| format!("保存記録を確保できません: {e}"))?;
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
    s.ledger
        .begin_resave(path, plan.source.size, plan.source.last_write_utc_ticks)
        .map_err(|error| format!("再保存前に履歴を更新できませんでした: {error}"))?;
    {
        let mut st = s.st.lock().unwrap();
        st.verify.remove(path);
        st.runs.remove(path);
    }
    let run = services.run_export(&plan, Some(&progress), cancel);
    Ok((plan, run, tb))
}

fn finish_export(s: &Arc<Shared>, req: &ExportRequest, outcome: ExportOutcomeResult, job: JobId) {
    let path = &req.source;
    let key = (req.approval.size, req.approval.last_write_time.utc_ticks());
    let mut ledger_write_failed = false;
    let (succeeded, message) = match outcome {
        Ok((plan, run, video_tb)) if run.completed_plan(&plan) => {
            let record = match remember(s, req, &plan, &run, video_tb) {
                Ok(record) => Some(record),
                Err(error) => {
                    ledger_write_failed = true;
                    eprintln!("保存履歴を書けませんでした: {error}");
                    None
                }
            };
            // 学習の記録（範囲数の判定は記録係が行う。fail-open）。
            // 利用者が「学習しない」をオンにした保存は学習例へ入れず、既存例があれば除外する。
            if let Some(l) = s.learning.get() {
                if req.exclude_from_learning {
                    let service = l.service.clone();
                    let sha = plan.source.sha256.clone();
                    let _ = std::thread::Builder::new()
                        .name("exclude-learning".into())
                        .spawn(move || {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                service.exclude_from_training(&sha)
                            }));
                        });
                } else {
                    let recorder = l.recorder.clone();
                    let (plan, run) = (plan.clone(), run.clone());
                    let _ = std::thread::Builder::new()
                        .name("record-commit".into())
                        .spawn(move || {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                recorder.record_commit_with_time_base(&plan, &run, Some(video_tb))
                            }));
                        });
                }
            }
            let mut st = s.st.lock().unwrap();
            st.output_problem = None;
            if let Some(record) = record {
                st.runs.insert(path.clone(), run.clone());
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
                st.runs.remove(path);
                st.failed.insert(path.clone(), key);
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
        Ok((_, run, _)) => {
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
fn remember(
    s: &Arc<Shared>,
    req: &ExportRequest,
    plan: &ExportPlan,
    run: &ExportRunResult,
    video_tb: TimeBase,
) -> Result<SavedRecord, String> {
    let plan_path = s.ledger.plan_path(&plan.plan_id);
    if let Err(e) = plan_file::save(&plan_path.to_string_lossy(), &run.plan_as_exported(plan)) {
        return Err(format!("保存計画を控えられませんでした: {e}"));
    }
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
        pending_resave: false,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerificationTarget {
    path: PathBuf,
    plan_id: String,
    generation: u64,
}

impl VerificationTarget {
    fn new(path: &Path, record: &SavedRecord) -> Self {
        Self {
            path: path.to_path_buf(),
            plan_id: record.plan_id.clone(),
            generation: record.generation,
        }
    }
    fn matches(&self, record: &SavedRecord) -> bool {
        !record.deleted
            && !record.pending_resave
            && record.plan_id == self.plan_id
            && record.generation == self.generation
    }
}

impl VerifyEntry {
    fn matches(&self, record: &SavedRecord) -> bool {
        self.plan_id.as_deref() == Some(&record.plan_id)
            && self.generation == Some(record.generation)
    }
}

/// 照合の状態（receipt が全部 Strong なら Ready。保存領域が正本）。
pub(super) fn verification_of(s: &Arc<Shared>, path: &Path) -> VerificationState {
    let Some(record) = s.ledger.get_by_path(path).filter(|r| !r.deleted) else {
        return VerificationState::None;
    };
    if let Some(v) =
        s.st.lock()
            .unwrap()
            .verify
            .get(path)
            .filter(|v| v.matches(&record))
    {
        return v.state.clone();
    }
    let has_saved_clip = !record.clips.is_empty();
    let receipts = if has_saved_clip {
        s.services
            .as_ref()
            .map(|services| services.load_receipts())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    verification_of_uncached(s, path, &record, &receipts)
}

fn receipts_ready(
    record: &SavedRecord,
    receipts: &[cliptrim_storage::domain::OutputReceipt],
) -> VerificationState {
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
    record: &SavedRecord,
    receipts: &[cliptrim_storage::domain::OutputReceipt],
) -> VerificationState {
    if s.services.is_none() {
        return VerificationState::None;
    }
    let state = receipts_ready(record, receipts);
    let mut st = s.st.lock().unwrap();
    let target = VerificationTarget::new(path, record);
    if !s
        .ledger
        .get_by_path(path)
        .is_some_and(|r| target.matches(&r))
    {
        return VerificationState::None;
    }
    // receipt の読み取り中に始まった検証を消さない。
    if let Some(v) = st.verify.get(path).filter(|v| v.matches(record)) {
        return v.state.clone();
    }
    st.verify.insert(
        path.to_path_buf(),
        VerifyEntry {
            state: state.clone(),
            plan_id: Some(record.plan_id.clone()),
            generation: Some(record.generation),
        },
    );
    state
}

pub(super) fn enqueue_verification(s: &Arc<Shared>, path: &Path) {
    let Some(record) = s.ledger.get_by_path(path).filter(|r| !r.deleted) else {
        return;
    };
    let target = VerificationTarget::new(path, &record);
    if matches!(
        verification_of(s, path),
        VerificationState::Ready | VerificationState::Running { .. }
    ) {
        return;
    }
    let (lock, cv) = &s.verify_queue;
    {
        let mut q = lock.lock().unwrap();
        let mut st = s.st.lock().unwrap();
        if !s
            .ledger
            .get_by_path(path)
            .is_some_and(|r| target.matches(&r))
            || st.verify.get(path).is_some_and(|v| {
                v.matches(&record)
                    && matches!(
                        v.state,
                        VerificationState::Ready | VerificationState::Running { .. }
                    )
            })
            || q.contains(&target)
        {
            return;
        }
        q.push_back(target);
        st.verify.insert(
            path.to_path_buf(),
            VerifyEntry {
                state: VerificationState::Running {
                    fraction: Some(0.0),
                },
                plan_id: Some(record.plan_id),
                generation: Some(record.generation),
            },
        );
    }
    cv.notify_all();
    s.emit(BackendEvent::VerificationChanged {
        path: path.to_path_buf(),
    });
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
                let Some(target) = next else { continue };
                let Some(s) = weak.upgrade() else { return };
                verify_one(&s, &target);
            }
        })
        .expect("強検証のスレッドを作れません");
}

// 進捗・失敗も成功と同じく、起動した計画と世代だけに反映する。
fn set_verify(
    s: &Shared,
    target: &VerificationTarget,
    state: VerificationState,
    generation: u64,
) -> bool {
    let mut st = s.st.lock().unwrap();
    let Some(entry) = st.verify.get_mut(&target.path) else {
        return false;
    };
    if entry.plan_id.as_deref() != Some(&target.plan_id)
        || entry.generation != Some(target.generation)
        || !matches!(entry.state, VerificationState::Running { .. })
        || !s.ledger.get_by_path(&target.path).is_some_and(|r| {
            !r.deleted && r.plan_id == target.plan_id && r.generation == generation
        })
    {
        return false;
    }
    entry.state = state;
    entry.generation = Some(generation);
    true
}

pub(crate) struct ActiveVerify {
    path: PathBuf,
    service: Arc<StrongVerificationService>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

/// 指定した録画が待機中・実行中の強検証にあれば中止し、元動画ハンドルの解放を待つ。
pub(super) fn cancel_verification_for(s: &Shared, path: &Path) {
    {
        let mut queue = s.verify_queue.0.lock().unwrap();
        queue.retain(|t| t.path != path);
    }
    let waiter = {
        let active = s.active_verify.lock().unwrap();
        active.as_ref().and_then(|v| {
            if v.path == path {
                v.service.cancel();
                Some(v.done.clone())
            } else {
                None
            }
        })
    };
    if let Some(done) = waiter {
        let (lock, cv) = &*done;
        let guard = lock.lock().unwrap();
        let _ = cv.wait_timeout_while(guard, Duration::from_secs(5), |finished| !*finished);
    }
}

fn verify_one(s: &Arc<Shared>, target: &VerificationTarget) {
    let path = target.path.as_path();
    if !s
        .ledger
        .get_by_path(path)
        .is_some_and(|r| target.matches(&r))
    {
        return;
    }
    let fail = |message: String| {
        if !set_verify(
            s,
            target,
            VerificationState::Failed { message },
            target.generation,
        ) {
            return;
        }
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
    if !target.matches(&record) {
        return;
    }
    let (exit_tx, exit_rx) = mpsc::channel::<bool>();
    let inner = Arc::new(StrongVerificationService::new(services.verifier().clone()));
    let done_signal = Arc::new((Mutex::new(false), Condvar::new()));
    *s.active_verify.lock().unwrap() = Some(ActiveVerify {
        path: path.to_path_buf(),
        service: inner.clone(),
        done: done_signal.clone(),
    });
    struct ActiveVerifyGuard {
        s: Arc<Shared>,
        done: Arc<(Mutex<bool>, Condvar)>,
    }
    impl Drop for ActiveVerifyGuard {
        fn drop(&mut self) {
            *self
                .s
                .active_verify
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            let (lock, cv) = &*self.done;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
    }
    let _active_guard = ActiveVerifyGuard {
        s: s.clone(),
        done: done_signal,
    };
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
    let progress_target = target.clone();
    service.set_on_state_changed(Some(Arc::new(move |state| {
        if state.running {
            if !set_verify(
                &s2,
                &progress_target,
                VerificationState::Running {
                    fraction: state.fraction,
                },
                progress_target.generation,
            ) {
                return;
            }
            s2.emit(BackendEvent::VerificationProgress {
                path: progress_target.path.clone(),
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
                        // 終了検知と完了通知がちょうど重なった場合を取りこぼさない。
                        if let Ok(state) = rx.try_recv() {
                            break Some(state);
                        }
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
                if target.matches(r) {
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
            if !set_verify(s, target, VerificationState::Ready, generation) {
                return;
            }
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
                .filter(|v| v.matches(&r))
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
                verification_of_uncached(s, &l.path, &r, receipts)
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

const REASON_REMOVING: &str = "この録画を片付けています";

fn ensure_export_available(st: &super::State, path: &Path) -> BackendResult<()> {
    if st.removing.contains(path) {
        return Err(BackendError::ExportRejected(REASON_REMOVING.into()));
    }
    if st.exporting.get(path).is_some_and(|e| e.running) {
        return Err(BackendError::ExportRejected(REASON_EXPORTING.into()));
    }
    Ok(())
}

/// 受付から移動・削除の完了まで保持する。起動失敗や中断時も予約を解除する。
struct RemovalReservation(Arc<Shared>, PathBuf);

impl RemovalReservation {
    fn acquire(s: &Arc<Shared>, path: &Path) -> BackendResult<Self> {
        let mut state = s.st.lock().unwrap();
        if state.exporting.get(path).is_some_and(|e| e.running) {
            return Err(BackendError::RemovalRejected(REASON_EXPORTING.into()));
        }
        if !state.removing.insert(path.to_owned()) {
            return Err(BackendError::RemovalRejected(REASON_REMOVING.into()));
        }
        Ok(Self(s.clone(), path.to_owned()))
    }
}

impl Drop for RemovalReservation {
    fn drop(&mut self) {
        self.0
            .st
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .removing
            .remove(&self.1);
    }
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
    let reservation = RemovalReservation::acquire(s, path)?;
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
            let pending_dir = s2
                .paths
                .base_directory()
                .join("app")
                .join("recycle-pending");
            let moved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // 同じ録画の強検証が元動画を読み取り保持している場合は中止して解放を待つ。
                cancel_verification_for(&s2, &p);
                // 保存済み録画をごみ箱へ移す前に、学習の特徴量永続化が終わるのを待つ（fail-open）。
                // 索引キャッシュはこの後に破棄することで再索引を避ける。
                if let Some(l) = s2.learning.get()
                    && s2
                        .ledger
                        .get_including_pending(&p, expected.0, expected.1)
                        .is_some()
                {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        l.recorder.ensure_features_persisted(&source)
                    }));
                }
                s2.st.lock().unwrap().media.remove(&p);
                super::recycle::move_recording(&source, &pending_dir)
            }))
            .unwrap_or_else(|_| Err("ごみ箱へ移す処理中に予期しないエラーが発生しました".into()));
            let trashed = moved.is_ok();
            let message = moved
                .map(|item| {
                    let mut st = s2.st.lock().unwrap();
                    // フォルダーの見張りを待たずに外す。待つ間に「これから」へ戻って見える。
                    st.listing
                        .retain(|l| l.path != p || (l.size, l.last_write.utc_ticks()) != expected);
                    // 指紋を無効化しておくことで、直後に元へ戻したときも
                    // refresh_listing が確実に再読込する（ロック保持中の I/O や
                    // 新規ファイル取りこぼしを避ける）。
                    st.listing_sig = 0;
                    st.trashed.insert(p.clone(), item);
                })
                .err();
            drop(reservation);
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
            let message =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| item.restore().err()))
                    .unwrap_or_else(|_| {
                        Some("元に戻す処理中に予期しないエラーが発生しました".into())
                    });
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
    let reservation = RemovalReservation::acquire(s, path)?;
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
    std::thread::Builder::new()
        .spawn(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| remove(&s2, &p, &ticket)))
                    .unwrap_or_else(|_| Err("削除処理中に予期しないエラーが発生しました".into()));
            drop(reservation);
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
    // 空いた容量は「元動画の大きさ - 保存したクリップの大きさ」の正味。
    // removal の freed_bytes は元動画の大きさそのものなので使わない。
    let _ = result.freed_bytes;
    Ok(fallback_freed)
}

#[cfg(test)]
mod tests;
