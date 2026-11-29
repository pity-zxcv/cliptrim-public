use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisDocument {
    pub schema_version: u32,
    pub media: MediaInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioAnalysis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoAnalysis>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<AnalysisEvent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub path: String,
    pub file_size: u64,
    pub duration_seconds: f64,
    pub container: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoMediaInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioMediaInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoMediaInfo {
    pub codec: String,
    pub profile: String,
    pub bit_depth: u8,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frame_count: usize,
    pub bitrate_mbps: f64,
    pub gop_mean_frames: f64,
    pub gop_max_frames: u32,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    pub color_range: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioMediaInfo {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub duration_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioAnalysis {
    pub sample_rate: u32,
    pub channels: u32,
    pub duration_seconds: f64,
    pub envelope: Envelope,
    pub onset_strength: SignalSeries,
    pub onsets: Vec<AudioOnset>,
    pub tempo: TempoEstimate,
    pub beats: Vec<Beat>,
    pub downbeats: Vec<Beat>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub hop_seconds: f64,
    pub rms: Vec<f32>,
    pub peak: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalSeries {
    pub hop_seconds: f64,
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOnset {
    pub time: f64,
    pub strength: f64,
    pub spectral_centroid_hz: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub band_fractions: Vec<f64>,
    #[serde(default)]
    pub attack_ratio: f64,
    #[serde(default)]
    pub peak_rms: f64,
    #[serde(default)]
    pub decay_50ms: f64,
    #[serde(default)]
    pub decay_150ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub band_flux_fractions: Vec<f64>,
    #[serde(default)]
    pub spectral_flatness: f64,
    #[serde(default)]
    pub spectral_peak_hz: f64,
    #[serde(default)]
    pub spectral_peak_fraction: f64,
    #[serde(default)]
    pub duration_ms: f64,
    #[serde(default)]
    pub attack_time_ms: f64,
    #[serde(default)]
    pub tone_pair_score: f64,
    #[serde(default)]
    pub hit_template_correlation: f64,
    #[serde(default)]
    pub kill_template_correlation: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoEstimate {
    pub bpm: f64,
    pub confidence: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Beat {
    pub time: f64,
    pub strength: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_index: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoAnalysis {
    pub sample_fps: f64,
    pub sample_width: u32,
    pub sample_height: u32,
    pub analyzed_frame_count: usize,
    pub motion: Vec<MotionSample>,
    pub scene_changes: Vec<SceneChange>,
    pub roi_summary: RoiSummary,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionSample {
    pub time: f64,
    pub value: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneChange {
    pub time: f64,
    pub score: f64,
    pub confidence: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiSummary {
    pub kill_feed: NormalizedRoi,
    pub bottom_hud: NormalizedRoi,
    pub kill_feed_candidate_count: usize,
    /// キルフィード検出画像が全画面から切り出したソース領域。
    /// 古いキャッシュや全画面画像だけの入力では None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_feed_source_roi: Option<NormalizedRoi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_feed_frame_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_feed_frame_height: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedRoi {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisEvent {
    pub time: f64,
    #[serde(rename = "type")]
    pub kind: String,
    pub confidence: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_frame_path: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub details: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug)]
pub struct AnalyzeOptions {
    pub sample_fps: f64,
    pub max_duration_seconds: Option<f64>,
    pub sample_width: u32,
    pub evidence_dir: Option<PathBuf>,
    pub source_type: Option<String>,
}

impl AnalyzeOptions {
    /// ハイライトエディタが映像素材へ使う条件。保存後解析も同じ条件にして cache key を共有する。
    pub fn highlight_video() -> Self {
        Self {
            sample_fps: 4.0,
            max_duration_seconds: None,
            sample_width: 160,
            evidence_dir: None,
            source_type: Some("replayPov".into()),
        }
    }
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self {
            sample_fps: 4.0,
            max_duration_seconds: None,
            sample_width: 160,
            evidence_dir: None,
            source_type: None,
        }
    }
}
