//! core に属する抽象型（C# `ClipTrim.Core.Abstractions` のデータ型部分）。
//! サービス契約（IMediaProbe・IPlaybackController 等の interface）は実装を持つ層
//! （media/storage/app）側の R3/R4 で trait として定義する。ここには引数と戻り値の
//! データ型だけを置く。

use serde::{Deserialize, Serialize};

use crate::eligibility::EligibilityResult;
use crate::identity::{SourceIdentity, Timestamp};
use crate::index::PacketIndex;
use crate::streams::StreamDescriptor;
use crate::time::TimeBase;

/// ffprobe による基本解析結果。索引作りより先に UI へ出せる情報だけを持つ。
#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub path: String,
    pub identity: SourceIdentity,
    pub streams: Vec<StreamDescriptor>,
    pub movie_time_base: TimeBase,
    pub eligibility: EligibilityResult,
    pub tool_name: String,
    pub tool_version: String,
}

impl ProbeResult {
    pub fn video(&self) -> Option<&StreamDescriptor> {
        self.streams.iter().find(|s| s.is_video())
    }

    pub fn audio_streams(&self) -> Vec<&StreamDescriptor> {
        self.streams.iter().filter(|s| s.is_audio()).collect()
    }
}

/// 索引そのものと、索引から判明した保存可否。
/// UI は保存可否をこの結果で決める。
#[derive(Debug)]
pub struct PacketIndexBuildOutcome {
    pub index: PacketIndex,
    pub eligibility: EligibilityResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlaybackState {
    Idle = 0,
    Loading = 1,
    Paused = 2,
    Playing = 3,
    Failed = 4,
    Disposed = 5,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackPosition {
    pub video_pts: i64,
    pub video_time_base: TimeBase,
    pub media_seconds: f64,
    pub is_playing: bool,
}

impl PlaybackPosition {
    pub fn video_seconds(&self) -> f64 {
        self.video_time_base.to_seconds(self.video_pts)
    }
}

/// 実際に使われているデコード方式（hwdec-current など）。GPU 選択の検証に使う。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackDiagnostics {
    pub hwdec_current: Option<String>,
    pub gpu_context: Option<String>,
    pub video_output: Option<String>,
    pub audio_device: Option<String>,
    pub mpv_version: Option<String>,
}

impl PlaybackDiagnostics {
    pub fn uses_hardware_decode(&self) -> bool {
        self.hwdec_current
            .as_deref()
            .map(|h| !h.is_empty() && !h.eq_ignore_ascii_case("no"))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThumbnailRequest {
    pub path: String,
    pub video_pts: i64,
    pub video_time_base: TimeBase,
    pub max_width: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThumbnailResult {
    pub bgra_pixels: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

impl ThumbnailResult {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaveformData {
    pub peaks: Vec<f32>,
    pub bucket_count: i32,
}

/// 同フォルダーの前後録画（ui-spec §3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingListItem {
    pub path: String,
    pub file_name: String,
    pub size: i64,
    pub last_write_time: Timestamp,
    pub is_writing: bool,
}

/// まとめて生成したサムネイル 1 件の結果。
/// `actual_video_pts` は実際に復号したフレームの PTS（要求 PTS と異なる場合がある）。
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbnailBatchItem {
    pub request: ThumbnailRequest,
    pub result: ThumbnailResult,
    pub actual_video_pts: i64,
    pub from_cache: bool,
    pub elapsed: std::time::Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailBatchProgress {
    pub completed: i32,
    pub total: i32,
}

/// ウィンドウのキャプション操作の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowChromeState {
    pub is_maximized: bool,
}
