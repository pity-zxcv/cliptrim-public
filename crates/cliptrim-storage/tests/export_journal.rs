//! `ExportTransactionTests`・`ExportJournalSafetyTests`・`FailureRecoveryTests` の Rust 移植。
//! 未完成出力の記録（technical-spec §8）と 0s 障害試験。

mod common;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cliptrim_storage::atomic_json::{self, TempWrite};
use cliptrim_storage::domain::VerificationLevel;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::journal::{
    ExportJournal, ExportJournalEntry, ExportJournalUnavailableReason,
};
use cliptrim_storage::learning_domain::LearningRange;
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::session::SessionStore;
use cliptrim_storage::transaction::ExportTransactionFactory;
use cliptrim_storage::win32;
use common::{
    TempRoot, app_paths, guid_d, learning_example, receipt_for, session_state, sha, signals,
};

fn make_journal(paths: &ClipTrimPaths) -> Arc<ExportJournal> {
    Arc::new(ExportJournal::new(paths.clone(), None).unwrap())
}

fn output_dir(root: &TempRoot) -> PathBuf {
    let dir = root.join("out");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 実体のある partial を作り、その実体情報を持つ記録を返す。
fn entry_for_new_partial(output_dir: &Path) -> (ExportJournalEntry, String) {
    let partial = output_dir.join(format!(
        ".clip.{}.cliptrim-partial.mp4",
        cliptrim_storage::guid_n()
    ));
    fs::write(&partial, "partial").unwrap();
    let id = win32::read_file_identity(&partial).unwrap();
    (
        ExportJournalEntry {
            plan_id: "plan-1".into(),
            range_id: guid_d(),
            output_directory: output_dir.to_string_lossy().into_owned(),
            partial_path: Some(partial.to_string_lossy().into_owned()),
            desired_file_name: "clip.mp4".into(),
            volume_serial: id.volume_serial,
            file_id: id.file_id,
            size_at_begin: id.size,
            created_at: DateTimeOffset::utc_now().to_o_string(),
        },
        partial.to_string_lossy().into_owned(),
    )
}

/// 存在しない partial を指す記録（走査で落ちる対象）。
fn stale_entry(output_dir: &Path) -> ExportJournalEntry {
    ExportJournalEntry {
        plan_id: "plan-2".into(),
        range_id: guid_d(),
        output_directory: output_dir.to_string_lossy().into_owned(),
        partial_path: Some(
            output_dir
                .join(format!(
                    ".stale.{}.cliptrim-partial.mp4",
                    cliptrim_storage::guid_n()
                ))
                .to_string_lossy()
                .into_owned(),
        ),
        desired_file_name: "stale.mp4".into(),
        volume_serial: "V1".into(),
        file_id: "F1".into(),
        size_at_begin: 0,
        created_at: DateTimeOffset::utc_now().to_o_string(),
    }
}

/// 別スレッドで同じ名前の mutex を保持する（別プロセスの更新中を模す）。
type HeldMutex = (thread::JoinHandle<()>, std::sync::mpsc::Sender<()>);

fn hold_mutex(journal_path: &Path) -> HeldMutex {
    let name = cliptrim_storage::journal::get_mutex_name(journal_path);
    let (ready, acquired) = std::sync::mpsc::channel();
    let (release, done) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let mutex = win32::CrossProcessMutex::create(&name).unwrap();
        assert!(mutex.try_wait(15_000).is_acquired());
        ready.send(()).unwrap();
        let _ = done.recv();
        mutex.release();
    });
    acquired.recv_timeout(Duration::from_secs(16)).unwrap();
    (handle, release)
}

fn release_mutex(holder: HeldMutex) {
    holder.1.send(()).unwrap();
    holder.0.join().unwrap();
}

/// 既存ファイルを共有なしで開く（C# `FileShare.None` 相当）。
fn open_exclusive_existing(path: &Path) -> std::fs::File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

fn temp_file_count(directory: &Path) -> usize {
    if !directory.exists() {
        return 0;
    }
    fs::read_dir(directory)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-")
        })
        .count()
}

// ---------- ExportTransactionTests ----------

#[test]
fn commit_renames_to_final_name_and_clears_journal() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let range_id = uuid::Uuid::new_v4();

    let mut transaction = factory
        .begin(&out.to_string_lossy(), "plan-1", range_id, "clip01.mp4")
        .unwrap();
    assert!(Path::new(transaction.partial_path()).exists());
    assert!(transaction.partial_path().contains("cliptrim-partial"));
    assert_eq!(1, journal.load().len());

    fs::write(transaction.partial_path(), [1u8, 2, 3, 4]).unwrap();
    let committed = transaction.commit(None).unwrap();

    assert!(Path::new(&committed.path).exists());
    assert_eq!("clip01.mp4", committed.file_name);
    assert!(!Path::new(transaction.partial_path()).exists());
    assert!(journal.load().is_empty());
    assert_eq!(4, committed.identity.size);
    assert_eq!(4, fs::metadata(&committed.path).unwrap().len() as i64);
}

#[test]
fn begin_removes_stale_partial_of_the_same_range() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let range_id = uuid::Uuid::new_v4();

    let stale = out.join(format!(
        ".clip01.{}.{}.cliptrim-partial.mp4",
        range_id.simple(),
        cliptrim_storage::guid_n()
    ));
    fs::write(&stale, [9u8, 9, 9]).unwrap();
    let (mut entry, placeholder) = entry_for_new_partial(&out);
    fs::remove_file(placeholder).unwrap();
    let id = win32::read_file_identity(&stale).unwrap();
    entry.volume_serial = id.volume_serial;
    entry.file_id = id.file_id;
    entry.range_id = range_id.to_string();
    entry.desired_file_name = "clip01.mp4".into();
    entry.partial_path = Some(stale.to_string_lossy().into_owned());
    journal.add(entry).unwrap();
    let tag = range_id.simple();
    let keep = [
        out.join(format!("keep-{tag}-cliptrim-partial-finished.mp4")),
        out.join(format!("notes-cliptrim-partial-{tag}.txt")),
        out.join(format!(
            ".clip01.{tag}.{}.cliptrim-partial.mp4",
            cliptrim_storage::guid_n()
        )),
    ];
    for path in &keep {
        fs::write(path, b"keep").unwrap();
    }

    let transaction = factory
        .begin(&out.to_string_lossy(), "plan-1", range_id, "clip01.mp4")
        .unwrap();

    assert!(!stale.exists());
    for path in &keep {
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }
    assert!(Path::new(transaction.partial_path()).exists());
    assert_eq!(1, journal.load().len());
}

#[test]
fn begin_does_not_remove_partial_of_live_transaction() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));
    let range_id = uuid::Uuid::new_v4();

    let first = factory
        .begin(&out.to_string_lossy(), "plan-1", range_id, "first.mp4")
        .unwrap();
    fs::write(first.partial_path(), [1u8, 2, 3]).unwrap();

    let second = factory
        .begin(&out.to_string_lossy(), "plan-1", range_id, "second.mp4")
        .unwrap();

    assert!(
        Path::new(first.partial_path()).exists(),
        "実行中の partial を別の開始処理が削除してはいけません"
    );
    assert!(Path::new(second.partial_path()).exists());
}

#[test]
fn begin_keeps_partial_of_another_range() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));

    let other = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "other.mp4",
        )
        .unwrap();
    let other_path = other.partial_path().to_string();
    fs::write(&other_path, [7u8]).unwrap();
    std::mem::forget(other); // 残骸として残す。

    let transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();

    assert!(Path::new(&other_path).exists());
    assert!(Path::new(transaction.partial_path()).exists());
}

#[test]
fn commit_persists_record_before_renaming() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));

    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), [1u8, 2, 3]).unwrap();

    let recorded: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let partial_still: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    {
        let (rec, still) = (recorded.clone(), partial_still.clone());
        let partial = transaction.partial_path().to_string();
        let committed = transaction
            .commit(Some(
                &mut |output: &cliptrim_storage::domain::CommittedOutput| {
                    *rec.lock().unwrap() = Some(output.path.clone());
                    *still.lock().unwrap() = Path::new(&partial).exists();
                    Ok(())
                },
            ))
            .unwrap();
        assert_eq!(committed.path, recorded.lock().unwrap().clone().unwrap());
        assert!(committed.path.ends_with("clip01.mp4"));
    }
    assert!(*partial_still.lock().unwrap());
    assert!(!Path::new(transaction.partial_path()).exists());
}

#[test]
fn commit_remains_successful_when_journal_cleanup_cannot_write() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));

    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), [1u8, 2, 3]).unwrap();

    let _reader = OpenOptions::new()
        .read(true)
        .share_mode(0x1)
        .open(paths.journal_file_path())
        .unwrap();
    let committed = transaction.commit(None).unwrap();

    assert!(Path::new(&committed.path).exists());
    assert!(!Path::new(transaction.partial_path()).exists());
}

#[test]
fn commit_when_desired_name_exists_does_not_overwrite() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let existing = out.join("clip01.mp4");
    fs::write(&existing, "existing").unwrap();

    let factory = ExportTransactionFactory::new(Some(journal));
    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), "new").unwrap();
    let committed = transaction.commit(None).unwrap();

    assert_ne!(existing.to_string_lossy(), committed.path);
    assert_eq!("clip01_2.mp4", committed.file_name);
    assert_eq!("existing", fs::read_to_string(&existing).unwrap());
    assert_eq!("new", fs::read_to_string(&committed.path).unwrap());
}

#[test]
fn abort_deletes_partial_and_journal_entry() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));

    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();
    let partial = transaction.partial_path().to_string();
    fs::write(&partial, "partial").unwrap();

    transaction.abort().unwrap();
    drop(transaction);

    assert!(!Path::new(&partial).exists());
    assert!(journal.load().is_empty());
}

#[test]
fn abort_when_journal_is_locked_still_releases_active_lease() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));

    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), "partial").unwrap();

    {
        let _lock = OpenOptions::new()
            .read(true)
            .share_mode(0x1)
            .open(paths.journal_file_path())
            .unwrap();
        assert!(transaction.abort().is_err());
        assert!(!Path::new(transaction.partial_path()).exists());
        // 実行中 lease のファイルは消えている。
        assert!(fs::read_dir(&out).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".cliptrim-active-")
        }));
    }
    drop(transaction);
}

#[test]
fn dispose_without_commit_does_not_treat_as_success() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));

    let partial;
    {
        let transaction = factory
            .begin(
                &out.to_string_lossy(),
                "plan-1",
                uuid::Uuid::new_v4(),
                "clip01.mp4",
            )
            .unwrap();
        partial = transaction.partial_path().to_string();
        fs::write(&partial, "partial").unwrap();
    } // commit せず drop → abort 扱い。

    assert!(!Path::new(&partial).exists());
    assert!(!out.join("clip01.mp4").exists());
}

#[test]
fn find_residual_reports_only_journaled_partial_files() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));

    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), "partial").unwrap();

    // アプリが作っていない同名パターンのファイルは対象外。
    let manual = out.join(".manual.deadbeef.cliptrim-partial.mp4");
    fs::write(&manual, "manual").unwrap();

    let residuals = journal.find_residual(&out.to_string_lossy());
    assert_eq!(1, residuals.len());
    assert_eq!(transaction.partial_path(), residuals[0]);

    transaction.abort().unwrap();
    assert!(journal.find_residual(&out.to_string_lossy()).is_empty());
}

#[test]
fn find_residual_removes_entry_when_file_identity_does_not_match() {
    let root = TempRoot::new("tx");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));

    let transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip01.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), "partial").unwrap();

    // 記録後に実体が差し替わった想定: ファイルを消して同名を新規作成する。
    fs::remove_file(transaction.partial_path()).unwrap();
    fs::write(transaction.partial_path(), "replaced").unwrap();

    assert!(journal.find_residual(&out.to_string_lossy()).is_empty());
    assert!(journal.load().is_empty());
    drop(transaction);
}

// ---------- ExportJournalSafetyTests ----------

#[test]
fn add_when_journal_missing_creates_record() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let (entry, _) = entry_for_new_partial(&out);

    journal.add(entry).unwrap();

    assert!(journal.journal_path().exists());
    assert_eq!(1, journal.load().len());
    assert!(journal.last_error().is_none());
}

#[test]
fn add_when_mutex_held_elsewhere_throws_and_keeps_existing_records() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let (first, _) = entry_for_new_partial(&out);
    journal.add(first).unwrap();
    let before = fs::read_to_string(journal.journal_path()).unwrap();

    let holder = hold_mutex(journal.journal_path());
    {
        let blocked = ExportJournal::new(paths.clone(), Some(200)).unwrap();
        let (second, _) = entry_for_new_partial(&out);

        let err = blocked.add(second).unwrap_err();

        assert_eq!(ExportJournalUnavailableReason::MutexTimeout, err.reason);
        assert_eq!(journal.journal_path().to_string_lossy(), err.journal_path);
        assert_eq!(before, fs::read_to_string(journal.journal_path()).unwrap());
        assert_eq!(1, blocked.load().len());
    }
    release_mutex(holder);

    // ロックが解けたら更新できる。
    let recovered = ExportJournal::new(paths.clone(), Some(200)).unwrap();
    let (third, _) = entry_for_new_partial(&out);
    recovered.add(third).unwrap();
    assert_eq!(2, recovered.load().len());
}

#[test]
fn add_when_journal_corrupt_throws_and_does_not_overwrite() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let broken = "{ not json";
    fs::write(journal.journal_path(), broken).unwrap();

    let (entry, _) = entry_for_new_partial(&out);
    let err = journal.add(entry).unwrap_err();

    assert_eq!(ExportJournalUnavailableReason::Corrupt, err.reason);
    assert_eq!(broken, fs::read_to_string(journal.journal_path()).unwrap());
}

#[test]
fn add_when_journal_entry_is_incomplete_treats_as_corrupt() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let original = "[{\"PartialPath\":\"\",\"OutputDirectory\":\"C:\\\\tmp\"}]";
    fs::write(journal.journal_path(), original).unwrap();

    let (entry, _) = entry_for_new_partial(&out);
    let err = journal.add(entry).unwrap_err();

    assert_eq!(ExportJournalUnavailableReason::Corrupt, err.reason);
    assert_eq!(
        original,
        fs::read_to_string(journal.journal_path()).unwrap()
    );
}

#[test]
fn add_when_journal_unreadable_throws_read_failed_and_does_not_overwrite() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let (entry, _) = entry_for_new_partial(&out);
    journal.add(entry).unwrap();
    let before = fs::read_to_string(journal.journal_path()).unwrap();

    {
        let _exclusive = open_exclusive_existing(journal.journal_path());
        let blocked = ExportJournal::new(paths.clone(), Some(200)).unwrap();
        let (second, _) = entry_for_new_partial(&out);

        let err = blocked.add(second).unwrap_err();

        assert_eq!(ExportJournalUnavailableReason::ReadFailed, err.reason);
    }

    assert_eq!(before, fs::read_to_string(journal.journal_path()).unwrap());
    assert_eq!(1, journal.load().len());
}

#[test]
fn remove_when_mutex_held_elsewhere_does_not_throw_or_modify() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let (entry, partial_path) = entry_for_new_partial(&out);
    journal.add(entry).unwrap();
    let before = fs::read_to_string(journal.journal_path()).unwrap();

    let holder = hold_mutex(journal.journal_path());
    {
        let blocked = ExportJournal::new(paths.clone(), Some(200)).unwrap();
        blocked.remove(&partial_path).unwrap();

        assert_eq!(before, fs::read_to_string(journal.journal_path()).unwrap());
        assert_eq!(1, blocked.load().len());
        assert!(blocked.last_error().is_some());
    }
    release_mutex(holder);

    // ロックが解けたら消せる。
    ExportJournal::new(paths.clone(), None)
        .unwrap()
        .remove(&partial_path)
        .unwrap();
    assert!(
        ExportJournal::new(paths.clone(), None)
            .unwrap()
            .load()
            .is_empty()
    );
}

#[test]
fn remove_when_journal_corrupt_does_not_throw_or_overwrite() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let broken = "[{\"PartialPath\":";
    fs::write(journal.journal_path(), broken).unwrap();

    journal
        .remove(&out.join("whatever.cliptrim-partial.mp4").to_string_lossy())
        .unwrap();

    assert_eq!(broken, fs::read_to_string(journal.journal_path()).unwrap());
    assert!(journal.last_error().is_some());
}

#[test]
fn find_residual_when_mutex_held_elsewhere_reports_but_does_not_write_back() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let (entry, partial_path) = entry_for_new_partial(&out);
    journal.add(entry).unwrap();
    journal.add(stale_entry(&out)).unwrap();
    let before = fs::read_to_string(journal.journal_path()).unwrap();
    assert_eq!(2, journal.load().len());

    let holder = hold_mutex(journal.journal_path());
    {
        let blocked = ExportJournal::new(paths.clone(), Some(200)).unwrap();
        let residuals = blocked.find_residual(&out.to_string_lossy());

        assert_eq!(1, residuals.len());
        assert_eq!(partial_path, residuals[0]);
        assert_eq!(before, fs::read_to_string(journal.journal_path()).unwrap());
        assert!(blocked.last_error().is_some());
    }
    release_mutex(holder);

    // ロックが解けたら走査時に片付く。
    let recovered = ExportJournal::new(paths.clone(), None).unwrap();
    assert_eq!(1, recovered.find_residual(&out.to_string_lossy()).len());
    assert_eq!(1, recovered.load().len());
}

#[test]
fn find_residual_when_journal_corrupt_returns_empty_and_does_not_overwrite() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let broken = "{ broken";
    fs::write(journal.journal_path(), broken).unwrap();

    let residuals = journal.find_residual(&out.to_string_lossy());

    assert!(residuals.is_empty());
    assert_eq!(broken, fs::read_to_string(journal.journal_path()).unwrap());
    assert!(journal.last_error().is_some());
}

#[test]
fn prune_when_mutex_held_elsewhere_returns_zero_and_keeps_records() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let (entry, _) = entry_for_new_partial(&out);
    journal.add(entry).unwrap();
    journal.add(stale_entry(&out)).unwrap();
    let before = fs::read_to_string(journal.journal_path()).unwrap();

    let holder = hold_mutex(journal.journal_path());
    {
        let blocked = ExportJournal::new(paths.clone(), Some(200)).unwrap();
        assert_eq!(0, blocked.prune(3_600_000));
        assert_eq!(before, fs::read_to_string(journal.journal_path()).unwrap());
        assert!(blocked.last_error().is_some());
    }
    release_mutex(holder);

    // ロックが解けたら、存在しない partial の記録だけが落ちる。
    assert_eq!(
        1,
        ExportJournal::new(paths.clone(), None)
            .unwrap()
            .prune(3_600_000)
    );
    assert_eq!(
        1,
        ExportJournal::new(paths.clone(), None)
            .unwrap()
            .load()
            .len()
    );
}

#[test]
fn try_load_reports_error_for_corrupt_journal_while_load_stays_empty() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    fs::write(journal.journal_path(), "{ broken").unwrap();

    assert!(journal.load().is_empty());

    let (tolerant, error) = journal.try_load();
    assert!(tolerant.is_empty());
    let error = error.unwrap();
    assert!(error.contains("JsonException"), "error: {error}");
}

#[test]
fn begin_when_journal_corrupt_fails_before_leaving_partial_or_lease() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let broken = "{ broken";
    fs::write(journal.journal_path(), broken).unwrap();
    let out = output_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));

    let err = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
        .err()
        .expect("journal が壊れているのに begin が成功しました");

    assert!(!err.to_string().is_empty());
    assert!(fs::read_dir(&out).unwrap().all(|e| {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        !name.contains("cliptrim-partial") && !name.starts_with(".cliptrim-active-")
    }));
    assert_eq!(
        broken,
        fs::read_to_string(paths.journal_file_path()).unwrap()
    );
}

#[test]
fn abort_when_mutex_held_elsewhere_still_deletes_partial_and_releases_lease() {
    let root = TempRoot::new("journal");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let out = output_dir(&root);
    let mut transaction = ExportTransactionFactory::new(Some(journal.clone()))
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), "partial").unwrap();

    let holder = hold_mutex(journal.journal_path());
    {
        transaction.abort().unwrap();

        assert!(!Path::new(transaction.partial_path()).exists());
        assert!(fs::read_dir(&out).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".cliptrim-active-")
        }));
        // 記録は消せていない（best-effort）。既存の記録は壊さない。
        assert_eq!(
            1,
            ExportJournal::new(paths.clone(), None)
                .unwrap()
                .load()
                .len()
        );
        assert!(journal.last_error().is_some());
    }
    release_mutex(holder);
}

// ---------- FailureRecoveryTests ----------

/// N バイト書いた後・または Flush で容量不足を起こすラッパー（ERROR_DISK_FULL = 0x70）。
struct DiskFullWrite {
    inner: Box<dyn TempWrite>,
    remaining: i64,
    fail_on_flush: bool,
}

fn disk_full() -> io::Error {
    io::Error::from_raw_os_error(0x70)
}

impl Write for DiskFullWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let writable = (buf.len() as i64).min(self.remaining.max(0)) as usize;
        if writable > 0 {
            self.inner.write_all(&buf[..writable])?;
            self.remaining -= writable as i64;
        }
        if self.remaining <= 0 {
            return Err(disk_full());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.fail_on_flush {
            return Err(disk_full());
        }
        self.inner.flush()
    }
}

impl TempWrite for DiskFullWrite {
    fn sync_disk(&mut self) -> io::Result<()> {
        if self.fail_on_flush {
            return Err(disk_full());
        }
        self.inner.sync_disk()
    }
}

/// 注入ファクトリはプロセス全体の静的なので、注入中の試験同士は直列化する
/// （C# では xunit が同一テストクラスを直列実行することに相当）。
static INJECTION_LOCK: Mutex<()> = Mutex::new(());

/// 注入中。Drop でファクトリを実ファイルシステムへ戻し、次の試験を解放する。
struct InjectionGuard<'a> {
    _lock: std::sync::MutexGuard<'a, ()>,
}

impl Drop for InjectionGuard<'_> {
    fn drop(&mut self) {
        atomic_json::set_temp_stream_factory(None);
    }
}

/// 注入をこの試験のルート配下だけに限定する。返すガードが生きている間だけ有効。
fn inject_disk_full(
    root: &TempRoot,
    allowance: i64,
    fail_on_flush: bool,
) -> InjectionGuard<'static> {
    // 失敗した試験がガードを持ったままパニックしても、後続の試験を止めない。
    let lock = INJECTION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = root.0.clone();
    atomic_json::set_temp_stream_factory(Some(Arc::new(move |temp_path: &Path| {
        let base = atomic_json::open_exclusive_write(temp_path)
            .map(|f| Box::new(f) as Box<dyn TempWrite>)?;
        if !temp_path.starts_with(&root) {
            return Ok(base);
        }
        Ok(Box::new(atomic_json::FlushOnlyWrite(DiskFullWrite {
            inner: base,
            remaining: allowance,
            fail_on_flush,
        })) as Box<dyn TempWrite>)
    })));
    InjectionGuard { _lock: lock }
}

#[test]
fn 書き込み途中の容量不足では既存ファイルを壊さず一時ファイルも残さない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let path = paths.sessions_directory().join("state.json");
    atomic_json::write(&path, &serde_json::json!({"count": 1})).unwrap();

    let _injection = inject_disk_full(&root, 4, false);
    let result = atomic_json::write(&path, &serde_json::json!({"count": 999999}));

    assert!(result.is_err());
    let value: Option<serde_json::Value> = atomic_json::read(&path).unwrap();
    assert_eq!(1, value.unwrap()["count"]);
    assert_eq!(0, temp_file_count(paths.sessions_directory()));
}

#[test]
fn フラッシュ時の容量不足でも既存ファイルを壊さない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let path = paths.sessions_directory().join("state.json");
    atomic_json::write(&path, &serde_json::json!({"count": 1})).unwrap();

    let _injection = inject_disk_full(&root, i64::MAX, true);
    let result = atomic_json::write(&path, &serde_json::json!({"count": 2}));

    assert!(result.is_err());
    let value: Option<serde_json::Value> = atomic_json::read(&path).unwrap();
    assert_eq!(1, value.unwrap()["count"]);
    assert_eq!(0, temp_file_count(paths.sessions_directory()));
}

#[test]
fn 容量不足で新規ファイルは作らない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let path = paths.sessions_directory().join("new.json");
    let _injection = inject_disk_full(&root, 0, false);

    let result = atomic_json::write(&path, &serde_json::json!({"a": 1}));

    assert!(result.is_err());
    assert!(!path.exists());
    assert_eq!(0, temp_file_count(paths.sessions_directory()));
}

#[test]
fn セッション保存の容量不足は失敗として返り次回は保存できる() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root.join("src.mp4").to_string_lossy().into_owned();
    let state = session_state(&source, 100);

    {
        let _injection = inject_disk_full(&root, 8, false);
        assert!(store.save_now(&state).is_err());
        assert!(store.try_load(&source).is_none());
        assert_eq!(0, temp_file_count(paths.sessions_directory()));
    }

    // 復帰後（注入解除）の保存は普通に動く。
    store.save_now(&state).unwrap();
    assert_eq!(
        state.playhead_pts,
        store.try_load(&source).unwrap().playhead_pts
    );
}

#[test]
fn レシート保存の容量不足は失敗として返り既存の記録を壊さない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths.clone()).unwrap();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("clip.mp4").to_string_lossy(),
        DateTimeOffset::utc_now(),
    );
    store.save(&receipt).unwrap();

    let mut changed = receipt.clone();
    changed.edit_revision = 2;
    let result = {
        let _injection = inject_disk_full(&root, 4, false);
        store.save(&changed)
    };

    assert!(result.is_err());
    let loaded = store.try_load(&receipt.plan_id, receipt.range_id).unwrap();
    assert_eq!(1, loaded.edit_revision);
    assert_eq!(0, temp_file_count(paths.receipts_directory()));
}

#[test]
fn 学習例保存の容量不足は既存の学習例を壊さない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = LearningExampleStore::new(paths.clone()).unwrap();
    let key = sha('a');
    store
        .save(&learning_example(&key, vec![LearningRange::new(0, 100)]))
        .unwrap();

    let result = {
        let _injection = inject_disk_full(&root, 4, false);
        store.save(&learning_example(&key, vec![LearningRange::new(0, 200)]))
    };

    assert!(result.is_err());
    let loaded = store.try_load(&key).unwrap();
    assert_eq!(100, loaded.kept_ranges[0].end_pts);
    assert_eq!(0, temp_file_count(paths.examples_directory()));
}

#[test]
fn 特徴量本体の容量不足は学習例が完成した状態を作らない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = FeatureStore::new(paths.clone()).unwrap();
    let key = sha('b');

    let result = {
        let _injection = inject_disk_full(&root, 8, false);
        store.save(&key, &signals())
    };

    assert!(result.is_err());
    assert!(!store.exists(&key));
    assert!(store.try_load(&key).is_none());
    assert_eq!(0, temp_file_count(paths.features_directory()));
}

#[test]
fn partial作成の容量不足はジャーナルも残骸も残さない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let out = output_dir(&root);

    let result = {
        let _injection = inject_disk_full(&root, i64::MAX, true);
        factory.begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
    };

    assert!(result.is_err());
    assert!(journal.load().is_empty());
    assert_eq!(0, fs::read_dir(&out).unwrap().count());
}

#[test]
fn 置換前に落ちた一時ファイルは読み込みを妨げず次の保存も動く() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let session_path = paths.sessions_directory().join("deadbeef.json");
    atomic_json::write(&session_path, &serde_json::json!({"count": 1})).unwrap();
    fs::write(
        format!("{}.tmp-orphaned", session_path.to_string_lossy()),
        "{ \"count\": 999",
    )
    .unwrap();

    let store = SessionStore::new(paths.clone()).unwrap();
    store
        .save_now(&session_state(&root.join("src.mp4").to_string_lossy(), 100))
        .unwrap();

    let recent = store.load_recent(10);
    assert_eq!(1, recent.len());
    let dict: Option<serde_json::Value> = atomic_json::read(&session_path).unwrap();
    assert_eq!(1, dict.unwrap()["count"]);
}

#[test]
fn 各領域の一時ファイル残骸は一覧に出ない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    store
        .save_now(&session_state(&root.join("src.mp4").to_string_lossy(), 100))
        .unwrap();

    fs::write(paths.sessions_directory().join("x.json.tmp-aaa"), "{").unwrap();
    fs::write(paths.receipts_directory().join("x.json.tmp-bbb"), "{").unwrap();
    fs::write(paths.examples_directory().join("x.json.tmp-ccc"), "{").unwrap();

    assert_eq!(1, store.load_recent(10).len());
    assert!(
        OutputReceiptStore::new(paths.clone())
            .unwrap()
            .load_all()
            .is_empty()
    );
    assert!(
        LearningExampleStore::new(paths.clone())
            .unwrap()
            .load_all()
            .is_empty()
    );
}

#[test]
fn 破損したレシートは無いものとして扱う() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths.clone()).unwrap();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("clip.mp4").to_string_lossy(),
        DateTimeOffset::utc_now(),
    );
    store.save(&receipt).unwrap();

    let path = fs::read_dir(paths.receipts_directory())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&path, "{ broken").unwrap();

    // 例外ではなく None。削除判定側は「記録不足」で拒否する（fail-closed）。ファイルは消さない。
    assert!(store.try_load(&receipt.plan_id, receipt.range_id).is_none());
    assert!(store.load_all().is_empty());
    assert!(path.exists());
}

#[test]
fn 破損した除外設定は空として扱い次の書き込みで復旧する() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = LearningExampleStore::new(paths.clone()).unwrap();
    fs::write(
        paths.learning_directory().join("exclusions.json"),
        "{ corrupt",
    )
    .unwrap();

    assert!(!store.is_source_excluded("key-1"));
    store.set_source_excluded("key-1", true);
    assert!(store.is_source_excluded("key-1"));
}

#[test]
fn 切断で消えたセッション領域は次の保存で作り直される() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root.join("src.mp4").to_string_lossy().into_owned();
    store.save_now(&session_state(&source, 100)).unwrap();

    fs::remove_dir_all(paths.sessions_directory()).unwrap();
    assert!(store.try_load(&source).is_none());
    assert!(store.load_recent(10).is_empty());

    store.save_now(&session_state(&source, 1234)).unwrap();
    assert_eq!(1234, store.try_load(&source).unwrap().playhead_pts);
}

#[test]
fn 学習領域が消えても一覧は空を返し次の保存で作り直される() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = LearningExampleStore::new(paths.clone()).unwrap();
    let key = sha('a');
    store
        .save(&learning_example(
            &key,
            vec![LearningRange::new(144_000, 320_000)],
        ))
        .unwrap();
    fs::remove_dir_all(paths.examples_directory()).unwrap();

    assert!(store.load_all().is_empty());
    assert!(store.try_load(&key).is_none());

    store
        .save(&learning_example(
            &key,
            vec![LearningRange::new(144_000, 320_000)],
        ))
        .unwrap();
    assert!(store.try_load(&key).is_some());
}

#[test]
fn 出力先がファイルになっていると保存開始は失敗し残骸を残さない() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let blocked = root.join("blocked-out");
    fs::write(&blocked, "not a directory").unwrap();

    assert!(
        factory
            .begin(
                &blocked.to_string_lossy(),
                "plan-1",
                uuid::Uuid::new_v4(),
                "clip.mp4"
            )
            .is_err()
    );
    assert!(journal.load().is_empty());
}

#[test]
fn 保存途中で書き込み先が消えてもcommitは失敗し中止で後始末できる() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let journal = make_journal(&paths);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let out = output_dir(&root);
    let mut transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan-1",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), [1u8, 2, 3, 4]).unwrap();

    // 切断相当: commit 前に書いていた partial ごと消える。
    fs::remove_file(transaction.partial_path()).unwrap();

    assert!(transaction.commit(None).is_err());
    transaction.abort().unwrap();
    assert!(journal.load().is_empty());
    assert!(
        fs::read_dir(&out)
            .unwrap()
            .all(|e| { !e.unwrap().file_name().to_string_lossy().ends_with(".mp4") })
    );
}

/// 全角・空白・絵文字を含む MAX_PATH 超のディレクトリを作る。
/// Rust の std fs は verbatim（`\\?\`）でないと 260 文字超を開けないので
/// ルートを verbatim にしてから深掘りする（.NET は longPathAware で透過的）。
fn create_deep_directory(root: &TempRoot) -> PathBuf {
    let verbatim = PathBuf::from(format!(r"\\?\{}", root.0.display()));
    let mut deep = verbatim.join("深いフォルダー");
    let mut index = 0;
    // UTF-8 バイト数ではなく UTF-16 コードユニットで 260 を超えることを確認する。
    while deep.to_string_lossy().encode_utf16().count() < 300 {
        let segment = match index % 3 {
            0 => format!("フォルダー０１ 空白 🎬{index}"),
            1 => format!("長い名前の録画置き場{index}"),
            _ => format!("全角１２３ 半角abc{index}"),
        };
        deep = deep.join(segment);
        index += 1;
    }
    fs::create_dir_all(&deep).unwrap();
    assert!(
        deep.to_string_lossy().encode_utf16().count() > 260,
        "深いパスが作れていない"
    );
    deep
}

#[test]
fn 長い日本語パスでも原子的な保存と読み込みができる() {
    let root = TempRoot::new("failure");
    let deep = create_deep_directory(&root);
    let path = deep.join("保存データ 🎞️.json");

    atomic_json::write(&path, &serde_json::json!({"名前": "値"})).unwrap();
    let loaded: Option<serde_json::Value> = atomic_json::read(&path).unwrap();
    assert_eq!("値", loaded.unwrap()["名前"]);
    assert_eq!(0, temp_file_count(&deep));
}

#[test]
fn 長い日本語パスの領域でもセッションとレシートが往復する() {
    let root = TempRoot::new("failure");
    let deep = create_deep_directory(&root);
    let paths = ClipTrimPaths::from_root(deep.join("アプリのデータ 🎬"));
    paths.ensure_directories().unwrap();

    let sessions = SessionStore::new(paths.clone()).unwrap();
    let source = deep
        .join("録画 ２０２６年１１月 🎬.mp4")
        .to_string_lossy()
        .into_owned();
    sessions.save_now(&session_state(&source, 777)).unwrap();
    assert_eq!(777, sessions.try_load(&source).unwrap().playhead_pts);

    let receipts = OutputReceiptStore::new(paths.clone()).unwrap();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &deep
            .join("録画 ２０２６年１１月 🎬_clip01.mp4")
            .to_string_lossy(),
        DateTimeOffset::utc_now(),
    );
    receipts.save(&receipt).unwrap();
    let loaded = receipts
        .try_load(&receipt.plan_id, receipt.range_id)
        .unwrap();
    assert_eq!(receipt.output_path, loaded.output_path);
}

#[test]
fn 長い日本語パスの領域でも学習データが往復する() {
    let root = TempRoot::new("failure");
    let deep = create_deep_directory(&root);
    let paths = ClipTrimPaths::from_root(deep.join("学習データ 📼"));
    paths.ensure_directories().unwrap();

    let key = sha('c');
    let examples = LearningExampleStore::new(paths.clone()).unwrap();
    examples
        .save(&learning_example(
            &key,
            vec![LearningRange::new(144_000, 320_000)],
        ))
        .unwrap();
    assert!(examples.try_load(&key).is_some());
    assert_eq!(1, examples.load_all().len());

    examples.set_source_excluded("key-深い", true);
    assert!(examples.is_source_excluded("key-深い"));

    let features = FeatureStore::new(paths.clone()).unwrap();
    features.save(&key, &signals()).unwrap();
    assert!(features.exists(&key));
    assert!(features.try_load(&key).is_some());
}

#[test]
fn 長い日本語パスの出力先でもpartialから正式名へ保存できる() {
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let deep = create_deep_directory(&root);
    let journal = make_journal(&paths);
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let desired = "録画 🎬_clip01.mp4";

    let mut transaction = factory
        .begin(
            &deep.to_string_lossy(),
            "plan-長い",
            uuid::Uuid::new_v4(),
            desired,
        )
        .unwrap();
    fs::write(transaction.partial_path(), [1u8, 2, 3, 4]).unwrap();
    let committed = transaction.commit(None).unwrap();

    assert_eq!(desired, committed.file_name);
    assert!(Path::new(&committed.path).exists());
    assert!(
        committed.path.len() > 260,
        "commit 先が MAX_PATH 超えであること: {}",
        committed.path.len()
    );
    assert!(!Path::new(transaction.partial_path()).exists());
    assert!(journal.load().is_empty());
}

#[test]
fn receipt_保存で強検証レベルが往復する() {
    // SaveAndLoad_PreservesFieldsAndStringEncodesSize（ExportAndStorageTests 側）。
    let root = TempRoot::new("failure");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths.clone()).unwrap();
    let plan_id = guid_d();
    let range_id = uuid::Uuid::new_v4();
    let mut receipt = receipt_for(
        range_id,
        &root.join("clip.mp4").to_string_lossy(),
        DateTimeOffset::utc_now(),
    );
    receipt.plan_id = plan_id.clone();
    receipt.size = 153_920_473;
    receipt.edit_revision = 7;
    receipt.verified_level = VerificationLevel::Strong;

    store.save(&receipt).unwrap();
    let loaded = store.try_load(&plan_id, range_id).unwrap();
    assert_eq!(receipt.output_path, loaded.output_path);
    assert_eq!(153_920_473, loaded.size);
    assert_eq!(VerificationLevel::Strong, loaded.verified_level);
    assert_eq!(7, loaded.edit_revision);

    let file = fs::read_dir(paths.receipts_directory())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .unwrap();
    let json = fs::read_to_string(file).unwrap();
    assert!(json.contains("\"Size\": \"153920473\""), "json: {json}");
    assert!(
        json.contains("\"VerifiedLevel\": \"Strong\""),
        "json: {json}"
    );
}
