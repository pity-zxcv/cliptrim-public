use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use hl_editlist::{Clip, RationalRate, SmartRenderEvaluation};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenderOptions {
    pub frames_png_dir: Option<PathBuf>,
    pub png_every: usize,
    /// Internal proxy-render override applied after validating the authored EditList.
    /// The schema remains the authoritative full-output contract.
    pub output_size_override: Option<(u32, u32)>,
    /// Internal proxy-render fps override applied after validation.
    pub output_fps_override: Option<RationalRate>,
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
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            frames_png_dir: None,
            png_every: 30,
            output_size_override: None,
            output_fps_override: None,
            parallel_encode: false,
            parallel_segments: 2,
            parallel_tap_source_ranges: HashMap::new(),
            parallel_child_exe: None,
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
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<ParallelRenderReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_render: Option<SmartRenderEvaluation>,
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

/// Progress callback: `(completed_output_frames, expected_total_output_frames)`.
pub type RenderProgressCallback = Arc<dyn Fn(usize, usize) + Send + Sync>;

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
