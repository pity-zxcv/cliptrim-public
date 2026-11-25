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
use cliptrim_media::probe::fingerprint;
use cliptrim_pipeline::plan_file;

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
    if s.ledger.get_by_path(&req.source).is_some_and(|r| r.deleted) {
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
    std::thread::Builder::new()
        .name("cliptrim-export".into())
        .spawn(move || {
            let outcome = run_export(&s2, &req, &cancel, job);
            finish_export(&s2, &req, outcome, job);
        })
        .map_err(BackendError::Io)?;
    Ok(job)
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
        return Err("録画が変わりました。開き直してください".to_string());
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
    for c in &req.clips {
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
            .unwrap_or_else(|| "保存先の空きが足りません".to_string());
        s.st.lock().unwrap().output_problem = Some(why.clone());
        s.emit(BackendEvent::SettingsChanged);
        return Err(why);
    }
    set_stage("保存しています");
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
    let run = services.exporter().run(&plan, Some(&progress), cancel);
    Ok((plan, run))
}

fn finish_export(s: &Arc<Shared>, req: &ExportRequest, outcome: ExportOutcomeResult, job: JobId) {
    let path = &req.source;
    let (succeeded, message) = match outcome {
        Ok((plan, run)) if run.all_succeeded() => {
            let record = remember(s, req, &plan, &run);
            // 学習の記録（範囲 2 つ以上は記録係が学習例にしない。fail-open）。
            if req.use_for_learning
                && let Some(l) = s.learning.get()
            {
                let recorder = l.recorder.clone();
                let (plan, run) = (plan.clone(), run.clone());
                std::thread::spawn(move || {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        recorder.record_commit(&plan, &run)
                    }));
                });
            }
            let mut st = s.st.lock().unwrap();
            st.output_problem = None;
            st.runs.insert(path.clone(), run.clone());
            st.verify.insert(
                path.clone(),
                VerifyEntry {
                    state: VerificationState::None,
                },
            );
            if let Some(e) = st.exporting.get_mut(path) {
                e.running = false;
                e.result = Some(outcome_of(&run));
            }
            drop(st);
            let _ = record;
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
            st.failed.insert(path.clone(), message.clone());
            if let Some(e) = st.exporting.get_mut(path) {
                e.running = false;
                e.result = Some(outcome_of(&run));
            }
            (false, Some(message))
        }
        Err(message) => {
            let mut st = s.st.lock().unwrap();
            st.failed.insert(path.clone(), message.clone());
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
    if succeeded {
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
) -> SavedRecord {
    let plan_path = s.ledger.plan_path(&plan.plan_id);
    if let Err(e) = plan_file::save(&plan_path.to_string_lossy(), plan) {
        eprintln!("保存計画を控えられませんでした: {e}");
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
    s.ledger.upsert(record)
}

/// 控えから計画と実行結果を組み立てる（再起動後の強検証・削除用）。
fn plan_and_run(
    s: &Arc<Shared>,
    path: &Path,
) -> Option<(SavedRecord, ExportPlan, ExportRunResult)> {
    let record = s.ledger.get_by_path(path)?;
    let plan = plan_file::load(&record.plan_file).ok()?;
    if plan.plan_id != record.plan_id {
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
            .map(|services| services.receipts().load_all())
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
    if wanted.is_empty() {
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
    s.st.lock().unwrap().verify.insert(
        path.to_path_buf(),
        VerifyEntry {
            state: state.clone(),
        },
    );
    state
}

pub(super) fn enqueue_verification(s: &Arc<Shared>, path: &Path) {
    if s.ledger.get_by_path(path).is_none_or(|r| r.deleted) {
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
    s.st.lock().unwrap().verify.insert(
        path.to_path_buf(),
        VerifyEntry {
            state: state.clone(),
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
    let Some((_, plan, run)) = plan_and_run(s, path) else {
        return fail("保存の記録を読めませんでした".into());
    };
    let service = services.strong_verification();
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
    service.start(&run, &plan, None);
    // 強検証は全復号なので数分かかることがある。終わりの通知を待つ。
    let last = loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(state) => break Some(state),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if s.shutdown.load(Ordering::SeqCst) {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };
    match last {
        Some(state) if state.ready => {
            set_verify(s, path, VerificationState::Ready);
            // 照合の世代を進める（片付けで見せた世代と照らす）。
            s.ledger.update(path, |r| r.generation += 1);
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
        None => fail("保存したクリップを確かめられませんでした".into()),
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
        let verification = match s
            .st
            .lock()
            .unwrap()
            .verify
            .get(&l.path)
            .map(|v| v.state.clone())
        {
            Some(state) => state,
            None => {
                let receipts = receipts.get_or_insert_with(|| {
                    s.services
                        .as_ref()
                        .map(|services| services.receipts().load_all())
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
    if record.generation != confirmation.verification_generation {
        return reject("確かめた内容が変わりました");
    }
    if verification_of(s, path) != VerificationState::Ready {
        return reject("保存したクリップをまだ確かめていません");
    }
    if !record.attention_cleared() {
        return reject("枠の外の盛り上がりを確かめていません");
    }
    if s.services.is_none() {
        return reject("保存の準備ができていません");
    }
    let job = s.new_job(None);
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let result = remove(&s2, &p);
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

fn remove(s: &Arc<Shared>, path: &Path) -> Result<i64, String> {
    let services = s.services.as_ref().ok_or("保存の準備ができていません")?;
    let (record, plan, run) = plan_and_run(s, path).ok_or("保存の記録を読めませんでした")?;
    // 学習の特徴量の書き込みが終わってから消す（fail-open。待てなくても止めない）。
    if let Some(l) = s.learning.get() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            l.recorder.ensure_features_persisted(&plan.source)
        }));
    }
    // 画面のプレーヤーが開いていると共有違反になる。画面は削除の前に閉じている。
    // 自分のキャッシュ（索引）は実体を開いたままにしないので、ここで捨てるだけ。
    s.st.lock().unwrap().media.remove(path);
    // プレーヤーが閉じるのは非同期なので、共有違反（in-use）のときだけ少し待って
    // 照合からやり直す（ほかの拒否理由はやり直さない。fail-closed）。
    let mut result = services.remove_source(&plan, &run, true, record.attention_cleared(), None);
    for _ in 0..10 {
        if result.removed || result.error_code.as_deref() != Some("in-use") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        result = services.remove_source(&plan, &run, true, record.attention_cleared(), None);
    }
    if !result.removed {
        return Err(result
            .error_message
            .unwrap_or_else(|| "削除できませんでした".to_string()));
    }
    s.ledger.update(path, |r| r.deleted = true);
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
        record.freed_bytes()
    })
}
