//! `ClipTrimPathsTests`・`AppSettingsStoreTests`・`SessionStoreTests`・
//! `SessionStoreBackgroundSaveTests`・`AppSettingsAutomationTests`・
//! `CacheManagerTests`・`OutputReceiptStoreTests`（cleanup）・`ReceiptMaintenanceTests` の移植。

mod common;

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cliptrim_storage::cache::CacheManager;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::{OutputReceiptStore, ReceiptMaintenanceService};
use cliptrim_storage::session::SessionStore;
use cliptrim_storage::settings::{AppSettingsStore, AutomationThresholds};
use common::{TempRoot, app_paths, receipt_for, session_state};

fn settings_path(paths: &ClipTrimPaths) -> PathBuf {
    paths.base_directory().join("settings.json")
}

fn is_under(ancestor: &Path, path: &Path) -> bool {
    let root = format!("{}\\", ancestor.to_string_lossy().trim_end_matches('\\'));
    path.to_string_lossy()
        .to_lowercase()
        .starts_with(&root.to_lowercase())
}

/// `Directory.GetFiles(dir, "*", AllDirectories)` 相当。
fn count_files_recursive(dir: &Path) -> usize {
    let mut count = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                count += count_files_recursive(&path);
            } else {
                count += 1;
            }
        }
    }
    count
}

// ---------- ClipTrimPathsTests ----------

#[test]
fn learning_directory_is_under_base_and_outside_cache() {
    let root = TempRoot::new("paths");
    let paths = app_paths(&root);
    assert_eq!(
        &paths.base_directory().join("learning"),
        paths.learning_directory()
    );
    assert_ne!(paths.cache_directory(), paths.learning_directory());
    assert!(!is_under(
        paths.cache_directory(),
        paths.learning_directory()
    ));
    assert!(!is_under(
        paths.learning_directory(),
        paths.cache_directory()
    ));
}

#[test]
fn learning_sub_directories_match_the_planned_layout() {
    let root = TempRoot::new("paths");
    let paths = app_paths(&root);
    let l = paths.learning_directory().clone();
    assert_eq!(l.join("examples"), *paths.examples_directory());
    assert_eq!(l.join("features"), *paths.features_directory());
    assert_eq!(l.join("pending"), *paths.pending_directory());
    assert_eq!(l.join("models"), *paths.models_directory());
    for dir in [
        paths.examples_directory(),
        paths.features_directory(),
        paths.pending_directory(),
        paths.models_directory(),
    ] {
        assert_eq!(l.as_path(), dir.parent().unwrap());
        assert!(!is_under(paths.cache_directory(), dir));
    }
}

#[test]
fn ensure_directories_creates_learning_tree() {
    let root = TempRoot::new("paths");
    let paths = app_paths(&root);
    for dir in [
        paths.learning_directory(),
        paths.examples_directory(),
        paths.features_directory(),
        paths.pending_directory(),
        paths.models_directory(),
        paths.sessions_directory(),
        paths.receipts_directory(),
        paths.cache_directory(),
        paths.partials_directory(),
    ] {
        assert!(dir.exists(), "{dir:?}");
    }
}

#[test]
fn ensure_directories_is_idempotent() {
    let root = TempRoot::new("paths");
    let paths = app_paths(&root);
    fs::write(paths.examples_directory().join("keep.json"), "{}").unwrap();

    paths.ensure_directories().unwrap();

    assert!(paths.examples_directory().join("keep.json").exists());
}

#[test]
fn base_directory_constructor_argument_is_honored() {
    let root = TempRoot::new("paths");
    let custom = ClipTrimPaths::from_root(root.join("custom-root"));
    assert!(custom.base_directory().is_absolute());
    assert_eq!(
        &custom.base_directory().join("learning"),
        custom.learning_directory()
    );
}

#[test]
fn cache_manager_never_deletes_learning_directory() {
    // I7: learning/ 配下は CacheManager の列挙対象にならない（消えない）。
    let root = TempRoot::new("paths");
    let paths = app_paths(&root);
    let cache = CacheManager::new(paths.clone(), 1000).unwrap();

    let example_path = paths.examples_directory().join("example.json");
    let model_path = paths.models_directory().join("active.json");
    fs::write(&example_path, "e".repeat(400)).unwrap();
    fs::write(&model_path, "m".repeat(400)).unwrap();

    for index in 0..5 {
        assert!(
            cache
                .try_put("index", &format!("f{index}.bin"), &[0u8; 400])
                .unwrap()
        );
    }

    cache.enforce_limit();
    assert!(example_path.exists(), "キャッシュ整理で学習例が消えました");
    assert!(model_path.exists(), "キャッシュ整理でモデルが消えました");
    assert!(cache.get_total_bytes() <= 1000);
}

#[test]
fn cache_manager_clear_removes_only_cache() {
    let root = TempRoot::new("paths");
    let paths = app_paths(&root);
    let cache = CacheManager::new(paths.clone(), CacheManager::DEFAULT_LIMIT_BYTES).unwrap();
    assert!(cache.try_put("index", "a.bin", &[0u8; 10]).unwrap());

    let example_path = paths.examples_directory().join("example.json");
    fs::write(&example_path, "{}").unwrap();

    let removed = cache.clear();

    assert!(removed >= 1);
    assert_eq!(0, cache.get_total_bytes());
    assert_eq!(0, count_files_recursive(paths.cache_directory()));
    assert!(example_path.exists());
}

// ---------- AppSettingsStoreTests ----------

fn create_paths(root: &TempRoot, name: &str) -> ClipTrimPaths {
    let paths = ClipTrimPaths::from_root(root.join(name).join("appdata"));
    paths.ensure_directories().unwrap();
    paths
}

#[test]
fn save_then_load_round_trips_through_a_new_instance() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "roundtrip");
    let first = AppSettingsStore::new(paths.clone());
    first.set_last_output_directory(Some(&root.join("出力 先").to_string_lossy()));
    first.save();

    let second = AppSettingsStore::new(paths);
    assert_eq!(
        Some(root.join("出力 先").to_string_lossy().into_owned()),
        second.last_output_directory()
    );
}

#[test]
fn keep_last_seconds_and_notice_default_when_missing_and_round_trip() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "keeplast");
    fs::write(
        settings_path(&paths),
        "{ \"SchemaVersion\": 1, \"LastOutputDirectory\": \"D:\\\\out\" }",
    )
    .unwrap();

    let old = AppSettingsStore::new(paths.clone());
    assert_eq!(30, old.keep_last_seconds());
    assert!(!old.level_one_notice_shown());
    assert_eq!(Some("D:\\out".to_string()), old.last_output_directory());

    old.set_keep_last_seconds(90);
    old.set_level_one_notice_shown(true);
    old.save();

    let reloaded = AppSettingsStore::new(paths.clone());
    assert_eq!(90, reloaded.keep_last_seconds());
    assert!(reloaded.level_one_notice_shown());
    assert_eq!(
        Some("D:\\out".to_string()),
        reloaded.last_output_directory()
    );

    reloaded.set_keep_last_seconds(-5);
    assert_eq!(1, reloaded.keep_last_seconds());
    fs::write(settings_path(&paths), "{ \"KeepLastSeconds\": 999999 }").unwrap();
    assert_eq!(30, AppSettingsStore::new(paths).keep_last_seconds());
}

#[test]
fn save_keeps_schema_version_and_json_shape() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "shape");
    let store = AppSettingsStore::new(paths.clone());
    store.set_last_output_directory(Some(&root.join("out").to_string_lossy()));
    store.save();

    let json = fs::read_to_string(settings_path(&paths)).unwrap();
    assert!(json.contains("\"SchemaVersion\": 1"), "json: {json}");
    assert!(json.contains("\"LastOutputDirectory\""));

    let japanese = AppSettingsStore::new(paths.clone());
    japanese.set_last_output_directory(Some(&root.join("日本語のフォルダー").to_string_lossy()));
    japanese.save();
    assert!(
        fs::read_to_string(settings_path(&paths))
            .unwrap()
            .contains("日本語のフォルダー")
    );
}

#[test]
fn save_leaves_no_temp_files() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "notemp");
    let store = AppSettingsStore::new(paths.clone());
    store.set_last_output_directory(Some(&root.join("out").to_string_lossy()));

    store.save();
    store.save();

    // C# の Directory.GetFiles 相当（ファイルのみ数える）。
    let mut names: Vec<String> = fs::read_dir(paths.base_directory())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(vec!["settings.json"], names);
}

#[test]
fn save_replaces_existing_file_without_corruption() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "replace");
    let store = AppSettingsStore::new(paths.clone());
    store.set_last_output_directory(Some(&root.join("first").to_string_lossy()));
    store.save();
    store.set_last_output_directory(Some(&root.join("second").to_string_lossy()));
    store.save();

    assert_eq!(
        Some(root.join("second").to_string_lossy().into_owned()),
        AppSettingsStore::new(paths).last_output_directory()
    );
}

#[test]
fn load_corrupt_or_unexpected_json_falls_back_to_defaults() {
    let root = TempRoot::new("settings");
    for json in [
        "{",
        "not json at all",
        "null",
        "{\"SchemaVersion\":1,\"LastOutputDirectory\":12345}",
    ] {
        let paths = create_paths(&root, &format!("corrupt-{}", cliptrim_storage::guid_n()));
        fs::write(settings_path(&paths), json).unwrap();

        let store = AppSettingsStore::new(paths);
        assert!(store.last_output_directory().is_none(), "json: {json}");
    }
}

#[test]
fn load_accepts_utf8_bom_settings() {
    // BOM 付き UTF-8 の settings.json は既定値ではなく内容を読む
    // （C# File.ReadAllText と同じ扱い。他ツールで編集された場合に起きる）。
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "bom");
    fs::write(
        settings_path(&paths),
        "\u{feff}{ \"SchemaVersion\": 1, \"KeepLastSeconds\": 45, \"LastOutputDirectory\": \"D:\\\\out\" }",
    )
    .unwrap();

    let store = AppSettingsStore::new(paths);
    assert_eq!(45, store.keep_last_seconds());
    assert_eq!(Some("D:\\out".to_string()), store.last_output_directory());
}

#[test]
fn load_missing_file_uses_defaults() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "missing");
    let store = AppSettingsStore::new(paths);
    assert!(store.last_output_directory().is_none());
}

#[test]
fn set_last_output_directory_treats_blank_as_unset() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "blank");
    let store = AppSettingsStore::new(paths);

    store.set_last_output_directory(Some("   "));
    assert!(store.last_output_directory().is_none());

    store.set_last_output_directory(Some(&root.join("out").to_string_lossy()));
    assert!(store.last_output_directory().is_some());

    store.set_last_output_directory(None);
    assert!(store.last_output_directory().is_none());
}

#[test]
fn save_when_write_fails_calls_log_and_does_not_throw() {
    let root = TempRoot::new("settings");
    let blocked = root.join("blocked");
    fs::write(&blocked, "not a directory").unwrap();
    let paths = ClipTrimPaths::from_root(&blocked);

    let messages: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let store = AppSettingsStore::new(paths);
    {
        let messages = messages.clone();
        store.set_log(Some(Arc::new(move |m: &str| {
            messages.lock().unwrap().push(m.to_string())
        })));
    }
    store.set_last_output_directory(Some(&root.join("out").to_string_lossy()));
    store.save();

    let msgs = messages.lock().unwrap();
    assert_eq!(1, msgs.len());
    assert!(msgs[0].contains("settings"), "msg: {}", msgs[0]);
    drop(msgs);
    assert_eq!(
        Some(root.join("out").to_string_lossy().into_owned()),
        store.last_output_directory()
    );
}

#[test]
fn save_when_log_is_not_wired_still_does_not_throw() {
    let root = TempRoot::new("settings");
    let blocked = root.join("blocked-null");
    fs::write(&blocked, "not a directory").unwrap();
    let store = AppSettingsStore::new(ClipTrimPaths::from_root(&blocked));
    store.set_last_output_directory(Some(&root.join("out").to_string_lossy()));

    store.save(); // 例外にしない。
}

#[test]
fn corrupt_file_is_replaced_by_next_successful_save() {
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "recover");
    fs::write(settings_path(&paths), "{ broken").unwrap();
    let store = AppSettingsStore::new(paths.clone());
    assert!(store.last_output_directory().is_none());

    store.set_last_output_directory(Some(&root.join("recovered").to_string_lossy()));
    store.save();

    assert_eq!(
        Some(root.join("recovered").to_string_lossy().into_owned()),
        AppSettingsStore::new(paths).last_output_directory()
    );
}

#[test]
fn preview_volume_and_muted_default_and_round_trip() {
    // R2 で追加した新キー。古い settings.json は既定値（0.8 / false）で読む。
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "preview");
    fs::write(settings_path(&paths), "{ \"SchemaVersion\": 1 }").unwrap();

    let store = AppSettingsStore::new(paths.clone());
    assert!((store.preview_volume() - 0.8).abs() < 1e-9);
    assert!(!store.preview_muted());

    store.set_preview_volume(0.4);
    store.set_preview_muted(true);
    store.save();

    let reloaded = AppSettingsStore::new(paths);
    assert!((reloaded.preview_volume() - 0.4).abs() < 1e-9);
    assert!(reloaded.preview_muted());
}

#[test]
fn recordings_directory_and_raw_volume_round_trip() {
    // U2 で追加した新キー。古い settings.json には無い（None で読む）。
    let root = TempRoot::new("settings");
    let paths = create_paths(&root, "recordings-dir");
    fs::write(settings_path(&paths), "{ \"SchemaVersion\": 1 }").unwrap();

    let store = AppSettingsStore::new(paths.clone());
    assert_eq!(store.last_recordings_directory(), None);
    assert_eq!(store.preview_volume_setting(), None);

    store.set_last_recordings_directory(Some(r"D:\obs"));
    store.set_preview_volume(0.4);
    store.save();
    let text = fs::read_to_string(settings_path(&paths)).unwrap();
    assert!(text.contains("LastRecordingsDirectory"), "{text}");

    let reloaded = AppSettingsStore::new(paths);
    assert_eq!(
        reloaded.last_recordings_directory().as_deref(),
        Some(r"D:\obs")
    );
    assert_eq!(reloaded.preview_volume_setting(), Some(0.4));
    reloaded.set_last_recordings_directory(Some("  "));
    assert_eq!(reloaded.last_recordings_directory(), None);
}

// ---------- AppSettingsAutomationTests ----------

#[test]
fn cap_defaults_to_queue_and_round_trips() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    let store = AppSettingsStore::new(paths.clone());
    assert_eq!(3, store.automation_level_cap()); // Queue

    store.set_automation_level_cap(1); // Suggest
    store.save();

    assert_eq!(1, AppSettingsStore::new(paths).automation_level_cap());
}

#[test]
fn thresholds_default_when_unset_and_round_trip_when_set() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    let store = AppSettingsStore::new(paths.clone());
    assert_eq!(
        AutomationThresholds::default(),
        store.automation_thresholds()
    );

    let changed = AutomationThresholds {
        draft_recall: 0.75,
        suggest_examples: 8,
        ..AutomationThresholds::default()
    };
    store.set_automation_thresholds(Some(&changed));
    store.save();

    assert_eq!(
        changed,
        AppSettingsStore::new(paths).automation_thresholds()
    );
}

#[test]
fn thresholds_null_restores_defaults() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    let store = AppSettingsStore::new(paths.clone());
    store.set_automation_thresholds(Some(&AutomationThresholds {
        draft_recall: 0.75,
        ..AutomationThresholds::default()
    }));
    store.save();

    store.set_automation_thresholds(None);
    store.save();

    assert_eq!(
        AutomationThresholds::default(),
        AppSettingsStore::new(paths).automation_thresholds()
    );
}

#[test]
fn old_settings_file_without_new_keys_loads_defaults() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    fs::write(
        settings_path(&paths),
        "{\n  \"SchemaVersion\": 1,\n  \"LastOutputDirectory\": \"D:\\\\out\"\n}",
    )
    .unwrap();

    let store = AppSettingsStore::new(paths);
    assert_eq!(Some("D:\\out".to_string()), store.last_output_directory());
    assert_eq!(3, store.automation_level_cap());
    assert_eq!(
        AutomationThresholds::default(),
        store.automation_thresholds()
    );
}

#[test]
fn new_keys_do_not_change_schema_version_or_existing_keys() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    let store = AppSettingsStore::new(paths.clone());
    store.set_last_output_directory(Some(&root.join("出力 先").to_string_lossy()));
    store.set_automation_level_cap(2); // Draft
    store.set_automation_thresholds(Some(&AutomationThresholds {
        queue_examples: 40,
        ..AutomationThresholds::default()
    }));
    store.save();

    let json = fs::read_to_string(settings_path(&paths)).unwrap();
    assert!(json.contains("\"SchemaVersion\": 1"));
    assert!(json.contains("\"LastOutputDirectory\""));
    assert!(json.contains("\"AutomationLevelCap\""));
    assert!(json.contains("\"AutomationThresholds\""));
    assert!(json.contains("出力 先"));
    assert_eq!(vec!["settings.json".to_string()], {
        let mut names: Vec<String> = fs::read_dir(paths.base_directory())
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    });
}

#[test]
fn store_as_automation_level_store_round_trips_cap_and_thresholds() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    let store = AppSettingsStore::new(paths.clone());
    assert_eq!(3, store.cap());
    assert_eq!(
        AutomationThresholds::default(),
        store.automation_thresholds()
    );

    store.set_cap(2); // Draft
    store.set_automation_thresholds(Some(&AutomationThresholds {
        queue_examples: 40,
        ..AutomationThresholds::default()
    }));
    store.save();

    let reloaded = AppSettingsStore::new(paths);
    assert_eq!(2, reloaded.cap());
    assert_eq!(40, reloaded.automation_thresholds().queue_examples);
    assert_eq!(
        AutomationThresholds::default().suggest_examples,
        reloaded.automation_thresholds().suggest_examples
    );
}

#[test]
fn store_set_thresholds_null_restores_defaults() {
    let root = TempRoot::new("automation");
    let paths = app_paths(&root);
    let store = AppSettingsStore::new(paths.clone());
    store.set_automation_thresholds(Some(&AutomationThresholds {
        suggest_recall: 0.9,
        ..AutomationThresholds::default()
    }));
    store.save();

    store.set_automation_thresholds(None);
    store.save();

    assert_eq!(
        AutomationThresholds::default(),
        AppSettingsStore::new(paths).automation_thresholds()
    );
}

#[test]
fn cap_out_of_range_value_falls_back_to_default() {
    let root = TempRoot::new("automation");
    for json in [
        "{\"SchemaVersion\":1,\"AutomationLevelCap\":99}",
        "{\"SchemaVersion\":1,\"AutomationLevelCap\":-1}",
        "{\"SchemaVersion\":1,\"AutomationLevelCap\":\"abc\"}",
        "{\"SchemaVersion\":1,\"AutomationLevelCap\":null}",
    ] {
        let paths = create_paths(&root, &format!("cap-{}", cliptrim_storage::guid_n()));
        fs::write(settings_path(&paths), json).unwrap();
        assert_eq!(
            3,
            AppSettingsStore::new(paths).automation_level_cap(),
            "json: {json}"
        );
    }
}

// ---------- SessionStoreTests ----------

#[test]
fn save_and_load_round_trips_64bit_values_and_clips() {
    let root = TempRoot::new("session");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();
    let source = root
        .join("録画 2026-11-07.mp4")
        .to_string_lossy()
        .into_owned();
    let state = session_state(&source, 1_234_567_890_123);
    store.save_now(&state).unwrap();

    let loaded = store.try_load(&source).unwrap();
    assert_eq!(1_234_567_890_123, loaded.playhead_pts);
    assert!((loaded.zoom - 2.5).abs() < 1e-9);
    assert_eq!(1, loaded.clips.len());
    assert_eq!(Some("名前".to_string()), loaded.clips[0].name);
    assert_eq!(Some("128".to_string()), loaded.clips[0].end_pts);
    assert_eq!(state.source.volume_serial, loaded.source.volume_serial);
}

#[test]
fn save_replaces_atomically_without_leaving_temp_files() {
    let root = TempRoot::new("session");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root.join("source.mp4").to_string_lossy().into_owned();
    store.save_now(&session_state(&source, 1)).unwrap();
    store.save_now(&session_state(&source, 2)).unwrap();

    assert_eq!(2, store.try_load(&source).unwrap().playhead_pts);
    assert_eq!(
        0,
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-"))
            .count()
    );
}

#[test]
fn load_recent_orders_by_saved_at() {
    let root = TempRoot::new("session");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();
    let first = root.join("a.mp4").to_string_lossy().into_owned();
    let second = root.join("b.mp4").to_string_lossy().into_owned();

    let mut older = session_state(&first, 1);
    older.saved_at = DateTimeOffset::utc_now().add_ms(-5 * 60_000);
    store.save_now(&older).unwrap();
    store.save_now(&session_state(&second, 2)).unwrap();

    let recent = store.load_recent(10);
    assert_eq!(2, recent.len());
    assert_eq!(second, recent[0].source_path);
}

#[test]
fn load_corrupt_session_does_not_hide_healthy_history() {
    let root = TempRoot::new("session");
    for (index, json) in [
        "{",
        "{}",
        "{\"SchemaVersion\":1,\"Source\":null,\"Clips\":[]}",
        "{\"SchemaVersion\":1,\"Source\":{\"CanonicalPath\":\"source.mp4\"},\"Clips\":null}",
        "{\"SchemaVersion\":1,\"Source\":{\"CanonicalPath\":\"source.mp4\"},\"Clips\":[null]}",
    ]
    .into_iter()
    .enumerate()
    {
        let store_paths = create_paths(&root, &format!("s{index}"));
        let store = SessionStore::new(store_paths.clone()).unwrap();
        let broken_source = root.join("broken.mp4").to_string_lossy().into_owned();
        store.save_now(&session_state(&broken_source, 1)).unwrap();
        let broken_file = fs::read_dir(store_paths.sessions_directory())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().map(|x| x == "json").unwrap_or(false))
            .unwrap();
        fs::write(&broken_file, json).unwrap();
        let healthy_source = root.join("healthy.mp4").to_string_lossy().into_owned();
        store.save_now(&session_state(&healthy_source, 2)).unwrap();

        let recent = store.load_recent(10);
        assert_eq!(1, recent.len(), "json: {json}");
        assert_eq!(healthy_source, recent[0].source_path);
        assert!(store.try_load(&broken_source).is_none(), "json: {json}");
        assert_eq!(json, fs::read_to_string(&broken_file).unwrap());
    }
}

#[test]
fn forget_removes_session() {
    let root = TempRoot::new("session");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();
    let source = root.join("c.mp4").to_string_lossy().into_owned();
    store.save_now(&session_state(&source, 1)).unwrap();
    store.forget(&source).unwrap();
    assert!(store.try_load(&source).is_none());
}

// ---------- SessionStoreBackgroundSaveTests ----------

#[test]
fn save_async_writes_the_same_content_as_save_now() {
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root
        .join("録画 2026-11-07.mp4")
        .to_string_lossy()
        .into_owned();
    let state = session_state(&source, 1_234_567_890_123);

    store.save_async(&state).unwrap().wait().unwrap();
    let session_file = || {
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().map(|x| x == "json").unwrap_or(false))
            .unwrap()
    };
    let async_json = fs::read_to_string(session_file()).unwrap();

    store.save_now(&state).unwrap();
    let sync_json = fs::read_to_string(session_file()).unwrap();

    assert_eq!(sync_json, async_json);
}

#[test]
fn save_async_is_readable_immediately_after_it_completes() {
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();
    let source = root.join("immediate.mp4").to_string_lossy().into_owned();
    store
        .save_async(&session_state(&source, 42))
        .unwrap()
        .wait()
        .unwrap();

    assert_eq!(42, store.try_load(&source).unwrap().playhead_pts);
}

#[test]
fn save_async_does_not_write_on_the_calling_thread() {
    // A6: 書き込み（置換 retry の待ち）が呼び出しスレッド外で起きること。
    // 保存先を排他で開いて置換を失敗させても、save_async 自体は Err を返さない
    // （失敗はハンドルの wait 側で報告される）。
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root.join("offthread.mp4").to_string_lossy().into_owned();
    store.save_now(&session_state(&source, 1)).unwrap();
    let destination = fs::read_dir(paths.sessions_directory())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .unwrap();

    {
        let _lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&destination)
            .unwrap();
        let handle = store
            .save_async(&session_state(&source, 2))
            .expect("save_async は呼び出しスレッドで書き込まない");
        assert!(handle.wait().is_err(), "置換できないので wait 側は失敗する");
    }

    store.save_now(&session_state(&source, 3)).unwrap();
    assert_eq!(3, store.try_load(&source).unwrap().playhead_pts);
}

#[test]
fn save_async_when_canceled_before_start_writes_nothing() {
    // Rust 版の注入口は CancellationToken ではなく SaveHandle。
    // C# と同等の保証: キューに積む前に失敗した保存は何も書かない。
    // ここでは「保存対象が無効（空の source_path）」で送らないことを確かめる。
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();

    assert!(store.save_async(&empty_state()).is_err());
    assert_eq!(0, fs::read_dir(paths.sessions_directory()).unwrap().count());
}

fn empty_state() -> cliptrim_storage::domain::EditingSessionState {
    let mut state = session_state("", 1);
    state.source.canonical_path.clear();
    state.source_path.clear();
    state
}

#[test]
fn save_async_serialized_writes_read_back_the_last_state() {
    // 保存は呼び出し順に直列化する。
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root.join("serial.mp4").to_string_lossy().into_owned();

    let handles: Vec<_> = (0..8)
        .map(|index| store.save_async(&session_state(&source, index)).unwrap())
        .collect();
    for handle in handles {
        handle.wait().unwrap();
    }

    assert_eq!(7, store.try_load(&source).unwrap().playhead_pts);
    assert_eq!(
        0,
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-"))
            .count()
    );
}

#[test]
fn save_async_after_several_sequential_saves_keeps_the_last_value() {
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();
    let source = root.join("sequential.mp4").to_string_lossy().into_owned();
    for index in 0..5 {
        store
            .save_async(&session_state(&source, index))
            .unwrap()
            .wait()
            .unwrap();
    }

    assert_eq!(4, store.try_load(&source).unwrap().playhead_pts);
}

#[test]
fn save_async_does_not_leak_temp_files_under_concurrency() {
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();

    let handles: Vec<_> = (0..6)
        .map(|index| {
            let source = root
                .join(&format!("c{index}.mp4"))
                .to_string_lossy()
                .into_owned();
            store.save_async(&session_state(&source, index)).unwrap()
        })
        .collect();
    for handle in handles {
        handle.wait().unwrap();
    }

    assert_eq!(
        6,
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".json"))
            .count()
    );
    assert_eq!(
        0,
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-"))
            .count()
    );
}

#[test]
fn save_now_still_works_synchronously_for_shutdown() {
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths.clone()).unwrap();
    let source = root.join("shutdown.mp4").to_string_lossy().into_owned();
    store.save_now(&session_state(&source, 99)).unwrap();

    assert_eq!(
        1,
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".json"))
            .count()
    );
    assert_eq!(99, store.try_load(&source).unwrap().playhead_pts);
}

#[test]
fn save_now_waits_for_pending_background_save_so_shutdown_wins() {
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();
    let source = root
        .join("shutdown-race.mp4")
        .to_string_lossy()
        .into_owned();
    let pending = store.save_async(&session_state(&source, 1)).unwrap();

    store.save_now(&session_state(&source, 999)).unwrap();
    pending.wait().unwrap();

    assert_eq!(999, store.try_load(&source).unwrap().playhead_pts);
}

#[test]
fn save_async_rejects_invalid_state() {
    // C# の RejectsNullState 相当: Rust では null を渡せないため、
    // 無効な状態（source パスが空）は InvalidInput で拒否する。
    let root = TempRoot::new("bgsave");
    let paths = app_paths(&root);
    let store = SessionStore::new(paths).unwrap();

    assert!(store.save_async(&empty_state()).is_err());
    assert!(store.save_now(&empty_state()).is_err());
}

// ---------- OutputReceiptStoreTests (cleanup) ----------

#[test]
fn cleanup_removes_only_old_records_with_missing_outputs() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths).unwrap();
    let now = DateTimeOffset::utc_now();
    let old = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("missing.mp4").to_string_lossy(),
        now.add_days(-60),
    );
    let keep = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("exists.mp4").to_string_lossy(),
        now.add_days(-60),
    );
    fs::write(&keep.output_path, "out").unwrap();
    store.save(&old).unwrap();
    store.save(&keep).unwrap();

    let removed = store.cleanup(now.add_days(-30));
    assert_eq!(1, removed);
    assert!(store.try_load(&old.plan_id, old.range_id).is_none());
    assert!(store.try_load(&keep.plan_id, keep.range_id).is_some());
}

// ---------- CacheManagerTests ----------

#[test]
fn enforce_limit_deletes_oldest_regenerable_entries_only() {
    let root = TempRoot::new("cache");
    let paths = app_paths(&root);
    let cache = CacheManager::new(paths.clone(), 1000).unwrap();
    assert!(cache.try_put("index", "a.bin", &[0u8; 400]).unwrap());
    let a_path = cache.get_path("index", "a.bin").unwrap();
    set_mtime_older(&a_path, 3);
    assert!(cache.try_put("thumbnail", "b.bin", &[0u8; 400]).unwrap());
    let b_path = cache.get_path("thumbnail", "b.bin").unwrap();
    set_mtime_older(&b_path, 2);

    // セッションは削除対象にならない。
    let sessions = SessionStore::new(paths.clone()).unwrap();
    sessions
        .save_now(&session_state(&root.join("s.mp4").to_string_lossy(), 0))
        .unwrap();

    assert!(cache.try_put("waveform", "c.bin", &[0u8; 400]).unwrap());
    assert!(cache.get_total_bytes() <= 1000);
    assert!(!a_path.exists());
    assert!(b_path.exists());
    assert_eq!(
        1,
        fs::read_dir(paths.sessions_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".json"))
            .count()
    );
}

/// ファイルの更新時刻を `hours` 時間だけ過去にする。
fn set_mtime_older(path: &Path, hours: i64) {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::SetFileTime;
    let file = OpenOptions::new()
        .write(true)
        .share_mode(0x7)
        .open(path)
        .unwrap();
    let ticks = DateTimeOffset::utc_now()
        .add_ms(-hours * 3_600_000)
        .utc_ticks();
    // UtcTicks → FILETIME（100ns、1601 起点）。UtcTicks は 0001 起点なので FILETIME epoch 差を引く。
    let ft = (ticks - cliptrim_core::Timestamp::FILETIME_EPOCH_TICKS) as u64;
    let filetime = FILETIME {
        dwLowDateTime: (ft & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    unsafe {
        SetFileTime(
            cliptrim_storage::win32::raw_handle(&file),
            std::ptr::null(),
            std::ptr::null(),
            &filetime,
        );
    }
}

#[test]
fn cache_manager_rejects_unknown_category() {
    let root = TempRoot::new("cache");
    let paths = app_paths(&root);
    let cache = CacheManager::new(paths, CacheManager::DEFAULT_LIMIT_BYTES).unwrap();
    assert!(cache.try_put("sessions", "x", &[0u8; 1]).is_err());
}

// ---------- ReceiptMaintenanceTests ----------

#[test]
fn cleanup_deletes_old_receipt_when_source_and_output_missing() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths.clone()).unwrap();
    let now = DateTimeOffset::utc_now();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("clips").join("gone.mp4").to_string_lossy(),
        now.add_days(-60),
    );
    let missing_source = root
        .join("rec")
        .join("old.mp4")
        .to_string_lossy()
        .into_owned();
    store
        .save_with_source(&receipt, Some(&missing_source))
        .unwrap();

    let report = store.cleanup_with_report(now.add_days(-30));

    assert_eq!(1, report.scanned);
    assert_eq!(1, report.removed);
    assert!(store.try_load(&receipt.plan_id, receipt.range_id).is_none());
    assert_eq!(
        0,
        fs::read_dir(paths.receipts_directory())
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".json"))
            .count()
    );
}

#[test]
fn cleanup_keeps_receipt_when_source_still_exists() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths).unwrap();
    let now = DateTimeOffset::utc_now();
    let source = root.join("rec").join("keep.mp4");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "rec").unwrap();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("missing.mp4").to_string_lossy(),
        now.add_days(-60),
    );
    store
        .save_with_source(&receipt, Some(&source.to_string_lossy()))
        .unwrap();

    let report = store.cleanup_with_report(now.add_days(-30));

    assert_eq!(0, report.removed);
    assert_eq!(1, report.kept_source_exists);
    assert!(store.try_load(&receipt.plan_id, receipt.range_id).is_some());
    assert!(source.exists(), "元動画には触らない");
}

#[test]
fn cleanup_keeps_receipt_when_output_still_exists() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths).unwrap();
    let now = DateTimeOffset::utc_now();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("clips").join("keep.mp4").to_string_lossy(),
        now.add_days(-60),
    );
    fs::create_dir_all(Path::new(&receipt.output_path).parent().unwrap()).unwrap();
    fs::write(&receipt.output_path, "out").unwrap();
    store.save(&receipt).unwrap();

    let report = store.cleanup_with_report(now.add_days(-30));

    assert_eq!(0, report.removed);
    assert_eq!(1, report.kept_output_exists);
    assert!(store.try_load(&receipt.plan_id, receipt.range_id).is_some());
}

#[test]
fn cleanup_keeps_new_receipt_even_when_both_missing() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths).unwrap();
    let now = DateTimeOffset::utc_now();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("new.mp4").to_string_lossy(),
        now.add_days(-5),
    );
    store.save(&receipt).unwrap();

    let report = store.cleanup_with_report(now.add_days(-30));

    assert_eq!(0, report.removed);
    assert_eq!(1, report.kept_too_new);
    assert!(store.try_load(&receipt.plan_id, receipt.range_id).is_some());
}

#[test]
fn cleanup_keeps_corrupt_and_future_dated_records() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths.clone()).unwrap();
    let corrupt = paths.receipts_directory().join("broken.json");
    fs::write(&corrupt, "{ not json").unwrap();

    let future = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("future.mp4").to_string_lossy(),
        DateTimeOffset::utc_now().add_days(400),
    );
    store.save(&future).unwrap();

    let report = store.cleanup_with_report(DateTimeOffset::utc_now().add_days(-30));

    assert_eq!(0, report.removed);
    assert_eq!(2, report.kept_unreadable);
    assert!(corrupt.exists(), "読めない記録は消さない");
    assert!(store.try_load(&future.plan_id, future.range_id).is_some());
}

#[test]
fn save_with_source_is_preserved_by_later_plain_save() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths).unwrap();
    let source = root.join("rec").join("src.mp4");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "rec").unwrap();
    let now = DateTimeOffset::utc_now();
    let receipt = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("missing.mp4").to_string_lossy(),
        now.add_days(-60),
    );
    store
        .save_with_source(&receipt, Some(&source.to_string_lossy()))
        .unwrap();

    // 強検証後の更新でも元動画のパスを失わない。
    let mut updated = receipt.clone();
    updated.verified_level = cliptrim_storage::domain::VerificationLevel::Strong;
    updated.verified = true;
    store.save(&updated).unwrap();

    assert_eq!(
        Some(cliptrim_storage::pathutil::full_path_string(&source)),
        store.try_get_source_path(&receipt.plan_id, receipt.range_id)
    );
    let report = store.cleanup_with_report(now.add_days(-30));
    assert_eq!(0, report.removed);
    assert_eq!(1, report.kept_source_exists);
}

#[test]
fn maintenance_service_uses_thirty_days_and_logs() {
    let root = TempRoot::new("receipt");
    let paths = app_paths(&root);
    let store = OutputReceiptStore::new(paths.clone()).unwrap();
    let now = DateTimeOffset::utc_now();
    let old = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("clips").join("gone.mp4").to_string_lossy(),
        now.add_days(-31),
    );
    let recent = receipt_for(
        uuid::Uuid::new_v4(),
        &root.join("recent.mp4").to_string_lossy(),
        now.add_days(-29),
    );
    store.save(&old).unwrap();
    store.save(&recent).unwrap();

    let service = ReceiptMaintenanceService::new(store);
    let report = service.cleanup();

    // サービスに所有権を渡したので、確認用に同じ paths の別インスタンスを開く。
    let store = OutputReceiptStore::new(paths).unwrap();
    assert_eq!(
        ReceiptMaintenanceService::DEFAULT_RETENTION_MS,
        service.retention_ms
    );
    assert_eq!(1, report.removed);
    assert!(store.try_load(&old.plan_id, old.range_id).is_none());
    assert!(store.try_load(&recent.plan_id, recent.range_id).is_some());
}
