//! RealBackend の結合試験。
//!
//! - 実ツール不要: 確認の無い保存・記録の無い削除を拒否する（fail-closed）、設定・保存先・学習
//! - `CLIPTRIM_MEDIA_TESTS=1` のときだけ: ffmpeg で作った合成素材（HEVC/AAC、1 秒ごとの
//!   キーフレーム）を一時フォルダーに置き、開く → 索引 → 容量の見積もり → サムネイル・波形 →
//!   保存 → 強検証 → アプリの再起動 → 片付け（削除）まで本物の部品で通す。
//!   実素材は使わない（削除は合成素材のコピーだけ）。

use cliptrim_test_support::attempts;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cliptrim_app::RealBackend;
use cliptrim_app::backend::*;
use cliptrim_core::{ClipOrigin, CutRange, MediaTime, ReviewState, TimeBase, Timestamp};
use cliptrim_media::CancelToken;
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use cliptrim_storage::paths::ClipTrimPaths;

fn media_tests_enabled() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!("SKIP: CLIPTRIM_CI=1 では ffmpeg/ffprobe を使う試験を実行しません");
        return false;
    }
    std::env::var("CLIPTRIM_MEDIA_TESTS").ok().as_deref() == Some("1")
}

struct Workspace {
    root: PathBuf,
}

impl Workspace {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cliptrim-app-it-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(root.join("replays")).unwrap();
        Self { root }
    }
    fn paths(&self) -> ClipTrimPaths {
        ClipTrimPaths::from_root(self.root.join("appdata"))
    }
    fn replays(&self) -> PathBuf {
        self.root.join("replays")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // 子プロセス（ffmpeg）が離すのを少し待ってから消す。
        for () in attempts(Duration::from_secs(2)) {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
        }
    }
}

fn wait_until(
    b: &RealBackend,
    limit: Duration,
    mut done: impl FnMut(&RealBackend) -> bool,
) -> bool {
    for () in attempts(limit) {
        b.drain_events();
        if done(b) {
            return true;
        }
    }
    false
}

fn clip(tb: TimeBase, s: f64, e: f64, review: ReviewState) -> CutRange {
    let mut c = CutRange::new_empty(tb);
    c.start_pts = Some(tb.from_seconds(s));
    c.end_pts = Some(tb.from_seconds(e));
    c.requested_in_pts = c.start_pts;
    c.requested_out_pts = c.end_pts;
    c.review = review;
    c
}

fn approval(path: &Path, clips: &[CutRange]) -> ExportApproval {
    let meta = std::fs::metadata(path).unwrap();
    ExportApproval {
        path: path.to_path_buf(),
        size: meta.len() as i64,
        last_write_time: Timestamp::from_system_time(meta.modified().unwrap()),
        ranges: clips
            .iter()
            .map(|c| TimeRange {
                start: MediaTime::new(c.start_pts.unwrap(), c.video_time_base),
                end: MediaTime::new(c.end_pts.unwrap(), c.video_time_base),
            })
            .collect(),
    }
}

#[test]
fn rejects_unconfirmed_export_and_unrecorded_delete() {
    let ws = Workspace::new("reject");
    let rec = ws.replays().join("Replay 2026-11-07 15-19-02.mp4");
    std::fs::write(&rec, b"not a real mp4").unwrap();
    // 書いた直後は「録画中」扱いになるので、更新時刻を 1 分前にしておく。
    std::fs::OpenOptions::new()
        .write(true)
        .open(&rec)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    let b = RealBackend::open(ws.paths());
    assert!(b.recordings_dir().is_none(), "初回はフォルダー未選択");
    assert!(matches!(
        b.list_recordings(),
        Err(BackendError::NoRecordingsDir)
    ));
    b.set_recordings_dir(ws.replays()).unwrap();
    let out = b.output_dir().expect("保存先");
    assert!(out.is_default);
    assert_eq!(out.dir, ws.replays().join("Clips"));

    let tb = TimeBase::new(1, 15360).unwrap();
    // 手で作った範囲でも確認していなければ拒否（§13.1-11）。
    let unconfirmed_clips = vec![clip(tb, 1.0, 2.0, ReviewState::NotRequired)];
    let unconfirmed = ExportRequest {
        source: rec.clone(),
        approval: approval(&rec, &unconfirmed_clips),
        clips: unconfirmed_clips,
        output_dir: out.dir.clone(),
        exclude_from_learning: false,
    };
    assert!(matches!(
        b.start_export(&unconfirmed),
        Err(BackendError::ExportRejected(_))
    ));
    let mut suggested = clip(tb, 1.0, 2.0, ReviewState::Pending);
    suggested.origin = ClipOrigin::Suggested;
    assert!(matches!(
        b.start_export(&ExportRequest {
            clips: vec![suggested],
            ..unconfirmed.clone()
        }),
        Err(BackendError::ExportRejected(_))
    ));
    // 保存の記録が無い録画・確認の無い削除は拒否。
    let confirm = RemovalConfirmation {
        user_confirmed: true,
        verification_generation: 1,
    };
    assert!(matches!(
        b.delete_source(&rec, &confirm),
        Err(BackendError::RemovalRejected(_))
    ));
    assert!(matches!(
        b.delete_source(
            &rec,
            &RemovalConfirmation {
                user_confirmed: false,
                ..confirm
            }
        ),
        Err(BackendError::RemovalRejected(_))
    ));
    assert!(rec.is_file(), "何も消さない");

    // 設定は C# と同じ settings.json に残り、次の起動でも同じ。
    b.set_preview_volume(55, true);
    b.set_last_output_dir(Some(ws.root.join("out")));
    b.skip_recording(&rec);
    let skipped = b
        .list_recordings()
        .unwrap()
        .into_iter()
        .find(|i| i.path == rec)
        .unwrap();
    assert_eq!(skipped.state, RecordingState::Skipped);
    assert!(b.learning().enabled, "学習のデータ置き場を開けた");
    drop(b);
    let b2 = RealBackend::open(ws.paths());
    assert_eq!(b2.recordings_dir(), Some(ws.replays()), "前回のフォルダー");
    let s = b2.settings();
    assert_eq!((s.preview_volume_percent, s.preview_muted), (55, true));
    assert_eq!(b2.output_dir().unwrap().dir, ws.root.join("out"));
    assert!(!b2.output_dir().unwrap().is_default);
}

/// ごみ箱への移動: 一覧にある録画は確認・照合なしでフォルダーから出せる。
/// 一覧に無いものは拒否し、何も消さない。
#[test]
fn trash_moves_listed_recording_out_of_the_folder() {
    let ws = Workspace::new("trash");
    let rec = ws.replays().join("Replay 2026-11-07 15-19-02.mp4");
    std::fs::write(&rec, b"not a real mp4").unwrap();
    // 書いた直後は「録画中」扱いになるので、更新時刻を 1 分前にしておく。
    std::fs::OpenOptions::new()
        .write(true)
        .open(&rec)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    let b = RealBackend::open(ws.paths());
    b.set_recordings_dir(ws.replays()).unwrap();
    assert!(
        wait_until(&b, Duration::from_secs(5), |b| {
            b.list_recordings()
                .map(|items| items.iter().any(|i| i.path == rec))
                .unwrap_or(false)
        }),
        "一覧に並ぶ"
    );
    let item = b
        .list_recordings()
        .unwrap()
        .into_iter()
        .find(|i| i.path == rec)
        .unwrap();
    let id = cliptrim_storage::win32::read_file_identity(&rec).unwrap();
    let mut source = cliptrim_core::SourceIdentity::new(
        rec.to_string_lossy(),
        id.volume_serial,
        id.file_id,
        item.size,
        item.last_write_time,
        item.last_write_time,
        "",
    );
    // 一覧に無いパスは拒否し、何も消さない。
    assert!(matches!(
        b.trash_source(&cliptrim_core::SourceIdentity {
            canonical_path: ws.root.join("outside.mp4").to_string_lossy().into_owned(),
            ..source.clone()
        }),
        Err(BackendError::RemovalRejected(_))
    ));
    source.last_write_utc_ticks -= 1;
    assert!(matches!(
        b.trash_source(&source),
        Err(BackendError::RemovalRejected(_))
    ));
    assert!(rec.is_file());
    // 一覧にある録画はごみ箱へ移せる（強検証・照合は要らない）。
    source.last_write_utc_ticks += 1;
    b.trash_source(&source).expect("trash_source");
    // 終わるまで待ちながら通知を集める（wait_until は通知を読み捨てるので手で回す）。
    // ファイルが消えるのと SourceRemoved の通知は前後することがあるので、両方そろうまで待つ。
    let mut events = Vec::new();

    for () in attempts(Duration::from_secs(10)) {
        events.extend(b.drain_events());
        let removed_notice = events.iter().any(|e| {
            matches!(
                e,
                BackendEvent::SourceRemoved { path, removed: true, .. } if *path == rec
            )
        });
        if !rec.exists() && removed_notice {
            break;
        }
    }
    events.extend(b.drain_events());
    assert!(!rec.exists(), "ごみ箱へ移すとフォルダーから消える");
    assert!(
        events.iter().any(|e| matches!(
            e,
            BackendEvent::SourceRemoved {
                path,
                removed: true,
                ..
            } if *path == rec
        )),
        "SourceRemoved(removed) が出る: {events:?}"
    );
    assert!(
        wait_until(&b, Duration::from_secs(10), |b| {
            b.list_recordings()
                .map(|items| items.iter().all(|i| i.path != rec))
                .unwrap_or(false)
        }),
        "一覧からも外れる"
    );

    // 同じ名前が埋まっていれば上書きしない。衝突を解消したら再試行できる。
    std::fs::write(&rec, b"replacement").unwrap();
    b.restore_trashed(&rec).unwrap();
    let failed = attempts(Duration::from_secs(10)).any(|()| {
        b.drain_events().iter().any(|event| {
            matches!(
                event,
                BackendEvent::SourceRestored { path, message: Some(_) } if path == &rec
            )
        })
    });
    assert!(failed);
    assert_eq!(std::fs::read(&rec).unwrap(), b"replacement");
    std::fs::rename(&rec, ws.root.join("replacement")).unwrap();

    // 元に戻す: ごみ箱から出して、同じ名前・同じ中身で一覧へ戻す。
    b.restore_trashed(&rec).expect("restore_trashed");
    let mut restored = None;
    for () in attempts(Duration::from_secs(20)) {
        restored = b.drain_events().into_iter().find_map(|e| match e {
            BackendEvent::SourceRestored { path, message } if path == rec => Some(message),
            _ => None,
        });
        if restored.is_some() {
            break;
        }
    }
    assert_eq!(restored, Some(None), "戻せた");
    assert_eq!(std::fs::read(&rec).unwrap(), b"not a real mp4");
    assert_eq!(
        std::fs::read_dir(ws.replays()).unwrap().count(),
        1,
        "途中の名前のファイルを残さない"
    );
    let back = b.list_recordings().unwrap();
    assert!(back.iter().any(|i| i.path == rec), "一覧に戻る");
    assert!(b.restore_trashed(&rec).is_err(), "もう戻すものは無い");
}

/// 確認が終わったあとに同じパスへ別の録画を置いたら、保存計画を作る前に拒否する。
#[test]
fn export_rejects_recording_replaced_after_confirmation() {
    let ws = Workspace::new("swap");
    let rec = ws.replays().join("Replay 2026-11-07 15-19-02.mp4");
    std::fs::write(&rec, vec![1u8; 128]).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&rec)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    let b = RealBackend::open(ws.paths());
    b.set_recordings_dir(ws.replays()).unwrap();
    let out = b.output_dir().expect("保存先");
    let tb = TimeBase::new(1, 15360).unwrap();
    let clips = vec![clip(tb, 1.0, 2.0, ReviewState::Approved)];
    let approved = approval(&rec, &clips);

    // 利用者が確かめたあとに、同じパスへ別内容の録画を置く。
    std::fs::write(&rec, vec![2u8; 256]).unwrap();
    let err = b
        .start_export(&ExportRequest {
            source: rec.clone(),
            clips,
            output_dir: out.dir,
            approval: approved,
            exclude_from_learning: false,
        })
        .expect_err("差し替えた録画は保存できない");
    assert!(
        matches!(err, BackendError::ExportRejected(_)),
        "期待外の拒否: {err:?}"
    );
    assert!(err.to_string().contains("録画が変わりました"));
    assert_eq!(std::fs::read(&rec).unwrap(), vec![2u8; 256]);
}

/// 画面は待機中に見回らない: 通知を積んだら起こし口が呼ばれる（裏のスレッドからでも）。
#[test]
fn emits_wake_the_screen() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let ws = Workspace::new("wake");
    let b = RealBackend::open(ws.paths());
    let woke = Arc::new(AtomicUsize::new(0));
    let w = woke.clone();
    b.set_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(b.next_poll(), None, "時刻で見回る必要は無い");
    b.drain_events();
    let before = woke.load(Ordering::SeqCst);
    // 設定の変更（同じスレッド）と、フォルダーの見張り（裏のスレッド）の通知。
    b.set_keep_last_seconds(30);
    assert!(woke.load(Ordering::SeqCst) > before, "設定の通知で起こす");
    b.set_recordings_dir(ws.replays()).unwrap();

    let after_dir = woke.load(Ordering::SeqCst);
    std::fs::write(ws.replays().join("Replay 2026-11-07 16-00-00.mp4"), b"x").unwrap();
    for () in attempts(Duration::from_secs(10)) {
        if woke.load(Ordering::SeqCst) > after_dir {
            break;
        }
    }
    assert!(
        woke.load(Ordering::SeqCst) > after_dir,
        "新しい録画（見張りのスレッド）でも起こす"
    );
    assert!(!b.drain_events().is_empty());
}

/// 合成素材（12 秒・240fps・1 秒ごとのキーフレーム・AAC）。
fn make_fixture(dir: &Path, name: &str) -> PathBuf {
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, CancelToken::none())
        .expect("ffmpeg");
    let path = dir.join(name);
    let status = Command::new(&ffmpeg.executable_path)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=240:duration=12",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=12",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "keyint=240:min-keyint=240:scenecut=0:bframes=0",
            "-pix_fmt",
            "yuv420p",
            "-tag:v",
            "hev1",
            "-video_track_timescale",
            "15360",
            "-fps_mode",
            "cfr",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-ac",
            "2",
            "-shortest",
        ])
        .arg(&path)
        .status()
        .expect("ffmpeg を起動できません");
    assert!(status.success() && path.is_file(), "合成素材を作れません");
    path
}

#[test]
fn full_flow_on_synthetic_recordings() {
    if !media_tests_enabled() {
        eprintln!("SKIP: CLIPTRIM_MEDIA_TESTS=1 のときだけ（ffmpeg を使う）");
        return;
    }
    let ws = Workspace::new("flow");
    let a = make_fixture(&ws.replays(), "Replay 2026-11-07 15-19-02.mp4");
    let other = make_fixture(&ws.replays(), "Replay 2026-11-07 15-24-48.mp4");
    let b = RealBackend::open(ws.paths());
    b.set_recordings_dir(ws.replays()).unwrap();
    // 書き終えた直後の 3 秒は「録画中」。
    assert!(
        wait_until(&b, Duration::from_secs(20), |b| {
            b.list_recordings()
                .unwrap()
                .iter()
                .filter(|i| !i.is_writing && i.duration.is_some())
                .count()
                == 2
        }),
        "一覧に長さが出る"
    );
    let item = b
        .list_recordings()
        .unwrap()
        .into_iter()
        .find(|i| i.path == a)
        .unwrap();
    assert!((item.duration.unwrap().seconds() - 12.0).abs() < 0.1);
    assert!(
        wait_until(&b, Duration::from_secs(30), |b| {
            b.list_recordings()
                .unwrap()
                .iter()
                .all(|i| i.thumbnail.is_some())
        }),
        "行のサムネイル"
    );

    // 開く → 索引 → 容量の見積もり。
    let summary = b.open_recording(&a).unwrap();
    assert_eq!(summary.video.frame_rate_label, "240fps");
    assert!(
        summary.eligibility.is_supported,
        "{:?}",
        summary.eligibility
    );
    b.start_index(&a);
    b.start_thumbnails(&a);
    b.start_waveform(&a);
    let sug_job = b.start_suggestion(&a);
    assert!(wait_until(&b, Duration::from_secs(30), |b| b
        .index(&a)
        .is_some()));
    let index = b.index(&a).unwrap();
    let tb = index.video().time_base();
    let bounds: Vec<f64> = index
        .safe_boundary_pts()
        .iter()
        .map(|p| tb.to_seconds(*p))
        .collect();
    assert!(bounds.len() >= 10, "1 秒ごとの安全境界: {bounds:?}");
    let range = TimeRange {
        start: cliptrim_core::MediaTime::new(tb.from_seconds(7.0), tb),
        end: summary.duration,
    };
    let est = b.estimate_kept_bytes(&a, &[range]).expect("見積もり");
    assert!(est.kept_bytes > 0 && est.freed_bytes > 0);
    assert!(est.kept_bytes < (std::fs::metadata(&a).unwrap().len() as i64));
    assert!(wait_until(&b, Duration::from_secs(60), |b| !b
        .thumbnails(&a)
        .is_empty()));
    assert!(wait_until(&b, Duration::from_secs(30), |b| b
        .waveform(&a)
        .is_some()));
    assert!(
        b.thumbnail_at(&a, cliptrim_core::MediaTime::new(tb.from_seconds(5.3), tb))
            .is_some()
    );
    // 学習データが無いので提案は出ない（fail-open: 計算は終わり、提案は無い）。
    assert!(wait_until(&b, Duration::from_secs(60), |b| b
        .job_status(sug_job)
        .is_done()));
    assert!(b.suggestion(&a).is_none());

    // 保存（確認済みの 1 範囲）→ 完了の通知 → 保存済み。
    let out_dir = ws.root.join("clips");
    b.set_last_output_dir(Some(out_dir.clone()));
    let export_clips = vec![clip(tb, 7.0, 12.0, ReviewState::Approved)];
    let mut export_approval = approval(&a, &export_clips);
    export_approval.path = PathBuf::from(&summary.identity.canonical_path);
    export_approval.size = summary.identity.size;
    export_approval.last_write_time =
        Timestamp::from_utc_ticks(summary.identity.last_write_utc_ticks);
    let request = ExportRequest {
        source: a.clone(),
        clips: export_clips,
        output_dir: out_dir.clone(),
        approval: export_approval,
        exclude_from_learning: false,
    };
    b.start_export(&request).unwrap();
    let mut finished = None;

    for () in attempts(Duration::from_secs(120)) {
        if finished.is_some() {
            break;
        }
        for e in b.drain_events() {
            if let BackendEvent::ExportFinished {
                path,
                succeeded,
                message,
            } = e
                && path == a
            {
                finished = Some((succeeded, message));
            }
        }
    }
    let (ok, msg) = finished.expect("保存が終わる");
    assert!(ok, "保存できない: {msg:?}");
    let clips: Vec<_> = std::fs::read_dir(&out_dir).unwrap().flatten().collect();
    assert_eq!(clips.len(), 1, "クリップが 1 本");
    let item = b
        .list_recordings()
        .unwrap()
        .into_iter()
        .find(|i| i.path == a)
        .unwrap();
    assert_eq!(item.state, RecordingState::Saved);
    assert_eq!(item.saved_ranges.len(), 1);
    // 強検証は保存のあと backend が自分で始める。
    assert!(
        wait_until(&b, Duration::from_secs(180), |b| b.verification(&a)
            == VerificationState::Ready),
        "強検証: {:?}",
        b.verification(&a)
    );

    // アプリを閉じて開き直しても「保存済み・照合済み」で、片付けられる。
    drop(b);
    let b = RealBackend::open(ws.paths());
    assert!(wait_until(&b, Duration::from_secs(10), |b| {
        b.list_recordings()
            .map(|l| {
                l.iter()
                    .any(|i| i.path == a && i.state == RecordingState::Saved)
            })
            .unwrap_or(false)
    }));
    assert_eq!(b.verification(&a), VerificationState::Ready, "receipt から");
    let row = b
        .deletable_recordings()
        .into_iter()
        .find(|d| d.path == a)
        .expect("片付けの行");
    assert!(row.freed_bytes > 0);
    // 見せた世代が違う・確認が無いものは拒否。
    assert!(
        b.delete_source(
            &a,
            &RemovalConfirmation {
                user_confirmed: true,
                verification_generation: row.verification_generation + 1,
            }
        )
        .is_err()
    );
    // 盛り上がりがあれば「不要」にしてから。
    for flag in &row.attention {
        b.dismiss_attention(&a, flag.at);
    }
    let row = b
        .deletable_recordings()
        .into_iter()
        .find(|d| d.path == a)
        .unwrap();
    assert!(row.attention.iter().all(|f| f.dismissed));
    b.delete_source(
        &a,
        &RemovalConfirmation {
            user_confirmed: true,
            verification_generation: row.verification_generation,
        },
    )
    .unwrap();
    let mut removed = None;

    for () in attempts(Duration::from_secs(60)) {
        if removed.is_some() {
            break;
        }
        for e in b.drain_events() {
            if let BackendEvent::SourceRemoved {
                path,
                removed: r,
                message,
                ..
            } = e
                && path == a
            {
                removed = Some((r, message));
            }
        }
    }
    let (r, message) = removed.expect("削除が終わる");
    assert!(r, "削除できない: {message:?}");
    assert!(!a.exists(), "元の録画は消えた");
    assert!(other.is_file(), "ほかの録画は残る");
    assert_eq!(
        std::fs::read_dir(&out_dir).unwrap().count(),
        1,
        "クリップは残る"
    );
    // 削除済みは保存し直せない。
    assert!(b.start_export(&request).is_err());
}

#[test]
fn resaving_one_range_as_two_ranges_excludes_learning_after_restart() {
    if !media_tests_enabled() {
        eprintln!("SKIP: CLIPTRIM_MEDIA_TESTS=1 のときだけ（ffmpeg を使う）");
        return;
    }
    use cliptrim_storage::learning_domain::ExclusionReason;
    use cliptrim_storage::learning_store::LearningExampleStore;

    let ws = Workspace::new("learn-resave");
    let source_file = make_fixture(&ws.replays(), "Replay 2026-11-07 16-19-02.mp4");
    let b = RealBackend::open(ws.paths());
    b.set_recordings_dir(ws.replays()).unwrap();
    // 作成直後の合成素材も録画中の保護期間が終わるまで開かない。
    assert!(wait_until(&b, Duration::from_secs(20), |b| {
        b.list_recordings()
            .unwrap()
            .iter()
            .any(|item| item.path == source_file && !item.is_writing && item.duration.is_some())
    }));
    let summary = b.open_recording(&source_file).unwrap();
    b.start_index(&source_file);
    assert!(wait_until(&b, Duration::from_secs(30), |b| b
        .index(&source_file)
        .is_some()));
    let tb = b.index(&source_file).unwrap().video().time_base();
    let out_dir = ws.root.join("clips-resave");
    b.set_last_output_dir(Some(out_dir.clone()));

    let export_and_wait = |clips: Vec<CutRange>| {
        let mut approved = approval(&source_file, &clips);
        approved.path = PathBuf::from(&summary.identity.canonical_path);
        approved.size = summary.identity.size;
        approved.last_write_time = Timestamp::from_utc_ticks(summary.identity.last_write_utc_ticks);
        let request = ExportRequest {
            source: source_file.clone(),
            clips,
            output_dir: out_dir.clone(),
            approval: approved,
            exclude_from_learning: false,
        };
        b.start_export(&request).unwrap();
        let mut finished = None;

        for () in attempts(Duration::from_secs(120)) {
            if finished.is_some() {
                break;
            }
            for event in b.drain_events() {
                if let BackendEvent::ExportFinished {
                    path,
                    succeeded,
                    message,
                } = event
                    && path == source_file
                {
                    finished = Some((succeeded, message));
                }
            }
        }
        let (ok, message) = finished.expect("保存が終わる");
        assert!(ok, "保存できない: {message:?}");
    };

    export_and_wait(vec![clip(tb, 7.0, 12.0, ReviewState::Approved)]);
    let examples = LearningExampleStore::new(ws.paths()).unwrap();
    assert!(wait_until(&b, Duration::from_secs(20), |_| {
        examples.load_all().iter().any(|e| e.is_training_input())
    }));

    export_and_wait(vec![
        clip(tb, 1.0, 2.0, ReviewState::Approved),
        clip(tb, 7.0, 12.0, ReviewState::Approved),
    ]);
    let key = summary.identity.key_of();
    assert!(wait_until(&b, Duration::from_secs(20), |_| {
        examples.exclusion_reason(&key) == Some(ExclusionReason::MultipleRanges)
            && examples.load_all().iter().all(|e| !e.is_training_input())
    }));
    assert!(
        examples.load_all().iter().all(|e| !e.is_training_input()),
        "1 範囲で作った既存例も学習入力から外れる"
    );

    drop(b);
    let reopened_backend = RealBackend::open(ws.paths());
    let reopened_examples = LearningExampleStore::new(ws.paths()).unwrap();
    assert_eq!(
        Some(ExclusionReason::MultipleRanges),
        reopened_examples.exclusion_reason(&key),
        "再起動後も実体キーの除外が効く"
    );
    assert!(
        reopened_examples
            .load_all()
            .iter()
            .all(|e| !e.is_training_input())
    );
    drop(reopened_backend);
}
