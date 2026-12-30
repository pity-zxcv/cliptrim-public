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
    /// Confirmed beat/event markers on the output timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// Additional music/audio beds. These are independent of the video clips'
    /// game-audio policy and are mixed in the output-time coordinate system.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_tracks: Vec<AudioTrack>,
    /// Cut-crossing transitions keyed by the clip after which they start.
    /// A transition overlaps the end of that clip with the start of the next.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<TransitionEdge>,
    /// Lightweight synthesized one-shot sound effects on the output timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sfx_events: Vec<SfxEvent>,
    /// Vertical/horizontal delivery layout. Absent means the legacy horizontal
    /// full-frame output path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// Packet-copy smart rendering mode (`auto` / `off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_render: Option<SmartRender>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub output: OutputSettings,
    pub audio_policy: AudioPolicy,
    /// Output-wide color LUT, applied after per-clip LUTs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<Lut>,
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
    /// Hardware H.264 finishing mode. `speed` keeps the Phase 0 AMF
    /// transcoding/speed path; `quality` selects AMF quality/VBR settings.
    #[serde(default)]
    pub encoder_quality: EncoderQuality,
    /// Encoded luma/chroma bit depth. Version-1 documents that predate this
    /// field are 8-bit SDR BT.709 output.
    #[serde(default = "default_output_bit_depth")]
    pub bit_depth: u8,
    /// Output transfer function. `sdr` is BT.709; `pq` and `hlg` are BT.2020 HDR.
    #[serde(default)]
    pub transfer: OutputTransfer,
}

fn default_output_bit_depth() -> u8 {
    8
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            width: 2560,
            height: 1440,
            fps: RationalRate::FPS_60,
            codec: Codec::H264,
            bitrate: 24_000_000,
            encoder: EncoderKind::Hardware,
            encoder_quality: EncoderQuality::Speed,
            bit_depth: default_output_bit_depth(),
            transfer: OutputTransfer::Sdr,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum OutputTransfer {
    #[default]
    Sdr,
    Pq,
    Hlg,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EncoderKind {
    #[default]
    Hardware,
    Software,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EncoderQuality {
    #[default]
    Speed,
    Quality,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Codec {
    #[serde(rename = "h264")]
    H264,
    #[serde(rename = "hevc")]
    Hevc,
    #[serde(rename = "av1")]
    Av1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AudioPolicy {
    Mute,
    /// Keep source audio only where instantaneous speed is exactly 1.0;
    /// silence elsewhere.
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

fn default_audio_volume() -> f64 {
    1.0
}

/// A music/audio bed placed on the output timeline.
///
/// `start` is the output-timeline position. `sourceStart` is the position in
/// the audio file that is heard at `start`. The bed ends at the earliest of
/// its optional `duration`, the file end, and the output end; fade-out is
/// anchored to that effective end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrack {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub start: RationalTime,
    #[serde(default)]
    pub source_start: RationalTime,
    /// Optional output-duration trim. When absent, the bed runs until the file
    /// end or the output end, whichever comes first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<RationalTime>,
    #[serde(default = "default_audio_volume")]
    pub volume: f64,
    #[serde(default)]
    pub fade_in: RationalTime,
    #[serde(default)]
    pub fade_out: RationalTime,
    /// Simple output-timeline ducking regions. Inside a region the music gain
    /// is multiplied by `gain` (for example 0.25 under a kill sound).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ducking: Vec<DuckingRegion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuckingRegion {
    pub start: RationalTime,
    pub duration: RationalTime,
    pub gain: f64,
}

fn default_marker_weight() -> f64 {
    1.0
}

/// A confirmed output-timeline marker used for beat/event alignment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub id: String,
    pub at: RationalTime,
    pub kind: MarkerKind,
    #[serde(default = "default_marker_weight")]
    pub weight: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MarkerKind {
    Downbeat,
    Snare,
    BassDrop,
    Manual,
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
    /// Impact presets expanded by the renderer into per-tap transforms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    /// Reserved for motion-vector / learned frame interpolation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolate: Option<Interpolate>,
    /// Per-clip color LUT, applied before the project-wide LUT.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<Lut>,
    /// Reference to event/beat analysis produced by hl-analysis.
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
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Effect {
    /// Kill-event preset. `at` is a clip-local output time. The numeric
    /// punch/shake/flash fields are strength multipliers, while `intensity`
    /// scales the whole preset.
    Impact {
        #[serde(default)]
        at: RationalTime,
        punch: f64,
        #[serde(default)]
        punch_kind: PunchKind,
        shake: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shake_params: Option<ShakeParams>,
        flash: f64,
        intensity: f64,
        /// Radial zoom-blur strength multiplier, evaluated in source pixels.
        #[serde(default)]
        radial_blur: f64,
        /// Chromatic-aberration (RGB split) strength multiplier.
        #[serde(default)]
        chromatic_aberration: f64,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PunchKind {
    /// 3 output frames in and 4 output frames out.
    #[default]
    Impact,
    /// Slow push over one second, then hold for the rest of the clip.
    CinematicPush,
    /// Reserved for object tracking. Phase 1b rejects this variant.
    TrackPunch,
}

/// Deterministic shake generator parameters. `shake` on the parent effect is
/// an additional strength multiplier; these values define the base motion.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShakeParams {
    #[serde(default = "default_shake_seed")]
    pub seed: u64,
    #[serde(default = "default_shake_amplitude_px")]
    pub amplitude_px: f64,
    #[serde(default = "default_shake_frequency_hz")]
    pub frequency_hz: f64,
    #[serde(default = "default_shake_decay_seconds")]
    pub decay_seconds: f64,
    #[serde(default = "default_shake_x")]
    pub x: f64,
    #[serde(default = "default_shake_y")]
    pub y: f64,
    #[serde(default = "default_shake_rotation")]
    pub rotation: f64,
}

impl Default for ShakeParams {
    fn default() -> Self {
        Self {
            seed: default_shake_seed(),
            amplitude_px: default_shake_amplitude_px(),
            frequency_hz: default_shake_frequency_hz(),
            decay_seconds: default_shake_decay_seconds(),
            x: default_shake_x(),
            y: default_shake_y(),
            rotation: default_shake_rotation(),
        }
    }
}

fn default_shake_seed() -> u64 {
    0x5eed_5eed_5eed_5eed
}

fn default_shake_amplitude_px() -> f64 {
    20.0
}

fn default_shake_frequency_hz() -> f64 {
    12.0
}

fn default_shake_decay_seconds() -> f64 {
    0.5
}

fn default_shake_x() -> f64 {
    1.0
}

fn default_shake_y() -> f64 {
    0.65
}

fn default_shake_rotation() -> f64 {
    0.12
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
    #[serde(default = "default_lut_intensity")]
    pub intensity: f64,
}

fn default_lut_intensity() -> f64 {
    0.6
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisRef {
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DeliveryAspect {
    #[serde(rename = "16:9")]
    Wide16x9,
    #[serde(rename = "9:16")]
    Vertical9x16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryMode {
    /// Scale to cover the delivery frame and crop around the source center.
    CropCenter,
    /// Fit the sharp source frame in the center over a blurred cover background.
    FitOverBlur,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub aspect: DeliveryAspect,
    pub mode: DeliveryMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TransitionKind {
    /// Plain crossfade over the overlapping tail/head of adjacent clips.
    Crossfade,
    /// Crossfade plus a cut-crossing adjustment impact (flash/zoom/shake and
    /// optional radial blur / chromatic aberration).
    Impact,
}

fn default_transition_intensity() -> f64 {
    1.0
}

/// 区間プロキシ用の進行補正（監査 hl#21）。区間の幾何で計算した重み w に
/// `weight_scale * w + weight_offset` を適用すると、元のタイムラインでの
/// 位相（0..1）を再現できる。元の重なりが区間の端で切り詰められたときだけ付く。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TransitionSegmentProgress {
    pub weight_scale: f64,
    pub weight_offset: f64,
    /// 元の遷移の長さ（秒）。シェイクの時間基準は区間で切り詰められた
    /// duration ではなくこちらを使う。
    pub original_duration_seconds: f64,
}

/// A transition starts at the end of `after_clip_id` and overlaps that clip
/// with the next clip in the single video track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TransitionEdge {
    pub after_clip_id: String,
    pub kind: TransitionKind,
    pub duration: RationalTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_progress: Option<TransitionSegmentProgress>,
    #[serde(default)]
    pub punch: f64,
    #[serde(default)]
    pub shake: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shake_params: Option<ShakeParams>,
    #[serde(default)]
    pub flash: f64,
    #[serde(default = "default_transition_intensity")]
    pub intensity: f64,
    #[serde(default)]
    pub radial_blur: f64,
    #[serde(default)]
    pub chromatic_aberration: f64,
}

impl TransitionEdge {
    pub fn crossfade(after_clip_id: impl Into<String>, duration: RationalTime) -> Self {
        Self {
            after_clip_id: after_clip_id.into(),
            kind: TransitionKind::Crossfade,
            duration,
            punch: 0.0,
            shake: 0.0,
            shake_params: None,
            flash: 0.0,
            intensity: 1.0,
            radial_blur: 0.0,
            chromatic_aberration: 0.0,
            segment_progress: None,
        }
    }
}

impl TransitionEdge {
    /// 区間プロキシでは幾何で求めた重みを元の位相へ補正する（監査 hl#21）。
    pub fn corrected_weight(&self, base_weight: f64) -> f64 {
        match self.segment_progress {
            Some(progress) => base_weight * progress.weight_scale + progress.weight_offset,
            None => base_weight,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SfxKind {
    BassDrop,
    Whoosh,
}

fn default_sfx_gain() -> f64 {
    0.8
}

/// A deterministic synthesized one-shot at an output-timeline position.
/// The renderer generates these locally; no external copyrighted sample is used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SfxEvent {
    pub id: String,
    pub at: RationalTime,
    pub kind: SfxKind,
    #[serde(default = "default_sfx_gain")]
    pub gain: f64,
    /// Optional duration override. Defaults are chosen per synthesized kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<RationalTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SmartRender {
    /// Copy only ranges that satisfy every packet-copy prerequisite.
    Auto,
    /// Always use the normal full re-encode path.
    Off,
}

/// 出力に音声が載るかどうかの共有判定（監査 hl#18）。
/// ゲーム音を残す指定・音声トラック・効果音のどれかがあれば真。
/// 書き出し側の合成とプレビュー側の再生開始待ちで同じ規則を使う。
pub fn editlist_has_audio(edit: &EditList) -> bool {
    edit.project.audio_policy == AudioPolicy::Keep
        || !edit.audio_tracks.is_empty()
        || !edit.sfx_events.is_empty()
}

#[cfg(test)]
mod has_audio_tests {
    use super::*;

    fn minimal_edit() -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 12_000_000,
                    encoder: EncoderKind::Hardware,
                    encoder_quality: EncoderQuality::Speed,
                    bit_depth: 8,
                    transfer: OutputTransfer::Sdr,
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: Vec::new(),
            tracks: Vec::new(),
            markers: Vec::new(),
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn sfx_only_edit_counts_as_audible() {
        let mut edit = minimal_edit();
        assert!(!editlist_has_audio(&edit));
        edit.sfx_events.push(SfxEvent {
            id: "sfx-1".into(),
            at: RationalTime::ZERO,
            kind: SfxKind::BassDrop,
            gain: 1.0,
            duration: None,
        });
        assert!(editlist_has_audio(&edit));
    }
}
