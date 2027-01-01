//! 試験用の一時ディレクトリ（C# `IDisposable` の `_root` 相当）と共有ビルダー。
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals,
    DateTimeOffset as SignalDateTime, SegmentGrid,
};
use cliptrim_core::{ClipRangeSnapshot, SourceIdentity, Timestamp};
use cliptrim_storage::domain::{EditingSessionState, OutputReceipt, VerificationLevel};
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::learning_domain::{LearningExample, LearningRange};
use cliptrim_storage::paths::ClipTrimPaths;

pub struct TempRoot(pub PathBuf);

impl TempRoot {
    pub fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("cliptrim-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// C# 試験の `new ClipTrimPaths(Path.Combine(_root, "appdata"))` 相当。
pub fn app_paths(root: &TempRoot) -> ClipTrimPaths {
    let paths = ClipTrimPaths::from_root(root.join("appdata"));
    paths.ensure_directories().unwrap();
    paths
}

pub fn guid_d() -> String {
    uuid::Uuid::new_v4().hyphenated().to_string()
}

pub fn identity(path: &str) -> SourceIdentity {
    let now = Timestamp::from_utc_ticks(DateTimeOffset::utc_now().utc_ticks());
    SourceIdentity::new(path, "V1", "F1", 1000, now, now, "abc")
}

pub fn clip(
    id: &str,
    name: Option<&str>,
    rin: Option<&str>,
    rout: Option<&str>,
    s: Option<&str>,
    e: Option<&str>,
) -> ClipRangeSnapshot {
    ClipRangeSnapshot {
        id: id.to_string(),
        name: name.map(str::to_string),
        requested_in_pts: rin.map(str::to_string),
        requested_out_pts: rout.map(str::to_string),
        start_pts: s.map(str::to_string),
        end_pts: e.map(str::to_string),
        origin: None,
        suggestion_id: None,
        review: None,
    }
}

pub fn session_state(source_path: &str, playhead: i64) -> EditingSessionState {
    EditingSessionState {
        source_path: source_path.to_string(),
        source: identity(source_path),
        clips: vec![clip(
            &guid_d(),
            Some("名前"),
            Some("100"),
            Some("200"),
            Some("0"),
            Some("128"),
        )],
        target_clip_id: None,
        playhead_pts: playhead,
        zoom: 2.5,
        saved_at: DateTimeOffset::utc_now(),
        schema_version: 1,
    }
}

pub fn sha(fill: char) -> String {
    fill.to_string().repeat(64)
}

pub fn learning_example(sha256: &str, ranges: Vec<LearningRange>) -> LearningExample {
    LearningExample {
        seconds_per_tick: None,
        source_sha256: sha256.into(),
        file_name: "Replay.mp4".into(),
        directory: "D:\\obs".into(),
        profile_key: "D:\\obs|Replay *".into(),
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        kept_ranges: ranges,
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: DateTimeOffset::from_unix_ms_utc(1_762_536_943_000),
        updated_at: DateTimeOffset::from_unix_ms_utc(1_762_968_000_000),
    }
}

/// FailureRecoveryTests の `CreateSignals`（2 セグメント）相当。
pub fn signals() -> BaseSignals {
    let grid = SegmentGrid::new(&[16_000], 0, 32_000);
    let video = BaseSignalVideo {
        segment_count: 2,
        total_bytes: vec![1000, 1001],
        key_frame_bytes: vec![0, 100],
        max_frame_bytes: vec![500, 501],
        frame_count: vec![250, 250],
    };
    let frames = 8;
    let audio = vec![BaseSignalAudio {
        segment_count: 2,
        packet_bytes: vec![400, 401],
        frame_start_pts: (0..frames).map(|i| i as i64 * 768).collect(),
        frame_length_pts: 768,
        rms_db: (0..frames).map(|i| -30f32 + i as f32).collect(),
        peak: (0..frames).map(|i| 0.1f32 * i as f32).collect(),
        zero_crossing_rate: vec![0.05f32; frames as usize],
        band_energy_db: vec![0f32; frames as usize * BaseSignalAudio::BAND_COUNT],
        spectral_flux: (0..frames).map(|i| 0.01f32 * i as f32).collect(),
    }];
    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: 15_360,
        video_end_pts: 32_000,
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

pub fn receipt(output_path: &str, committed_at: DateTimeOffset) -> OutputReceipt {
    receipt_for(uuid::Uuid::new_v4(), output_path, committed_at)
}

pub fn receipt_for(
    range_id: uuid::Uuid,
    output_path: &str,
    committed_at: DateTimeOffset,
) -> OutputReceipt {
    OutputReceipt {
        range_id,
        output_path: output_path.to_string(),
        volume_serial: "V".into(),
        file_id: "F".into(),
        sha256: sha('a'),
        size: 1024,
        plan_id: format!("plan-{}", range_id.simple()),
        edit_revision: 1,
        committed_at,
        verified_level: VerificationLevel::Standard,
        verified: true,
        source_sha256: sha('b'),
    }
}
