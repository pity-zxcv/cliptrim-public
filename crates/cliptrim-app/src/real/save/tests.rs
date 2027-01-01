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
    let plan_id = Uuid::new_v4().to_string();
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
        pending_resave: false,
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
fn removal_reserves_source_before_worker_and_releases_on_failure() {
    let fixture = removal_fixture("removing");
    let s = &fixture.backend.s;
    let path = &fixture.source;
    let reservation = RemovalReservation::acquire(s, path).unwrap();
    assert!(RemovalReservation::acquire(s, path).is_err());
    assert!(ensure_export_available(&s.st.lock().unwrap(), path).is_err());
    drop(reservation);
    assert!(ensure_export_available(&s.st.lock().unwrap(), path).is_ok());
    assert!(path.is_file());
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
fn stale_verification_cannot_claim_or_finish_a_resaved_plan() {
    let fixture = removal_fixture("stale-verify");
    let s = &fixture.backend.s;
    // ワーカーを止め、テスト側でキューを 1 件ずつ実行する。
    s.shutdown.store(true, Ordering::SeqCst);
    let path = &fixture.source;
    let mut record = s.ledger.get_by_path(path).unwrap();
    let old = VerificationTarget::new(path, &record);
    record.plan_id = "new-plan".into();
    let next = s.ledger.upsert(record).unwrap();
    let target = VerificationTarget::new(path, &next);
    let progress = VerificationState::Running {
        fraction: Some(0.5),
    };
    let entry = VerifyEntry {
        state: VerificationState::None,
        plan_id: Some(next.plan_id.clone()),
        generation: Some(next.generation),
    };
    s.st.lock().unwrap().verify.insert(path.clone(), entry);
    assert!(!set_verify(s, &old, progress.clone(), old.generation));
    assert_eq!(verification_of(s, path), VerificationState::None);
    enqueue_verification(s, path);
    enqueue_verification(s, path);
    let queued = s
        .verify_queue
        .0
        .lock()
        .unwrap()
        .drain(..)
        .collect::<Vec<_>>();
    assert_eq!(queued, std::slice::from_ref(&target));
    assert!(set_verify(s, &target, progress.clone(), next.generation));
    assert!(!set_verify(
        s,
        &old,
        VerificationState::Failed {
            message: "stale".into()
        },
        old.generation
    ));
    assert!(!set_verify(
        s,
        &old,
        VerificationState::Ready,
        old.generation + 1
    ));
    verify_one(s, &old);
    assert_eq!(verification_of(s, path), progress);
    // 新計画のファイルが無いので、自分の失敗で終端になる。
    verify_one(s, &queued[0]);
    assert!(matches!(
        verification_of(s, path),
        VerificationState::Failed { .. }
    ));
}

#[test]
fn export_success_with_failed_ledger_write_notifies_and_does_not_offer_cleanup() {
    let _exclusive = super::super::ledger::TEST_STREAM_LOCK.lock().unwrap();
    let fixture = removal_fixture("ledger-write-fail");
    let s = fixture.backend.s.clone();
    let record = s.ledger.get_by_path(&fixture.source).unwrap();
    fixture
        .backend
        .set_recordings_dir(fixture._root.0.clone())
        .unwrap();
    assert!(deletable(&s).iter().any(|item| item.path == fixture.source));
    let mut plan = plan_file::load(&record.plan_file).unwrap();
    plan.plan_id = Uuid::new_v4().to_string();
    s.ledger
        .begin_resave(&fixture.source, record.size, record.last_write_utc_ticks)
        .unwrap();
    assert_eq!(
        verification_of(&s, &fixture.source),
        VerificationState::None
    );
    let ledger_file = Path::new(&record.plan_file)
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join("saved.json");
    let before = std::fs::read(&ledger_file).unwrap();
    let app_dir = ledger_file.parent().unwrap().to_path_buf();

    let _reset = FactoryReset;
    atomic_json::set_temp_stream_factory(Some(std::sync::Arc::new(move |path: &Path| {
        if path.parent() == Some(app_dir.as_path())
            && path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("saved.json.tmp-")
        {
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
            size: record.size,
            last_write_time: Timestamp::from_utc_ticks(record.last_write_utc_ticks),
            ranges: Vec::new(),
        },
        exclude_from_learning: false,
    };
    let job = s.new_job(None);

    let tb = plan.movie_time_base;
    finish_export(&s, &request, Ok((plan, run, tb)), job);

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
    enqueue_verification(&s, &fixture.source);
    assert_eq!(
        verification_of(&s, &fixture.source),
        VerificationState::None
    );
    assert!(deletable(&s).is_empty());
    assert!(load_removal_target(&s, &fixture.source, &fixture.ticket).is_err());
    let reopened = super::super::ledger::Ledger::open(&s.paths);
    assert!(reopened.get_by_path(&fixture.source).is_none());
    assert!(
        reopened
            .get(&fixture.source, record.size, record.last_write_utc_ticks)
            .is_none()
    );
    assert!(fixture.source.exists());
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
        exclude_from_learning: false,
    };

    remember(&s, &request, &plan, &run, plan.movie_time_base).unwrap();

    // runs に無い = 再起動後。検証は控えた計画だけを頼りにする。
    s.st.lock().unwrap().runs.clear();
    let (_, restored, _) = plan_and_run(&s, &fixture.source).unwrap();
    assert_eq!(restored.clips[0].audio, effective.audio);
}
