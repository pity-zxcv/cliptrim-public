use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, mpsc};
use std::time::SystemTime;

use super::super::{MediaEntry, Shared, ledger::Ledger};
use cliptrim_media::imaging::FfmpegThumbnailService;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::settings::AppSettingsStore;

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "cliptrim-media-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shared_for_test(root: &Path, index_builder: IndexBuilder) -> Arc<Shared> {
    let paths = ClipTrimPaths::from_root(root.join("data"));
    paths.ensure_directories().unwrap();
    let settings = Arc::new(AppSettingsStore::new(paths.clone()));
    let locator = Arc::new(MediaToolLocator::create_default());
    let thumbs = FfmpegThumbnailService::with(
        Some(locator.clone()),
        Some(paths.cache_directory().join("thumb")),
        None,
    );
    Arc::new(Shared {
        paths: paths.clone(),
        settings,
        locator,
        services: None,
        thumbs,
        learning: std::sync::OnceLock::new(),
        learning_info: Mutex::new(crate::real::LearningInfoState::default()),
        ledger: Ledger::open(&paths),
        index_builder,
        watch_control: Arc::new(WatchControl::new()),
        st: Mutex::new(Default::default()),
        events: Mutex::new(VecDeque::new()),
        waker: Mutex::new(None),
        next_job: AtomicU64::new(0),
        shutdown: AtomicBool::new(false),
        wake: (Mutex::new(false), Condvar::new()),
        verify_queue: (Mutex::new(VecDeque::new()), Condvar::new()),
        active_verify: Mutex::new(None),
        export_gate: Mutex::new(()),
        preanalysis: crate::real::preanalysis::HighlightPreanalysis::disabled(),
        settings_dirty: AtomicBool::new(false),
        settings_gen: AtomicU64::new(0),
        settings_saved: AtomicU64::new(0),
        suggestion_epoch: AtomicU64::new(0),
    })
}

#[test]
fn chip_label_follows_typical_band() {
    assert_eq!(chip_label(48.0, Some((40, 55))), "いつもの切り方に近い");
    assert_eq!(chip_label(80.0, Some((40, 55))), "少し長めの提案");
    assert_eq!(chip_label(20.0, Some((40, 55))), "少し短めの提案");
    assert_eq!(chip_label(20.0, None), "いつもの切り方に近い");
    assert_eq!(frame_rate_label("240/1"), "240fps");
    assert_eq!(frame_rate_label("60000/1001"), "60fps");
    assert_eq!(frame_rate_label("0/0"), "");
}

#[test]
fn concurrent_index_calls_join_one_build() {
    let dir = TestDir::new("index-join");
    let recording = dir.0.join("a.mp4");
    std::fs::write(&recording, b"video").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let builder_count = count.clone();
    let builder: IndexBuilder = Arc::new(move |_| {
        builder_count.fetch_add(1, Ordering::SeqCst);
        let _ = started_tx.send(());
        // 負荷で joiner が間に合わずビルドが 2 回走ったときでも、2 回目は
        // 解除を待ち続けてテスト全体をハングさせないよう期限つきで待つ。
        let _ = release_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10));
        Err("test index".to_string())
    });
    let s = shared_for_test(&dir.0, builder);
    let (s_first, path_first) = (s.clone(), recording.clone());
    let first = std::thread::spawn(move || {
        ensure_index(&s_first, &path_first);
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let mut handles = Vec::new();
    let (join_tx, join_rx) = std::sync::mpsc::channel();
    for _ in 0..2 {
        let (s, path, tx) = (s.clone(), recording.clone(), join_tx.clone());
        handles.push(std::thread::spawn(move || {
            ensure_index_with_join(&s, &path, || tx.send(()).unwrap());
        }));
    }
    for _ in 0..2 {
        join_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    release_tx.send(()).unwrap();
    first.join().unwrap();
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn stale_index_result_is_not_written_after_file_replacement() {
    let dir = TestDir::new("index-stale");
    let recording = dir.0.join("a.mp4");
    std::fs::write(&recording, b"video").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let builder_count = count.clone();
    let (started, ready) = std::sync::mpsc::channel();
    let (release, proceed) = std::sync::mpsc::channel();
    let proceed = Mutex::new(proceed);
    let builder: IndexBuilder = Arc::new(move |_| {
        if builder_count.fetch_add(1, Ordering::SeqCst) == 0 {
            started.send(()).unwrap();
            proceed
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
        }
        Err("test index".to_string())
    });
    let s = shared_for_test(&dir.0, builder);
    let (s2, path) = (s.clone(), recording.clone());
    let handle = std::thread::spawn(move || {
        ensure_index(&s2, &path);
    });
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    std::fs::write(&recording, b"video-with-more-bytes").unwrap();
    release.send(()).unwrap();
    handle.join().unwrap();
    let st = s.st.lock().unwrap();
    let entry = st.media.get(&recording).unwrap();
    assert!(entry.index.is_none());
    assert!(entry.index_failed.is_none());
    drop(st);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn hover_neighborhood_is_capped_around_focus() {
    let bounds: Vec<i64> = (0..1000).map(|i| i * 10).collect();
    let middle = hover_neighborhood(&bounds, 5000);
    assert_eq!(middle.len(), HOVER_NEIGHBORHOOD);
    assert!(middle.contains(&5000));
    assert!(middle.first().copied().unwrap() <= 5000);
    assert!(middle.last().copied().unwrap() >= 5000);
    let edge = hover_neighborhood(&bounds, 0);
    assert_eq!(edge.len(), HOVER_NEIGHBORHOOD);
    assert_eq!(edge.first().copied(), Some(0));
}

#[test]
fn background_order_puts_current_next_and_visible_rows_first() {
    let listed = |index: usize, writing: bool| Listed {
        path: PathBuf::from(format!("r{index}.mp4")),
        file_name: format!("r{index}.mp4"),
        size: 1,
        last_write: cliptrim_core::Timestamp::from_system_time(SystemTime::UNIX_EPOCH),
        is_writing: writing,
    };
    let mut rows: Vec<Listed> = (0..20).map(|i| listed(i, false)).collect();
    rows[8].is_writing = true;
    let current = rows[7].path.clone();
    let order = background_order(&rows, Some(&current));
    assert_eq!(order[0], 7);
    assert_eq!(order[1], 9);
    let pos = |index: usize| order.iter().position(|i| *i == index).unwrap();
    assert!(pos(10) < pos(0));
    assert!(pos(18) < pos(6));
    assert_eq!(order.len(), rows.len());
    assert!(
        order
            .iter()
            .all(|index| rows[*index].is_writing || *index != 8)
    );
}

#[test]
fn completed_priority_rows_do_not_starve_later_row_work() {
    let listed = |index: usize| Listed {
        path: PathBuf::from(format!("r{index}.mp4")),
        file_name: format!("r{index}.mp4"),
        size: 1,
        last_write: cliptrim_core::Timestamp::from_system_time(SystemTime::UNIX_EPOCH),
        is_writing: false,
    };
    let rows: Vec<Listed> = (0..20).map(listed).collect();
    let current = rows[7].path.clone();
    let work = background_work_indices(&rows, Some(&current), |l| l.path == rows[18].path);
    assert_eq!(work, vec![18]);
}

#[test]
fn suggestion_publication_checks_model_and_recording_under_one_lock() {
    let dir = TestDir::new("stale-suggestion");
    let s = shared_for_test(&dir.0, default_index_builder());
    let path = dir.0.join("replay.mp4");
    std::fs::write(&path, b"one").unwrap();
    let SuggestionWork::Run(key) = s.with_media(&path, claim_suggestion) else {
        panic!("first claim")
    };
    assert_eq!(s.with_media(&path, claim_suggestion), SuggestionWork::Wait);
    let old = s.suggestion_epoch.fetch_add(1, Ordering::SeqCst);
    assert!(!apply_suggestion_if_current(
        &s,
        &path,
        key,
        old,
        |_| panic!("old model")
    ));
    assert!(apply_suggestion_if_current(&s, &path, key, old + 1, |m| {
        m.sug_done = true
    }));
    assert_eq!(s.with_media(&path, claim_suggestion), SuggestionWork::Done);
    std::fs::write(&path, b"replacement").unwrap();
    assert!(!apply_suggestion_if_current(
        &s,
        &path,
        key,
        old + 1,
        |_| panic!("old file")
    ));
}

#[test]
fn row_work_remaining_uses_cached_listing_key() {
    let dir = TestDir::new("row-work-cache");
    let s = shared_for_test(&dir.0, default_index_builder());
    let path = dir.0.join("missing.mp4");
    let row = Listed {
        path: path.clone(),
        file_name: "missing.mp4".into(),
        size: 123,
        last_write: cliptrim_core::Timestamp::from_system_time(SystemTime::UNIX_EPOCH),
        is_writing: false,
    };
    let key = (row.size, row.last_write.utc_ticks());
    s.st.lock().unwrap().media.insert(
        path,
        MediaEntry {
            key,
            probe_failed: true,
            ..Default::default()
        },
    );
    assert!(!row_work_remaining(&s, std::slice::from_ref(&row)));
}

fn packet_index_for_test(packets: usize) -> PacketIndex {
    use cliptrim_core::{
        PacketEntry, PacketFlags, PacketTrack, SourceIdentity, StreamDescriptor, StreamKind,
    };
    let descriptor = StreamDescriptor {
        index: 0,
        kind: StreamKind::Video,
        codec_name: "h264".to_string(),
        codec_tag: "avc1".to_string(),
        time_base: TimeBase::SECONDS,
        duration_ticks: Some(packets as i64),
        codec_config_hash: "test".to_string(),
        video: None,
        audio: None,
        language: None,
        handler_name: None,
        is_default: true,
    };
    let entries = (0..packets)
        .map(|ordinal| PacketEntry {
            ordinal: ordinal as i32,
            pts: ordinal as i64,
            dts: ordinal as i64,
            duration: 1,
            file_offset: ordinal as i64,
            size: 1,
            flags: PacketFlags::KEY.raw(),
        })
        .collect();
    PacketIndex::new(
        SourceIdentity {
            canonical_path: "test.mp4".to_string(),
            volume_serial: String::new(),
            file_id: String::new(),
            size: packets as i64,
            last_write_utc_ticks: 0,
            captured_at_utc_ticks: 0,
            sha256: String::new(),
        },
        vec![PacketTrack::new(descriptor, entries)],
        vec![0],
        TimeBase::SECONDS,
    )
    .unwrap()
}

#[test]
fn quick_signature_tracks_file_creation_and_growth() {
    let dir = TestDir::new("quick-signature");
    let empty = quick_signature(&dir.0);
    let file = dir.0.join("new.mp4");
    std::fs::write(&file, [1]).unwrap();
    let created = quick_signature(&dir.0);
    std::fs::write(&file, [1, 2]).unwrap();
    let grown = quick_signature(&dir.0);
    assert_ne!(empty, created);
    assert_ne!(created, grown);
}

#[test]
fn index_cache_evicts_old_entries_but_keeps_current_and_latest() {
    let dir = TestDir::new("index-cache");
    let s = shared_for_test(&dir.0, default_index_builder());
    let paths: Vec<PathBuf> = (0..3).map(|i| dir.0.join(format!("r{i}.mp4"))).collect();
    {
        let mut st = s.st.lock().unwrap();
        for path in &paths {
            st.media.insert(
                path.clone(),
                MediaEntry {
                    index: Some(Arc::new(packet_index_for_test(100))),
                    ..Default::default()
                },
            );
        }
        st.current = Some(paths[0].clone());
        st.index_recent = paths.iter().cloned().collect();
    }
    let packet_size = std::mem::size_of::<cliptrim_core::PacketEntry>();
    let limit = 100 * packet_size * 2 + 1;
    {
        let mut st = s.st.lock().unwrap();
        enforce_index_cache_limit(&mut st, limit);
    }
    let st = s.st.lock().unwrap();
    assert!(st.media[&paths[0]].index.is_some());
    assert!(st.media[&paths[1]].index.is_none());
    assert!(st.media[&paths[2]].index.is_some());
}

#[test]
fn image_cache_evicts_old_entries_but_keeps_current_and_latest() {
    let dir = TestDir::new("image-cache");
    let s = shared_for_test(&dir.0, default_index_builder());
    let image = || ThumbnailImage {
        width: 16,
        height: 16,
        bgra: vec![0u8; 16 * 16 * 4].into(),
    };
    let paths: Vec<PathBuf> = (0..3).map(|i| dir.0.join(format!("r{i}.mp4"))).collect();
    {
        let mut st = s.st.lock().unwrap();
        for path in &paths {
            st.media.insert(
                path.clone(),
                MediaEntry {
                    row_thumb: Some(image()),
                    row_thumb_tried: true,
                    ..Default::default()
                },
            );
        }
        st.current = Some(paths[0].clone());
        st.image_recent = paths.iter().cloned().collect();
    }
    let limit = 16 * 16 * 4 * 2 + 1;
    {
        let mut st = s.st.lock().unwrap();
        enforce_image_cache_limit(&mut st, limit);
    }
    let st = s.st.lock().unwrap();
    assert!(st.media[&paths[0]].row_thumb.is_some());
    assert!(st.media[&paths[1]].row_thumb.is_none());
    // 退避で tried は戻らない: 戻すと裏処理が再生成して別の行を退避させる
    // 巡回が起きる。取り直しは可視時の request_row_thumb だけが行う。
    assert!(st.media[&paths[1]].row_thumb_tried);
    assert!(st.media[&paths[2]].row_thumb.is_some());
}

#[test]
fn eviction_resets_strip_done_but_not_row_thumb_tried() {
    let dir = TestDir::new("evict-flags");
    let s = shared_for_test(&dir.0, default_index_builder());
    let image = || ThumbnailImage {
        width: 16,
        height: 16,
        bgra: vec![0u8; 16 * 16 * 4].into(),
    };
    let path = dir.0.join("r0.mp4");
    {
        let mut st = s.st.lock().unwrap();
        st.media.insert(
            path.clone(),
            MediaEntry {
                row_thumb: Some(image()),
                row_thumb_tried: true,
                strip: vec![TimelineThumbnail {
                    at: MediaTime::new(0, cliptrim_core::TimeBase::SECONDS),
                    image: image(),
                }],
                strip_done: true,
                ..Default::default()
            },
        );
    }
    {
        let mut st = s.st.lock().unwrap();
        enforce_image_cache_limit(&mut st, 1);
    }
    let st = s.st.lock().unwrap();
    let m = &st.media[&path];
    assert!(m.row_thumb.is_none() && m.strip.is_empty());
    assert!(m.row_thumb_tried, "行の絵は裏処理で再生成しない");
    assert!(
        !m.strip_done,
        "帯は可視トリガーで取り直せるよう未完了に戻す"
    );
}

#[test]
fn shared_strip_and_hover_pixels_are_counted_once() {
    let dir = TestDir::new("dedupe-bytes");
    let s = shared_for_test(&dir.0, default_index_builder());
    let img = ThumbnailImage {
        width: 16,
        height: 16,
        bgra: vec![0u8; 16 * 16 * 4].into(),
    };
    let mut entry = MediaEntry::default();
    // 帯とホバーで同じ Arc を共有する配置（perf#9 の運用どおり）。
    entry.strip.push(TimelineThumbnail {
        at: MediaTime::new(0, cliptrim_core::TimeBase::SECONDS),
        image: img.clone(),
    });
    entry.hover.insert(0, img.clone());
    entry.hover.insert(100, img);
    // 実体は 1 枚分だけ数える（3 か所に入っていても 16*16*4 の 1 回）。
    assert_eq!(entry_image_bytes(&entry), 16 * 16 * 4);
    let _ = s;
}
