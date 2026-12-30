use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::audio_mastering::AudioMasteringOptions;
use anyhow::Result;
use hl_editlist::{Clip, RationalRate, SmartRenderEvaluation};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum AmfPreset {
    TranscodingBalanced,
    #[default]
    TranscodingSpeed,
    TranscodingQuality,
    LowLatencySpeed,
}

impl AmfPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::TranscodingBalanced => "amf-transcoding-balanced",
            Self::TranscodingSpeed => "amf-transcoding-speed",
            Self::TranscodingQuality => "amf-transcoding-quality",
            Self::LowLatencySpeed => "amf-lowlatency-speed",
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct AmfEncoderStats {
    pub input_full_waits: u64,
    pub input_full_wait_seconds: f64,
    pub queue_blocked_seconds: f64,
    pub output_empty_polls: u64,
    pub max_in_flight: usize,
    pub runtime_version: String,
    pub readback: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VideoEncoderBackend {
    /// Prefer the direct AMF hardware encoder for supported H.264 output and
    /// fall back to Media Foundation when AMF is unavailable or unsupported.
    #[default]
    Auto,
    Mf,
    Amf,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EncoderAdapter {
    /// Use the rendering adapter for encoding. This is the stable production path.
    #[default]
    Auto,
    Dgpu,
    /// Experimental GPU-only cross-adapter transfer to the integrated GPU encoder.
    Igpu,
}

/// Cancellation callback checked at frame boundaries by the serial renderer.
/// It lives in RenderOptions so GUI, CLI, and MCP callers share the same render
/// loop instead of reimplementing render control. Parallel child processes do
/// not serialize this callback; callers that need cancellation use the serial
/// typed render path.
#[derive(Clone)]
pub struct RenderCancelCallback(pub Arc<dyn Fn() -> bool + Send + Sync>);

impl RenderCancelCallback {
    pub fn is_cancelled(&self) -> bool {
        (self.0)()
    }
}

impl std::fmt::Debug for RenderCancelCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RenderCancelCallback(..)")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenderOptions {
    pub frames_png_dir: Option<PathBuf>,
    pub png_every: usize,
    /// Internal proxy-render override applied after validating the authored EditList.
    /// The schema remains the authoritative full-output contract.
    pub output_size_override: Option<(u32, u32)>,
    /// Internal proxy-render fps override applied after validation.
    pub output_fps_override: Option<RationalRate>,
    /// 区間プロキシの元タイムライン上の開始秒（監査 hl#21）。音声床の
    /// フェード・ダッキングは絶対時刻で評価されるため、セグメント側は
    /// 時刻をずらさず、描画でこの分だけ戻す。全体出力では 0。
    #[serde(default)]
    pub output_time_offset_seconds: f64,
    /// Split supported constant-speed timelines into independent encode jobs,
    /// alternating hardware and software H.264 encoders, then packet-concatenate them.
    pub parallel_encode: bool,
    /// Number of parallel encode jobs. Values below 2 disable parallelism.
    pub parallel_segments: usize,
    /// Internal original clip source ranges used when a parallel split cuts
    /// through one clip. Temporal synthesis may sample across the artificial
    /// split boundary, but never across the true edit boundary.
    #[doc(hidden)]
    pub parallel_tap_source_ranges: HashMap<String, (f64, f64)>,
    /// Executable used for process-isolated parallel child renders. Library
    /// consumers normally leave this empty; the CLI and cargo integration tests
    /// resolve the hl-render binary automatically.
    #[doc(hidden)]
    pub parallel_child_exe: Option<PathBuf>,
    /// Video encoder implementation for full re-encode output. `auto` prefers
    /// direct AMF for supported hardware H.264 output and falls back to Media
    /// Foundation. Smart-render child pieces do not inherit this selection;
    /// they use Media Foundation so copied segments can keep one sample
    /// description.
    #[serde(default)]
    pub video_encoder_backend: VideoEncoderBackend,
    #[serde(default = "default_amf_queue_depth")]
    pub amf_queue_depth: usize,
    #[serde(default)]
    pub amf_preset: AmfPreset,
    /// Test-only fault injection for auto fallback verification.
    #[doc(hidden)]
    #[serde(default)]
    pub amf_force_init_failure: bool,
    /// Experimental encode adapter selection. `igpu` uses the cross-adapter
    /// copy path and falls back to the rendering adapter when unavailable.
    #[serde(default)]
    pub encoder_adapter: EncoderAdapter,
    /// Offline loudness normalization and true-peak limiting for the final
    /// mixed master bus. Enabled by default so GUI, CLI, and MCP exports share
    /// the same delivery-safe audio. Set enabled=false to preserve legacy clipping.
    #[serde(default)]
    pub audio_mastering: AudioMasteringOptions,
    /// Opt-in D3D11 timestamp-query and CPU stage profiling for performance
    /// measurements. Production rendering leaves this off because query
    /// retirement can add a small pipeline bubble on some drivers.
    #[serde(default)]
    pub profile_stages: bool,
    /// Optional cooperative cancellation. This function-valued field is not
    /// serialized into process-isolated parallel child renders.
    #[serde(skip)]
    pub cancel: Option<RenderCancelCallback>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            frames_png_dir: None,
            png_every: 30,
            output_size_override: None,
            output_fps_override: None,
            output_time_offset_seconds: 0.0,
            parallel_encode: false,
            parallel_segments: 2,
            parallel_tap_source_ranges: HashMap::new(),
            parallel_child_exe: None,
            video_encoder_backend: VideoEncoderBackend::Auto,
            amf_queue_depth: default_amf_queue_depth(),
            amf_preset: AmfPreset::TranscodingSpeed,
            amf_force_init_failure: false,
            encoder_adapter: EncoderAdapter::Auto,
            audio_mastering: AudioMasteringOptions::default(),
            profile_stages: false,
            cancel: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenderReport {
    pub output_path: String,
    pub frames: usize,
    pub output_duration_seconds: f64,
    pub elapsed_seconds: f64,
    pub realtime_multiplier: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub encoder_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amf_stats: Option<AmfEncoderStats>,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<ParallelRenderReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_render: Option<SmartRenderEvaluation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_profile: Option<crate::gpu_timing::RenderStageProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParallelRenderReport {
    pub segments: usize,
    pub segment_realtime_multipliers: Vec<f64>,
    pub segment_encoder_names: Vec<String>,
    pub mux_video_samples: usize,
    pub mux_audio_samples: usize,
    pub video_sample_descriptions: usize,
}

/// Coarse public render stages for GUI progress display. Compositing and
/// encode submission are interleaved inside the frame loop; `Encoding` begins
/// when all frames have been submitted and the encoder is drained/finalized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderStage {
    Preparation,
    Synthesis,
    Encoding,
    Mux,
    Validation,
}

/// Progress callback: `(completed_output_frames, expected_total_output_frames)`.
pub type RenderProgressCallback = Arc<dyn Fn(usize, usize) + Send + Sync>;

/// Coarse stage callback used by the typed render entry point.
pub type RenderStageCallback = Arc<dyn Fn(RenderStage) + Send + Sync>;

fn default_amf_queue_depth() -> usize {
    8
}

pub(crate) fn clip_output_frame_count(clip: &Clip, output_fps: f64) -> usize {
    let output_duration = clip
        .time_map
        .output_duration_for_source_duration(clip.source_range.duration.seconds());
    (output_duration * output_fps).round().max(1.0) as usize
}

/// Serial renderer callback used by pipeline strategies. Keeping this as a
/// function value prevents the parallel/smart strategies from depending on the
/// orchestrating render module.
pub(crate) type SerialRenderFn =
    fn(&Path, &Path, &Path, &RenderOptions, Option<RenderProgressCallback>) -> Result<RenderReport>;
