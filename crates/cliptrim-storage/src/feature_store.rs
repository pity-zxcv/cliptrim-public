//! 基礎信号の保存（`learning/features/{sha256}.json` ＋ `.f32`）（C# `FeatureStore`）。
//!
//! メタ情報は JSON に、大きな数値配列は float32 リトルエンディアンの生配列（.f32）に
//! 分けて置く。`.json` は atomic_json 経由、`.f32` は書き込み後に rename で置換する。
//! 壊れた記録は例外にせず「無いもの」として扱う（I5: 学習は fail-open）。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, DateTimeOffset, SegmentGrid,
};

use crate::atomic_json;
use crate::learning_store::is_usable_key;
use crate::paths::ClipTrimPaths;
use crate::win32;

const CURRENT_SCHEMA_VERSION: i32 = BaseSignals::SCHEMA_VERSION;

/// 基礎信号の保存先（C# `FeatureStore`）。
pub struct FeatureStore {
    paths: ClipTrimPaths,
    gate: Mutex<()>,
}

impl FeatureStore {
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        fs::create_dir_all(paths.features_directory())?;
        Ok(Self {
            paths,
            gate: Mutex::new(()),
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    fn normalize_key(source_sha256: &str) -> String {
        if source_sha256.trim().is_empty() {
            "unknown".to_string()
        } else {
            source_sha256.to_lowercase()
        }
    }

    pub fn meta_path_of(paths: &ClipTrimPaths, source_sha256: &str) -> PathBuf {
        paths
            .features_directory()
            .join(format!("{}.json", Self::normalize_key(source_sha256)))
    }

    pub fn array_path_of(paths: &ClipTrimPaths, source_sha256: &str) -> PathBuf {
        paths
            .features_directory()
            .join(format!("{}.f32", Self::normalize_key(source_sha256)))
    }

    /// メタ JSON のパス。キーが使えないときは None。
    pub fn get_meta_path(&self, source_sha256: &str) -> Option<PathBuf> {
        if !is_usable_key(Some(source_sha256)) {
            return None;
        }
        Some(Self::meta_path_of(&self.paths, source_sha256))
    }

    /// メタと配列の両方があるか。
    pub fn exists(&self, source_sha256: &str) -> bool {
        let Some(meta) = self.get_meta_path(source_sha256) else {
            return false;
        };
        meta.exists() && array_sidecar(&meta).exists()
    }

    /// 基礎信号を書く。存在すれば置き換える。
    pub fn save(&self, source_sha256: &str, signals: &BaseSignals) -> io::Result<()> {
        if !is_usable_key(Some(source_sha256)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "保存先を決める SHA-256 が不正です",
            ));
        }
        let meta_path = Self::meta_path_of(&self.paths, source_sha256);
        let array_path = Self::array_path_of(&self.paths, source_sha256);
        let rows = flatten(signals);
        let _lock = self.gate.lock().unwrap();
        write_arrays(&array_path, &rows)?;
        let counts: Vec<i32> = rows.iter().map(|r| r.len() as i32).collect();
        atomic_json::write(&meta_path, &to_file(signals, &counts))
    }

    /// 基礎信号を読む。壊れている・欠けている場合は None（削除はしない）。
    pub fn try_load(&self, source_sha256: &str) -> Option<BaseSignals> {
        let meta_path = self.get_meta_path(source_sha256)?;
        let array_path = Self::array_path_of(&self.paths, source_sha256);
        let _lock = self.gate.lock().unwrap();
        if !meta_path.exists() || !array_path.exists() {
            return None;
        }
        let file: BaseSignalsFile = atomic_json::read(&meta_path).ok()??;
        if file.schema_version != CURRENT_SCHEMA_VERSION {
            return None;
        }
        try_build(&file, &array_path)
    }

    /// この録画の特徴を消す（除外・全消去）。
    pub fn delete(&self, source_sha256: &str) -> bool {
        let Some(meta_path) = self.get_meta_path(source_sha256) else {
            return false;
        };
        let array_path = Self::array_path_of(&self.paths, source_sha256);
        let _lock = self.gate.lock().unwrap();
        let mut removed = false;
        for path in [&meta_path, &array_path] {
            if path.exists() && fs::remove_file(path).is_ok() {
                removed = true;
            }
        }
        removed
    }

    /// 特徴をすべて消す（「学習データを消去」）。
    pub fn forget_all(&self) {
        let _lock = self.gate.lock().unwrap();
        let dir = self.paths.features_directory();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// 特徴の総量（バイト）。
    pub fn get_total_bytes(&self) -> i64 {
        let dir = self.paths.features_directory();
        let mut total = 0i64;
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    total += meta.len() as i64;
                }
            }
        }
        total
    }
}

fn array_sidecar(meta_path: &Path) -> PathBuf {
    meta_path.with_extension("f32")
}

/// 配列の並び（C# `Flatten` と同じ順）。順序を変えたら SchemaVersion を上げる。
fn flatten(signals: &BaseSignals) -> Vec<Vec<f32>> {
    let mut rows: Vec<Vec<f32>> = vec![
        signals.grid.points().iter().map(|&p| p as f32).collect(),
        signals
            .video
            .total_bytes
            .iter()
            .map(|&v| v as f32)
            .collect(),
        signals
            .video
            .key_frame_bytes
            .iter()
            .map(|&v| v as f32)
            .collect(),
        signals
            .video
            .max_frame_bytes
            .iter()
            .map(|&v| v as f32)
            .collect(),
        signals
            .video
            .frame_count
            .iter()
            .map(|&v| v as f32)
            .collect(),
    ];
    for track in &signals.audio {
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

/// .f32 配列を一時ファイル→rename で書く（読めない途中状態を残さない）。
fn write_arrays(path: &Path, rows: &[Vec<f32>]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp_path = PathBuf::from(format!(
        "{}.tmp-{}",
        path.to_string_lossy(),
        crate::pathutil::guid_n()
    ));
    let result = (|| {
        {
            let mut stream = atomic_json::open_temp_file_for_write(&temp_path)?;
            for row in rows {
                for &value in row {
                    stream.write_all(&value.to_le_bytes())?;
                }
            }
            stream.sync_disk()?;
        }
        // File.Move(overwrite: true) 相当（宛先があれば差し替え）。
        win32::move_file_overwrite(&temp_path, path)
    })();
    if temp_path.exists() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn to_file(signals: &BaseSignals, counts: &[i32]) -> BaseSignalsFile {
    let header = &signals.header;
    BaseSignalsFile {
        schema_version: CURRENT_SCHEMA_VERSION,
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        grid: Some(GridFile {
            point_count: signals.grid.points().len() as i32,
            segment_count: signals.grid.count() as i32,
        }),
        header: Some(HeaderFile {
            video_time_base_numerator: header.video_time_base_numerator,
            video_time_base_denominator: header.video_time_base_denominator,
            video_end_pts: header.video_end_pts.to_string(),
            file_name: Some(header.file_name.clone()),
            directory: Some(header.directory.clone()),
            width: header.width,
            height: header.height,
            frame_rate_numerator: header.frame_rate_numerator,
            frame_rate_denominator: header.frame_rate_denominator,
            captured_at: Some(header.captured_at.to_roundtrip_string()),
        }),
        video: Some(VideoFile {
            segment_count: signals.video.segment_count as i32,
        }),
        audio: Some(
            signals
                .audio
                .iter()
                .map(|t| AudioFile {
                    segment_count: t.segment_count as i32,
                    frame_count: t.frame_start_pts.len() as i32,
                    frame_length_pts: t.frame_length_pts.to_string(),
                })
                .collect(),
        ),
        counts: Some(counts.to_vec()),
    }
}

fn try_build(file: &BaseSignalsFile, array_path: &Path) -> Option<BaseSignals> {
    let counts = file.counts.as_ref()?;
    file.grid.as_ref()?;
    let header_file = file.header.as_ref()?;
    let video_file = file.video.as_ref()?;

    let mut total: usize = 0;
    for &count in counts {
        if count < 0 {
            return None;
        }
        total = total.checked_add(count as usize)?;
    }

    let mut all = vec![0f32; total];
    {
        let bytes = fs::read(array_path).ok()?;
        if bytes.len() != total * 4 {
            return None;
        }
        for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
            all[i] = f32::from_le_bytes(*chunk);
        }
    }

    let mut cursor = 0usize;
    let mut offsets = Vec::with_capacity(counts.len());
    for &count in counts {
        offsets.push(cursor);
        cursor += count as usize;
    }
    let mut index = 0usize;
    let mut take = |counts: &[i32]| -> Vec<f32> {
        let slice = all[offsets[index]..offsets[index] + counts[index] as usize].to_vec();
        index += 1;
        slice
    };

    let points: Vec<i64> = take(counts).iter().map(|&v| v as i64).collect();
    let video_total: Vec<i64> = take(counts).iter().map(|&v| v as i64).collect();
    let video_key: Vec<i64> = take(counts).iter().map(|&v| v as i64).collect();
    let video_max: Vec<i32> = take(counts).iter().map(|&v| v as i32).collect();
    let video_frames: Vec<i32> = take(counts).iter().map(|&v| v as i32).collect();

    let audio_files = file.audio.clone().unwrap_or_default();
    let mut audio = Vec::with_capacity(audio_files.len());
    for track in &audio_files {
        let packet_bytes: Vec<i64> = take(counts).iter().map(|&v| v as i64).collect();
        let frame_pts: Vec<i64> = take(counts).iter().map(|&v| v as i64).collect();
        let rms = take(counts);
        let peak = take(counts);
        let zcr = take(counts);
        let bands = take(counts);
        let flux = take(counts);
        audio.push(BaseSignalAudio {
            segment_count: track.segment_count.max(0) as usize,
            packet_bytes,
            frame_start_pts: frame_pts,
            frame_length_pts: parse_long(Some(&track.frame_length_pts)),
            rms_db: rms,
            peak,
            zero_crossing_rate: zcr,
            band_energy_db: bands,
            spectral_flux: flux,
        });
    }

    // グリッドは点列（点数 = セグメント数 + 1）から作り直す。端点は点列の両端。
    if points.len() < 2 {
        return None;
    }
    let grid = SegmentGrid::new(
        &points[1..points.len() - 1],
        points[0],
        points[points.len() - 1],
    );
    let header = BaseSignalHeader {
        video_time_base_numerator: header_file.video_time_base_numerator,
        video_time_base_denominator: header_file.video_time_base_denominator,
        video_end_pts: parse_long(Some(header_file.video_end_pts.as_str())),
        file_name: header_file.file_name.clone().unwrap_or_default(),
        directory: header_file.directory.clone().unwrap_or_default(),
        width: header_file.width,
        height: header_file.height,
        frame_rate_numerator: header_file.frame_rate_numerator,
        frame_rate_denominator: header_file.frame_rate_denominator,
        captured_at: header_file
            .captured_at
            .as_deref()
            .and_then(DateTimeOffset::parse)
            .unwrap_or(DateTimeOffset::MIN),
    };
    let video = BaseSignalVideo {
        segment_count: video_file.segment_count.max(0) as usize,
        total_bytes: video_total,
        key_frame_bytes: video_key,
        max_frame_bytes: video_max,
        frame_count: video_frames,
    };
    BaseSignals::new(grid, header, video, audio).ok()
}

fn parse_long(text: Option<&str>) -> i64 {
    text.and_then(|t| t.trim().parse::<i64>().ok()).unwrap_or(0)
}

// ---- 保存形式（C# の private DTO と同じ形）----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GridFile {
    point_count: i32,
    segment_count: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HeaderFile {
    video_time_base_numerator: i32,
    video_time_base_denominator: i32,
    video_end_pts: String,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    directory: Option<String>,
    width: i32,
    height: i32,
    frame_rate_numerator: i32,
    frame_rate_denominator: i32,
    #[serde(default)]
    captured_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VideoFile {
    segment_count: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AudioFile {
    segment_count: i32,
    frame_count: i32,
    frame_length_pts: String,
}

/// `features/*.json` の保存形式（メタのみ。数値は .f32 側）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct BaseSignalsFile {
    schema_version: i32,
    #[serde(default)]
    feature_schema_version: i32,
    #[serde(default)]
    grid: Option<GridFile>,
    #[serde(default)]
    header: Option<HeaderFile>,
    #[serde(default)]
    video: Option<VideoFile>,
    #[serde(default)]
    audio: Option<Vec<AudioFile>>,
    #[serde(default)]
    counts: Option<Vec<i32>>,
}
