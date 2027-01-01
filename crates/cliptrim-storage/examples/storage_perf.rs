//! storage の実データ・合成データ計測用（P3）。
//! 使い方: `storage_perf <データルート> [real|synthetic|all]`

use std::hint::black_box;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals,
    DateTimeOffset as SignalDateTime, SegmentGrid,
};
use cliptrim_storage::atomic_json;
use cliptrim_storage::cache::CacheManager;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{LearningExample, LearningRange};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::session::SessionStore;
use serde::Serialize;

#[derive(Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
struct BenchJson {
    schema_version: i32,
    source_sha256: String,
    file_name: String,
    directory: String,
    kept_ranges: Vec<String>,
    updated_at: String,
    flag: bool,
}

fn bench_json() -> BenchJson {
    BenchJson {
        schema_version: 1,
        source_sha256: sha(0),
        file_name: "Replay 2026-11-25 12-00-00.mp4".into(),
        directory: "D:\\obs".into(),
        kept_ranges: vec!["720000-1180000".into()],
        updated_at: "2026-11-25T12:00:00.0000000+00:00".into(),
        flag: true,
    }
}

#[derive(Default)]
struct Stats {
    samples: Vec<f64>,
}

impl Stats {
    fn push(&mut self, elapsed_ms: f64) {
        self.samples.push(elapsed_ms);
    }

    fn print(&self, label: &str) {
        let mut sorted = self.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        let median = sorted[sorted.len() / 2];
        println!(
            "{label}: n={} mean={mean:.3}ms median={median:.3}ms min={:.3}ms max={:.3}ms values={}",
            sorted.len(),
            sorted[0],
            sorted[sorted.len() - 1],
            sorted
                .iter()
                .map(|v| format!("{v:.1}"))
                .collect::<Vec<_>>()
                .join(",")
        );
    }
}

fn measure(label: &str, iterations: usize, mut body: impl FnMut(usize)) -> Stats {
    let mut stats = Stats::default();
    for iteration in 0..iterations {
        let started = Instant::now();
        body(iteration);
        stats.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    stats.print(label);
    stats
}

fn sha(index: usize) -> String {
    format!("{index:064x}")
}

fn example(index: usize) -> LearningExample {
    LearningExample {
        seconds_per_tick: None,
        source_sha256: sha(index),
        file_name: format!("Replay 2026-11-25 12-{index:02}-00.mp4"),
        directory: "D:\\obs".into(),
        profile_key: "D:\\obs|Replay *".into(),
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        kept_ranges: vec![LearningRange::new(720_000, 1_180_000)],
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: DateTimeOffset::from_unix_ms_utc(1_762_536_943_000),
        updated_at: DateTimeOffset::from_unix_ms_utc(1_762_968_000_000 + index as i64),
    }
}

fn signals(segments: usize, frames: usize) -> BaseSignals {
    let boundaries: Vec<i64> = (1..segments).map(|i| i as i64 * 16_000).collect();
    let grid = SegmentGrid::new(&boundaries, 0, segments as i64 * 16_000);
    let video = BaseSignalVideo {
        segment_count: segments,
        total_bytes: (0..segments).map(|i| 1000 + i as i64).collect(),
        key_frame_bytes: (0..segments).map(|i| 100 * i as i64).collect(),
        max_frame_bytes: (0..segments).map(|i| 500 + i as i32).collect(),
        frame_count: (0..segments).map(|_| 250).collect(),
    };
    let audio = vec![BaseSignalAudio {
        segment_count: segments,
        packet_bytes: (0..segments).map(|i| 400 + i as i64).collect(),
        frame_start_pts: (0..frames).map(|i| i as i64 * 768).collect(),
        frame_length_pts: 768,
        rms_db: (0..frames).map(|i| -30f32 + (i % 40) as f32).collect(),
        peak: (0..frames).map(|i| 0.1f32 * (i % 10) as f32).collect(),
        zero_crossing_rate: (0..frames).map(|_| 0.05f32).collect(),
        band_energy_db: (0..frames * BaseSignalAudio::BAND_COUNT)
            .map(|i| -40f32 + (i % 7) as f32)
            .collect(),
        spectral_flux: (0..frames).map(|i| 0.01f32 * (i % 12) as f32).collect(),
    }];
    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: 15_360,
        video_end_pts: segments as i64 * 16_000,
        file_name: "Replay.mp4".into(),
        directory: "D:\\obs".into(),
        width: 2560,
        height: 1440,
        frame_rate_numerator: 240,
        frame_rate_denominator: 1,
        captured_at: SignalDateTime::from_unix_ms_utc(1_762_536_943_000),
    };
    BaseSignals::new(grid, header, video, audio).unwrap()
}

fn scan_current(dir: &Path) -> (usize, u64) {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.push(path);
                }
            }
        }
    }
    let mut bytes = 0u64;
    for path in &files {
        if let Ok(meta) = std::fs::metadata(path) {
            bytes += meta.len();
        }
    }
    (files.len(), bytes)
}

fn scan_single_metadata(dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Ok(meta) = std::fs::metadata(&path) {
                    if meta.is_dir() {
                        stack.push(path);
                    } else {
                        count += 1;
                        bytes += meta.len();
                    }
                }
            }
        }
    }
    (count, bytes)
}

fn scan_direntry_metadata(dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    stack.push(path);
                } else if let Ok(meta) = entry.metadata() {
                    count += 1;
                    bytes += meta.len();
                }
            }
        }
    }
    (count, bytes)
}

fn bench_real(root: &Path) {
    let paths = ClipTrimPaths::from_root(root);
    let cache_dir = paths.cache_directory().clone();
    measure("prototype scan current shape", 7, |_| {
        black_box(scan_current(&cache_dir));
    });
    measure("prototype scan single metadata", 7, |_| {
        black_box(scan_single_metadata(&cache_dir));
    });
    measure("prototype scan direntry metadata", 7, |_| {
        black_box(scan_direntry_metadata(&cache_dir));
    });
    let cache = CacheManager::new(paths.clone(), CacheManager::DEFAULT_LIMIT_BYTES).unwrap();
    measure("real cache get_total_bytes", 7, |_| {
        black_box(cache.get_total_bytes());
    });
    measure("real cache enforce_limit", 7, |_| {
        black_box(cache.enforce_limit());
    });
    measure("real cache try_put_128b", 10, |i| {
        black_box(
            cache
                .try_put("index", &format!("p3-probe-{i}.bin"), &[7u8; 128])
                .unwrap(),
        );
    });

    let receipts = OutputReceiptStore::new(paths.clone()).unwrap();
    measure("real receipts load_all", 15, |_| {
        black_box(receipts.load_all().len());
    });
    let receipt_paths: Vec<_> = std::fs::read_dir(paths.receipts_directory())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().map(|e| e == "json").unwrap_or(false))
        .collect();
    measure("prototype receipts atomic read value", 15, |_| {
        let mut count = 0usize;
        for path in &receipt_paths {
            if let Ok(Some(value)) = atomic_json::read::<serde_json::Value>(path) {
                count += value.as_object().map(|o| o.len()).unwrap_or(0);
            }
        }
        black_box(count);
    });
    measure("prototype receipts from_slice value", 15, |_| {
        let mut count = 0usize;
        for path in &receipt_paths {
            if let Ok(bytes) = std::fs::read(path) {
                let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) {
                    count += value.as_object().map(|o| o.len()).unwrap_or(0);
                }
            }
        }
        black_box(count);
    });
    measure("prototype receipts parallel from_slice", 15, |_| {
        let chunk_count = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4)
            .min(4);
        let chunk_size = receipt_paths.len().div_ceil(chunk_count);
        let mut count = 0usize;
        std::thread::scope(|scope| {
            let handles: Vec<_> = receipt_paths
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut local = 0usize;
                        for path in chunk {
                            if let Ok(bytes) = std::fs::read(path) {
                                let body =
                                    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
                                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body)
                                {
                                    local += value.as_object().map(|o| o.len()).unwrap_or(0);
                                }
                            }
                        }
                        local
                    })
                })
                .collect();
            for handle in handles {
                count += handle.join().unwrap();
            }
        });
        black_box(count);
    });
    let sessions = SessionStore::new(paths.clone()).unwrap();
    measure("real sessions load_recent", 15, |_| {
        black_box(sessions.load_recent(10).len());
    });
}

fn populate_synthetic(paths: &ClipTrimPaths, count: usize) {
    let examples = LearningExampleStore::new(paths.clone()).unwrap();
    let features = FeatureStore::new(paths.clone()).unwrap();
    for index in 0..count {
        let key = sha(index);
        if examples.try_load(&key).is_none() {
            examples.save(&example(index)).unwrap();
        }
        if !features.exists(&key) {
            features.save(&key, &signals(96, 3_000)).unwrap();
        }
    }
}

fn write_arrays_current(path: &Path, rows: &[Vec<f32>]) {
    {
        let mut file = std::fs::File::create(path).unwrap();
        for row in rows {
            for &value in row {
                file.write_all(&value.to_le_bytes()).unwrap();
            }
        }
        file.sync_all().unwrap();
    }
    std::fs::remove_file(path).unwrap();
}

fn write_arrays_buffered(path: &Path, rows: &[Vec<f32>]) {
    let total = rows.iter().map(Vec::len).sum::<usize>();
    let mut bytes = Vec::with_capacity(total * 4);
    for row in rows {
        for &value in row {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    {
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
    }
    std::fs::remove_file(path).unwrap();
}

fn flatten_rows(data: &BaseSignals) -> Vec<Vec<f32>> {
    let mut rows: Vec<Vec<f32>> = vec![
        data.grid.points().iter().map(|&p| p as f32).collect(),
        data.video.total_bytes.iter().map(|&v| v as f32).collect(),
        data.video
            .key_frame_bytes
            .iter()
            .map(|&v| v as f32)
            .collect(),
        data.video
            .max_frame_bytes
            .iter()
            .map(|&v| v as f32)
            .collect(),
        data.video.frame_count.iter().map(|&v| v as f32).collect(),
    ];
    for track in &data.audio {
        rows.push(track.packet_bytes.iter().map(|&v| v as f32).collect());
        rows.push(track.frame_start_pts.iter().map(|&v| v as f32).collect());
        rows.push(track.rms_db.clone());
        rows.push(track.peak.clone());
        rows.push(track.zero_crossing_rate.clone());
        rows.push(track.band_energy_db.clone());
        rows.push(track.spectral_flux.clone());
    }
    rows
}

fn convert_current_shape(bytes: &[u8], counts: &[usize]) -> usize {
    let total = counts.iter().sum::<usize>();
    let mut all = vec![0f32; total];
    for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        all[i] = f32::from_le_bytes(*chunk);
    }
    let mut cursor = 0usize;
    let mut converted = 0usize;
    for &count in counts {
        let row = all[cursor..cursor + count].to_vec();
        converted += row.iter().map(|&v| v as i64 as usize).sum::<usize>();
        cursor += count;
    }
    converted
}

fn convert_direct_shape(bytes: &[u8], counts: &[usize]) -> usize {
    let chunks = bytes.as_chunks::<4>().0;
    let mut cursor = 0usize;
    let mut converted = 0usize;
    for &count in counts {
        let mut row = Vec::with_capacity(count);
        row.extend(
            chunks[cursor..cursor + count]
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk)),
        );
        converted += row.iter().map(|&v| v as i64 as usize).sum::<usize>();
        cursor += count;
    }
    converted
}

fn bench_synthetic(root: &Path, count: usize) {
    let paths = ClipTrimPaths::from_root(root);
    paths.ensure_directories().unwrap();
    println!("synthetic populate: count={count}");
    let populate_started = Instant::now();
    populate_synthetic(&paths, count);
    println!(
        "synthetic populate elapsed: {:.3}ms",
        populate_started.elapsed().as_secs_f64() * 1000.0
    );

    let examples = LearningExampleStore::new(paths.clone()).unwrap();
    let features = FeatureStore::new(paths.clone()).unwrap();
    let keys: Vec<String> = (0..count).map(sha).collect();

    let write_data = signals(96, 3_000);
    let rows = flatten_rows(&write_data);
    let write_path = root.join("bench-array.f32");
    measure("prototype array write per-float", 8, |_| {
        write_arrays_current(&write_path, &rows);
    });
    measure("prototype array write buffered", 8, |_| {
        write_arrays_buffered(&write_path, &rows);
    });

    let array_path = FeatureStore::array_path_of(&paths, &sha(0));
    let array_bytes = std::fs::read(array_path).unwrap();
    let counts: Vec<usize> = rows.iter().map(Vec::len).collect();
    measure("prototype array convert current x100", 10, |_| {
        for _ in 0..100 {
            black_box(convert_current_shape(&array_bytes, &counts));
        }
    });
    measure("prototype array convert direct x100", 10, |_| {
        for _ in 0..100 {
            black_box(convert_direct_shape(&array_bytes, &counts));
        }
    });

    measure("synthetic examples load_all x100", 15, |_| {
        black_box(examples.load_all().len());
    });
    measure("synthetic feature try_load one", 30, |i| {
        black_box(features.try_load(&keys[i % keys.len()]).unwrap());
    });
    measure("synthetic eval pair load x100", 10, |_| {
        let mut loaded = 0usize;
        for example in examples.load_all() {
            if features.try_load(&example.source_sha256).is_some() {
                loaded += 1;
            }
        }
        black_box(loaded);
    });
    measure("synthetic feature save one", 8, |i| {
        let key = format!("{:064x}", 10_000 + i);
        let data = signals(96, 3_000);
        features.save(&key, &data).unwrap();
    });

    let one = bench_json();
    measure("atomic_json serialize example x1000", 10, |_| {
        for _ in 0..1000 {
            black_box(atomic_json::serialize(&one));
        }
    });
    let write_path = root.join("bench-atomic.json");
    measure("atomic_json write small", 20, |_| {
        atomic_json::write(&write_path, &one).unwrap();
    });
    let _ = std::fs::remove_file(write_path);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(root) = args.next() else {
        eprintln!("usage: storage_perf <data-root> [real|synthetic|all] [count]");
        std::process::exit(2);
    };
    let mode = args.next().unwrap_or_else(|| "all".to_string());
    let count = args
        .next()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100);
    let root = Path::new(&root);
    if mode == "real" || mode == "all" {
        bench_real(root);
    }
    if mode == "synthetic" || mode == "all" {
        let synthetic_root = std::env::temp_dir().join("cliptrim-storage-perf-data");
        std::fs::create_dir_all(&synthetic_root).unwrap();
        println!("synthetic root: {}", synthetic_root.display());
        bench_synthetic(&synthetic_root, count);
    }
}
