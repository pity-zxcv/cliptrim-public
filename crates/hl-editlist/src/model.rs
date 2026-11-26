use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::rational::{RationalRate, RationalTime};
use crate::timemap::TimeMap;
use crate::weights::Weighting;

pub const SCHEMA_VERSION: u32 = 1;

/// Root document. This JSON is the single source of truth shared by GUI,
/// automation, and the headless renderer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditList {
    pub schema_version: u32,
    pub project: Project,
    pub sources: Vec<Source>,
    pub tracks: Vec<Track>,
    /// Reserved for vertical/horizontal delivery layouts. Phase 1 rejects it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// Reserved for packet-copy smart rendering. Phase 1 rejects it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_render: Option<SmartRender>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub output: OutputSettings,
    pub audio_policy: AudioPolicy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutputSettings {
    pub width: u32,
    pub height: u32,
    pub fps: RationalRate,
    pub codec: Codec,
    pub bitrate: u32,
    #[serde(default)]
    pub encoder: EncoderKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EncoderKind {
    #[default]
    Hardware,
    Software,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Codec {
    #[serde(rename = "h264")]
    H264,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AudioPolicy {
    Mute,
    /// Keep source audio only where instantaneous speed is exactly 1.0;
    /// silence elsewhere. Schema-level support only in Phase 1.
    Keep,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub id: String,
    pub path: String,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub duration: RationalTime,
    pub color_space: ColorSpace,
    pub source_type: SourceType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ColorSpace {
    Bt709Limited,
    Bt709Full,
    Bt2020Limited,
    Bt2020Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SourceType {
    LiveRecording,
    ReplayPov,
    ReplayFreeCamera,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub kind: TrackKind,
    pub clips: Vec<Clip>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TrackKind {
    Video,
}

/// A half-open source range `[start, start + duration)`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimeRange {
    pub start: RationalTime,
    pub duration: RationalTime,
}

impl TimeRange {
    pub fn end_seconds(self) -> f64 {
        self.start.seconds() + self.duration.seconds()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub id: String,
    pub source_id: String,
    pub source_range: TimeRange,
    pub time_map: TimeMap,
    pub frame_synthesis: FrameSynthesis,
    /// Reserved for impact/shake/flash presets. Phase 1 rejects non-empty use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    /// Reserved for motion-vector / learned frame interpolation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolate: Option<Interpolate>,
    /// Reserved for color LUTs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<Lut>,
    /// Reserved reference to event/beat analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_ref: Option<AnalysisRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum FrameSynthesis {
    Nearest,
    Blend2,
    Windowed {
        #[serde(rename = "blurAmount")]
        blur_amount: f64,
        weighting: Weighting,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Effect {
    Impact {
        punch: f64,
        shake: f64,
        flash: f64,
        intensity: f64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Interpolate {
    pub method: String,
    pub factor: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Lut {
    pub path: String,
    pub intensity: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisRef {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub aspect: String,
    pub mode: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SmartRender {
    pub enabled: bool,
}
