//! `StorageInspectorTests`・`ResidualOutputScannerTests`・`SourceFileLeaseTests`・
//! `LogRotationTests`・`AsyncLogWriterTests` の Rust 移植。

mod common;

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::inspector::StorageInspector;
use cliptrim_storage::journal::ExportJournal;
use cliptrim_storage::lease::{SourceFileLease, SourceFileLeaseManager, SourceLeaseFailure};
use cliptrim_storage::log_async::{self, AsyncLogWriter};
use cliptrim_storage::log_rotate::{self, RotatingLogWriter};
use cliptrim_storage::scanner::ResidualOutputScanner;
use cliptrim_storage::session::SessionStore;
use cliptrim_storage::transaction::ExportTransactionFactory;
use cliptrim_storage::win32;
use common::{TempRoot, app_paths, session_state};

fn journal(paths: &cliptrim_storage::paths::ClipTrimPaths) -> Arc<ExportJournal> {
    Arc::new(ExportJournal::new(paths.clone(), None).unwrap())
}

fn out_dir(root: &TempRoot) -> PathBuf {
    let dir = root.join("out");
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ---------- StorageInspectorTests ----------

#[test]
fn get_default_output_directory_is_clips_next_to_source() {
    let root = TempRoot::new("inspect");
    let inspector = StorageInspector::new(None);
    let source = root.join("録画 2026-11-07 15-13-25.mp4");
    assert_eq!(
        root.join("Clips").to_string_lossy(),
        inspector
            .get_default_output_directory(&source.to_string_lossy())
            .unwrap()
    );
}

#[test]
fn inspect_reports_free_space_and_writability() {
    let root = TempRoot::new("inspect");
    let inspector = StorageInspector::new(None);
    let directory = out_dir(&root);
    let status = inspector
        .inspect(&directory.to_string_lossy(), 1024)
        .unwrap();
    assert!(status.free_bytes > 0);
    assert!(status.can_write);
    assert!(status.problem.is_none());
    assert!(status.has_enough_space());
    assert!(status.is_usable());
}

#[test]
fn inspect_uses_existing_ancestor_for_missing_directory() {
    let root = TempRoot::new("inspect");
    let inspector = StorageInspector::new(None);
    let directory = root.join("new").join("nested");
    let status = inspector
        .inspect(&directory.to_string_lossy(), 1024)
        .unwrap();
    assert!(status.can_write);
    assert!(status.free_bytes > 0);
    assert!(!directory.exists());
}

#[test]
fn find_residual_partial_files_returns_journaled_files_only() {
    let root = TempRoot::new("inspect");
    let paths = app_paths(&root);
    let journal = journal(&paths);
    let inspector = StorageInspector::new(Some(journal.clone()));
    let directory = out_dir(&root);
    let factory = ExportTransactionFactory::new(Some(journal));
    let mut transaction = factory
        .begin(
            &directory.to_string_lossy(),
            "plan",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), "partial").unwrap();

    let residuals = inspector.find_residual_partial_files(&directory.to_string_lossy());
    assert_eq!(1, residuals.len());
    assert_eq!(transaction.partial_path(), residuals[0]);

    transaction.abort().unwrap();
    assert!(
        inspector
            .find_residual_partial_files(&directory.to_string_lossy())
            .is_empty()
    );
}

#[test]
fn file_identity_distinguishes_files_and_matches_same_file() {
    let root = TempRoot::new("inspect");
    let first = root.join("a.bin");
    let second = root.join("b.bin");
    fs::write(&first, "a").unwrap();
    fs::write(&second, "b").unwrap();

    let first_identity = win32::read_file_identity(&first).unwrap();
    let first_again = win32::read_file_identity(&first).unwrap();
    let second_identity = win32::read_file_identity(&second).unwrap();

    assert_eq!(first_identity.volume_serial, first_again.volume_serial);
    assert_eq!(first_identity.file_id, first_again.file_id);
    assert_eq!(first_identity.size, first_again.size);
    assert_ne!(first_identity.file_id, second_identity.file_id);
}

// ---------- ResidualOutputScannerTests ----------

fn make_scanner(root: &TempRoot) -> (ResidualOutputScanner, Arc<ExportJournal>, Arc<SessionStore>) {
    let paths = app_paths(root);
    let journal = journal(&paths);
    let inspector = StorageInspector::new(Some(journal.clone()));
    let sessions = Arc::new(SessionStore::new(paths).unwrap());
    (
        ResidualOutputScanner::new(journal.clone(), Some(inspector), Some(sessions.clone())),
        journal,
        sessions,
    )
}

fn create_partial(out: &Path, journal: &Arc<ExportJournal>, bytes: usize) -> String {
    let factory = ExportTransactionFactory::new(Some(journal.clone()));
    let transaction = factory
        .begin(
            &out.to_string_lossy(),
            "plan",
            uuid::Uuid::new_v4(),
            "clip.mp4",
        )
        .unwrap();
    fs::write(transaction.partial_path(), vec![0u8; bytes]).unwrap();
    std::mem::forget(transaction); // 残骸として残す（Dispose しない）。
    transaction_path(out)
}

fn transaction_path(out: &Path) -> String {
    fs::read_dir(out)
        .unwrap()
        .map(|e| e.unwrap().path().to_string_lossy().into_owned())
        .find(|p| p.contains("cliptrim-partial"))
        .unwrap()
}

#[test]
fn scan_finds_journaled_partial_and_reports_size() {
    let root = TempRoot::new("residual");
    let (scanner, journal, _sessions) = make_scanner(&root);
    let out = out_dir(&root);
    let partial = create_partial(&out, &journal, 64);

    let scan = scanner.scan();

    assert_eq!(1, scan.files.len());
    let file = &scan.files[0];
    assert_eq!(partial, file.path);
    assert_eq!(64, file.size);
    assert!(scan.has_residuals());
    assert!(scan.scanned_directories.iter().any(|d| d.contains("out")));
    assert!(
        scan.summary().contains("未完成出力"),
        "summary: {}",
        scan.summary()
    );
}

#[test]
fn scan_empty_when_no_residuals() {
    let root = TempRoot::new("residual");
    let (scanner, _journal, _sessions) = make_scanner(&root);
    let scan = scanner.scan();
    assert!(!scan.has_residuals());
    assert_eq!(0, scan.total_bytes());
    assert_eq!("前回の未完成出力はありません", scan.summary());
}

#[test]
fn scan_ignores_unjournaled_files_but_scans_session_output_directory() {
    let root = TempRoot::new("residual");
    let paths = app_paths(&root);
    let journal = journal(&paths);
    let inspector = StorageInspector::new(Some(journal.clone()));
    let sessions = Arc::new(SessionStore::new(paths).unwrap());
    let scanner =
        ResidualOutputScanner::new(journal.clone(), Some(inspector), Some(sessions.clone()));

    let source = root.join("rec").join("Replay 2026-11-07.mp4");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "rec").unwrap();
    let output_directory = source.parent().unwrap().join("Clips");
    fs::create_dir_all(&output_directory).unwrap();

    // アプリが作っていない似た名前のファイル（journal に記録が無い）。
    let orphan = output_directory.join("clip.cliptrim-partial.mp4");
    fs::write(&orphan, "not ours").unwrap();

    sessions
        .save_now(&session_state(&source.to_string_lossy(), 0))
        .unwrap();

    let scan = scanner.scan();

    assert!(
        scan.scanned_directories
            .iter()
            .any(|d| d.ends_with("Clips"))
    );
    assert!(!scan.has_residuals());
    assert!(scan.files.is_empty());

    let cleanup = scanner.delete_approved(&[orphan.to_string_lossy().into_owned()]);
    assert_eq!(0, cleanup.deleted);
    assert_eq!(1, cleanup.failed.len());
    assert!(orphan.exists());
}

#[test]
fn delete_approved_removes_only_journal_verified_files() {
    let root = TempRoot::new("residual");
    let paths = app_paths(&root);
    let journal = journal(&paths);
    let scanner = ResidualOutputScanner::new(journal.clone(), None, None);
    let out = out_dir(&root);
    let partial = create_partial(&out, &journal, 128);
    let orphan = out.join("manual.cliptrim-partial.mp4");
    fs::write(&orphan, "manual").unwrap();

    let scan = scanner.scan();
    let mut approved: Vec<String> = scan.files.iter().map(|f| f.path.clone()).collect();
    approved.push(orphan.to_string_lossy().into_owned());
    let cleanup = scanner.delete_approved(&approved);

    assert_eq!(1, cleanup.deleted);
    assert_eq!(128, cleanup.freed_bytes);
    assert_eq!(1, cleanup.failed.len());
    assert!(!Path::new(&partial).exists());
    assert!(orphan.exists());
    assert!(journal.load().is_empty());
}

#[test]
fn delete_approved_does_not_delete_file_replaced_after_scan() {
    let root = TempRoot::new("residual");
    let paths = app_paths(&root);
    let journal_arc = journal(&paths);
    let scanner = ResidualOutputScanner::new(journal_arc, None, None);
    let out = out_dir(&root);
    let partial = {
        let factory = ExportTransactionFactory::new(Some(journal(&paths)));
        let transaction = factory
            .begin(
                &out.to_string_lossy(),
                "plan",
                uuid::Uuid::new_v4(),
                "clip.mp4",
            )
            .unwrap();
        fs::write(transaction.partial_path(), [0u8; 16]).unwrap();
        let p = transaction.partial_path().to_string();
        std::mem::forget(transaction);
        p
    };
    let scan = scanner.scan();
    assert_eq!(1, scan.files.len());

    // 走査後にアプリ外で差し替えられた（実体 ID が変わる）。
    fs::remove_file(&partial).unwrap();
    fs::write(&partial, "replaced").unwrap();

    let cleanup = scanner.delete_approved(std::slice::from_ref(&partial));

    assert_eq!(0, cleanup.deleted);
    assert_eq!(1, cleanup.failed.len());
    assert!(Path::new(&partial).exists());
}

// ---------- SourceFileLeaseTests ----------

fn lease_source(root: &TempRoot) -> String {
    let path = root.join("Replay 2026-11-07 15-13-25.mp4");
    fs::write(&path, [0u8; 4096]).unwrap();
    path.to_string_lossy().into_owned()
}

/// C# `AssertBlocked`: 共有違反で失敗するはずの操作。
fn assert_blocked(result: std::io::Result<()>, what: &str) {
    assert!(result.is_err(), "{what} は共有違反で失敗するはず");
}

fn try_write_exclusive(path: &str, share: u32) -> std::io::Result<()> {
    OpenOptions::new()
        .write(true)
        .share_mode(share)
        .open(path)
        .map(|_| ())
}

#[test]
fn acquire_holds_read_only_handle_and_reports_identity() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    let result = SourceFileLease::try_acquire(&path);
    let lease = result.lease.as_ref().unwrap();

    assert!(lease.is_held());
    assert_eq!(
        cliptrim_storage::pathutil::full_path_string(&path),
        lease.path()
    );
    assert!(lease.identity().is_some());
    assert_eq!(4096, lease.identity().unwrap().size);
    assert!(SourceFileLease::is_held_by_this_process(&path));
}

#[test]
fn lease_blocks_external_write_and_delete() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    let result = SourceFileLease::try_acquire(&path);
    assert!(result.lease.is_some());

    assert_blocked(
        OpenOptions::new()
            .append(true)
            .share_mode(0x7)
            .open(&path)
            .map(|_| ()),
        "追記",
    );
    assert_blocked(try_write_exclusive(&path, 0x3), "書き込みオープン");
    assert_blocked(fs::remove_file(&path), "削除");
    assert!(Path::new(&path).exists());
}

#[test]
fn lease_allows_own_reads() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    let result = SourceFileLease::try_acquire(&path);
    assert!(result.lease.is_some());

    // アプリ自身の読み取り（指紋計算・検証）は止められない。
    assert_eq!(4096, fs::read(&path).unwrap().len());
    assert_eq!(64, win32::compute_sha256(Path::new(&path)).unwrap().len());
    assert_eq!(
        4096,
        win32::read_file_identity(Path::new(&path)).unwrap().size
    );
}

#[test]
fn after_dispose_write_and_delete_are_possible() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    let mut result = SourceFileLease::try_acquire(&path);
    let mut lease = result.lease.take().unwrap();
    lease.release();

    assert!(!lease.is_held());
    assert!(OpenOptions::new().append(true).open(&path).is_ok());
    assert!(fs::remove_file(&path).is_ok());
    assert!(!Path::new(&path).exists());
    assert!(!SourceFileLease::is_held_by_this_process(&path));
}

#[test]
fn double_acquire_is_rejected() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    let first = SourceFileLease::try_acquire(&path);
    assert!(first.lease.is_some());

    let second = SourceFileLease::try_acquire(&path);

    assert!(!second.succeeded());
    assert_eq!(SourceLeaseFailure::AlreadyHeld, second.failure);
    assert!(second.message.unwrap().contains("既に"));
}

#[test]
fn acquire_reports_in_use_while_another_handle_writes() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    // 録画中を模す: 書き込みアクセスで開いているハンドルがある。
    let _writer = OpenOptions::new()
        .write(true)
        .share_mode(0x3)
        .open(&path)
        .unwrap();
    let result = SourceFileLease::try_acquire(&path);

    assert!(!result.succeeded());
    assert_eq!(SourceLeaseFailure::InUse, result.failure);
    assert!(result.message.unwrap().contains("書き込み中"));
}

#[test]
fn acquire_reports_not_found_for_missing_file() {
    let root = TempRoot::new("lease");
    let result = SourceFileLease::try_acquire(&root.join("missing.mp4").to_string_lossy());
    assert!(!result.succeeded());
    assert_eq!(SourceLeaseFailure::NotFound, result.failure);
    assert!(result.message.unwrap().contains("見つかりません"));
}

#[test]
fn manager_switch_releases_previous_file_and_failure_leaves_nothing_held() {
    let root = TempRoot::new("lease");
    let path = lease_source(&root);
    let other = root.join("other.mp4");
    fs::write(&other, [0u8; 8]).unwrap();
    let manager = SourceFileLeaseManager::new();

    let first = manager.acquire(&path);
    assert!(first.succeeded());
    assert!(manager.is_held());
    assert_eq!(
        Some(cliptrim_storage::pathutil::full_path_string(&path)),
        manager.current_path()
    );

    // 切り替え: 前のファイルは書けるようになる。
    let second = manager.acquire(&other.to_string_lossy());
    assert!(second.succeeded());
    assert!(fs::write(&path, "released").is_ok());
    assert_eq!(
        Some(cliptrim_storage::pathutil::full_path_string(&other)),
        manager.current_path()
    );

    // 失敗したら保持は残らない。
    let failed = manager.acquire(&root.join("missing.mp4").to_string_lossy());
    assert!(!failed.succeeded());
    assert!(!manager.is_held());
    assert!(fs::write(&other, "released too").is_ok());

    manager.release();
    assert!(!manager.is_held());
}

// ---------- LogRotationTests ----------

#[test]
fn default_limits_match_technical_spec() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs");
    let writer = RotatingLogWriter::with_defaults(&dir.to_string_lossy()).unwrap();
    assert_eq!(20 * 1024 * 1024, writer.max_total_bytes());
    assert_eq!(4, writer.rotated_file_count());
    assert_eq!(writer.max_total_bytes() / 5, writer.max_file_bytes());
    assert_eq!(
        dir.join("desktop.log").to_string_lossy(),
        writer.current_file_path()
    );
    assert_eq!(
        dir.join("desktop.1.log").to_string_lossy(),
        writer.get_rotated_path(1).unwrap()
    );
    assert_eq!(
        dir.join("desktop.4.log").to_string_lossy(),
        writer.get_rotated_path(4).unwrap()
    );
}

#[test]
fn write_rotates_when_file_reaches_per_file_limit() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs");
    let writer = RotatingLogWriter::new(
        &dir.to_string_lossy(),
        log_rotate::DEFAULT_FILE_NAME,
        4 * 1024,
        3,
        log_rotate::DEFAULT_MAX_ENTRY_BYTES,
    )
    .unwrap();
    assert_eq!(1024, writer.max_file_bytes());

    for index in 0..40 {
        writer.write(&format!("line-{index:04} {}", "x".repeat(80)));
    }

    assert!(Path::new(&writer.current_file_path()).exists());
    assert!(Path::new(&writer.get_rotated_path(1).unwrap()).exists());
    let total = writer.get_total_bytes();
    assert!(total >= 1 && total <= writer.max_total_bytes());
    for file in writer.get_log_files() {
        assert!(
            file.size <= writer.max_file_bytes(),
            "{} が上限超過: {}",
            file.path,
            file.size
        );
    }
}

#[test]
fn write_keeps_newest_entries() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs");
    let writer = RotatingLogWriter::new(
        &dir.to_string_lossy(),
        log_rotate::DEFAULT_FILE_NAME,
        2 * 1024,
        1,
        log_rotate::DEFAULT_MAX_ENTRY_BYTES,
    )
    .unwrap();

    writer.write("FIRST-ENTRY");
    for index in 0..40 {
        writer.write(&format!("fill-{index:03} {}", "y".repeat(60)));
    }
    writer.write("LAST-ENTRY");

    let all: String = writer
        .get_log_files()
        .iter()
        .filter(|f| f.size > 0)
        .map(|f| fs::read_to_string(&f.path).unwrap())
        .collect();
    assert!(all.contains("LAST-ENTRY"));
    assert!(
        !all.contains("FIRST-ENTRY"),
        "最古の行は退避から押し出されて消えている"
    );
}

#[test]
fn write_keeps_total_under_default_twenty_mib() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs-default");
    let writer = RotatingLogWriter::with_defaults(&dir.to_string_lossy()).unwrap();
    let payload = "z".repeat(60 * 1024);

    for _ in 0..400 {
        writer.write(&payload);
    }

    let total = writer.get_total_bytes();
    assert!(writer.last_error().is_none());
    assert!(
        total <= writer.max_total_bytes(),
        "合計が 20 MiB 超過: {total}"
    );
    assert!(total > 0);
    assert!(writer.get_log_files().iter().filter(|f| f.size > 0).count() >= 2);
    for file in writer.get_log_files() {
        assert!(file.size <= writer.max_file_bytes());
    }
}

#[test]
fn ensure_within_limits_trims_legacy_single_huge_file() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs-legacy");
    fs::create_dir_all(&dir).unwrap();
    let writer = RotatingLogWriter::with_defaults(&dir.to_string_lossy()).unwrap();

    // ローテーション導入前の単一ファイル追記を模す（20 MiB を超える 1 本）。
    let legacy = writer.current_file_path();
    {
        let mut stream = fs::File::create(&legacy).unwrap();
        use std::io::Write;
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..25 {
            stream.write_all(&chunk).unwrap();
        }
    }

    assert!(fs::metadata(&legacy).unwrap().len() as i64 > writer.max_total_bytes());
    let removed = writer.ensure_within_limits();

    assert!(removed >= 1);
    assert!(writer.get_total_bytes() <= writer.max_total_bytes());
}

#[test]
fn write_truncates_extremely_long_entry_and_never_exceeds_limit() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs-long");
    let writer = RotatingLogWriter::new(
        &dir.to_string_lossy(),
        log_rotate::DEFAULT_FILE_NAME,
        log_rotate::DEFAULT_MAX_TOTAL_BYTES,
        log_rotate::DEFAULT_ROTATED_FILE_COUNT,
        512,
    )
    .unwrap();
    writer.write(&"a".repeat(5000));

    let text = fs::read_to_string(writer.current_file_path()).unwrap();
    assert!(text.contains("省略"), "text: {text}");
    assert!(writer.get_total_bytes() < 1024);
}

#[test]
fn write_does_not_throw_when_directory_unavailable() {
    let temp = TempRoot::new("log");
    let blocked = temp.join("logs-blocked");
    fs::write(&blocked, "not a directory").unwrap();
    let writer = RotatingLogWriter::with_defaults(&blocked.to_string_lossy()).unwrap();

    writer.write("must not throw");

    assert!(writer.last_error().is_some());
    assert_eq!(0, writer.get_total_bytes());
}

#[test]
fn concurrent_writers_keep_whole_lines_and_total_limit() {
    let temp = TempRoot::new("log");
    let dir = temp.join("logs-concurrent");
    let writer = Arc::new(
        RotatingLogWriter::new(
            &dir.to_string_lossy(),
            log_rotate::DEFAULT_FILE_NAME,
            16 * 1024,
            3,
            log_rotate::DEFAULT_MAX_ENTRY_BYTES,
        )
        .unwrap(),
    );
    let payload = "q".repeat(90);

    let handles: Vec<_> = (0..4)
        .map(|thread| {
            let (writer, payload) = (writer.clone(), payload.clone());
            std::thread::spawn(move || {
                for index in 0..200 {
                    writer.write(&format!("t{thread}-{index:03} {payload}"));
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    assert!(writer.last_error().is_none());
    assert!(writer.get_total_bytes() <= writer.max_total_bytes());

    let rows: Vec<String> = writer
        .get_log_files()
        .iter()
        .filter(|f| f.size > 0)
        .flat_map(|f| {
            fs::read_to_string(&f.path)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|line| !line.is_empty())
        .collect();
    assert!(!rows.is_empty());
    for row in rows {
        // `yyyy-MM-dd HH:mm:ss.fff tN-NNN qqq...` の形であること。
        let bytes = row.as_bytes();
        assert_eq!(b'-', bytes[4]);
        assert_eq!(b'-', bytes[7]);
        assert_eq!(b' ', bytes[10]);
        assert_eq!(b':', bytes[13]);
        assert_eq!(b':', bytes[16]);
        assert_eq!(b'.', bytes[19]);
        assert_eq!(b' ', bytes[23]);
        let message = &row[24..];
        assert!(message.starts_with('t'), "行が壊れている: {row}");
        assert!(message.ends_with(&payload), "行が壊れている: {row}");
    }
}

// ---------- AsyncLogWriterTests ----------

const LIMIT: Duration = Duration::from_secs(20);

fn create_writer(temp: &TempRoot, name: &str, capacity: i32) -> Arc<AsyncLogWriter> {
    let inner = RotatingLogWriter::with_defaults(&temp.join(name).to_string_lossy()).unwrap();
    AsyncLogWriter::new(inner, capacity).unwrap()
}

#[test]
fn write_flushes_line_to_file() {
    let temp = TempRoot::new("asynclog");
    let writer = create_writer(&temp, "logs", log_async::DEFAULT_CAPACITY);

    writer.write("hello-async");
    assert!(writer.flush(LIMIT));

    let text = fs::read_to_string(writer.current_file_path()).unwrap();
    // `yyyy-MM-dd HH:mm:ss.fff hello-async`
    assert_eq!(b'-', text.as_bytes()[4]);
    assert_eq!(b'.', text.as_bytes()[19]);
    assert_eq!(b' ', text.as_bytes()[23]);
    assert!(text.contains("hello-async"));
    assert_eq!(0, writer.pending_count());
}

#[test]
fn write_preserves_order_and_call_time() {
    let temp = TempRoot::new("asynclog");
    let writer = create_writer(&temp, "logs", log_async::DEFAULT_CAPACITY);
    const COUNT: i32 = 120;

    for i in 0..COUNT {
        writer.write(&format!("m{i:03}"));
    }

    assert!(writer.flush(LIMIT));
    let lines: Vec<String> = fs::read_to_string(writer.current_file_path())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(COUNT as usize, lines.len());
    for (i, line) in lines.iter().enumerate() {
        assert!(line.ends_with(&format!(" m{i:03}")), "順序が崩れた: {line}");
    }
}

#[test]
fn inner_write_uses_caller_supplied_timestamp() {
    let temp = TempRoot::new("asynclog");
    let inner = RotatingLogWriter::with_defaults(&temp.join("logs-ts").to_string_lossy()).unwrap();
    // 2020-01-02 03:04:05.678 (UTC, offset 0)。
    let pinned = DateTimeOffset::new(
        cliptrim_core::Timestamp::UNIX_EPOCH_TICKS + 1_577_934_245_678 * 10_000,
        0,
    );
    inner.write_at("pinned", pinned);

    let text = fs::read_to_string(inner.current_file_path()).unwrap();
    assert!(
        text.starts_with("2020-01-02 03:04:05.678 pinned"),
        "text: {text}"
    );
}

#[test]
fn write_never_blocks_caller_and_keeps_newest() {
    let temp = TempRoot::new("asynclog");
    let writer = create_writer(&temp, "logs", 8);
    const COUNT: i32 = 5000;

    let ((), elapsed) = cliptrim_test_support::measure(|| {
        for i in 0..COUNT {
            writer.write(&format!("burst-{i:05}"));
        }
    });
    assert!(elapsed < LIMIT);
    assert!(writer.pending_count() <= 8);

    assert!(writer.flush(LIMIT));
    let text = fs::read_to_string(writer.current_file_path()).unwrap();
    assert!(
        text.contains("burst-04999"),
        "古い行から落ちるので最新は必ず残る"
    );
}

#[test]
fn flush_on_empty_writer_returns_true() {
    let temp = TempRoot::new("asynclog");
    let writer = create_writer(&temp, "logs", log_async::DEFAULT_CAPACITY);
    assert!(writer.flush(Duration::from_secs(5)));
}

#[test]
fn dispose_is_safe_and_later_writes_do_not_throw() {
    let temp = TempRoot::new("asynclog");
    let writer = create_writer(&temp, "logs", log_async::DEFAULT_CAPACITY);
    writer.write("before-dispose");
    writer.close();

    // 破棄後の呼び出しは黙って捨てる（例外にしない）。
    writer.write("after-dispose");
    assert!(writer.flush(Duration::from_secs(5)));
    writer.close(); // 2 回目も例外にしない

    let text = fs::read_to_string(writer.current_file_path()).unwrap();
    assert!(text.contains("before-dispose"));
}

#[test]
fn rotation_keeps_total_under_limit() {
    let temp = TempRoot::new("asynclog");
    let max_total = 4 * 1024;
    let inner = RotatingLogWriter::new(
        &temp.join("logs-rotate").to_string_lossy(),
        log_rotate::DEFAULT_FILE_NAME,
        max_total,
        3,
        log_rotate::DEFAULT_MAX_ENTRY_BYTES,
    )
    .unwrap();
    let writer = AsyncLogWriter::new(inner, log_async::DEFAULT_CAPACITY).unwrap();
    let payload = "x".repeat(80);

    for i in 0..200 {
        writer.write(&format!("r{i:03} {payload}"));
    }

    assert!(writer.flush(LIMIT));
    assert!(writer.last_error().is_none());
    assert!(
        writer.get_total_bytes() <= max_total,
        "合計が上限超過: {}",
        writer.get_total_bytes()
    );
    assert!(writer.get_log_files().iter().filter(|f| f.size > 0).count() >= 2);
}

#[test]
fn concurrent_writers_keep_whole_lines() {
    let temp = TempRoot::new("asynclog");
    let writer = create_writer(&temp, "logs", log_async::DEFAULT_CAPACITY);
    const THREADS: i32 = 4;
    const LINES: i32 = 150;

    let handles: Vec<_> = (0..THREADS)
        .map(|thread| {
            let writer = writer.clone();
            std::thread::spawn(move || {
                for i in 0..LINES {
                    writer.write(&format!("t{thread}-{i:03}"));
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    assert!(writer.flush(LIMIT));
    let rows: Vec<String> = fs::read_to_string(writer.current_file_path())
        .unwrap()
        .lines()
        .map(str::to_string)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!((THREADS * LINES) as usize, rows.len());
    for row in rows {
        let message = &row[24..];
        let bytes = message.as_bytes();
        // `tN-NNN` の形。
        assert_eq!(b't', bytes[0]);
        assert!(bytes[1].is_ascii_digit());
        assert_eq!(b'-', bytes[2]);
        assert!(
            bytes[3].is_ascii_digit() && bytes[4].is_ascii_digit() && bytes[5].is_ascii_digit()
        );
        assert_eq!(6, message.len(), "行が壊れている: {row}");
    }
}
