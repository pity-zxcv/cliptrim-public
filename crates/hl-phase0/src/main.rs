mod bench;
mod blend;
mod decoder;
mod encoder;
mod gpu;
mod input;
mod metrics;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Parser;

use crate::input::VideoInput;

#[derive(Parser)]
#[command(about = "Phase 0 GPU pipeline throughput benchmark")]
struct Args {
    /// Input replay files. All files must be 240 fps for blend stages.
    inputs: Vec<PathBuf>,
    /// Iterations per file and stage.
    #[arg(long, default_value_t = 3)]
    runs: usize,
    /// Artifact output directory.
    #[arg(long)]
    output: Option<PathBuf>,
    /// Limit decoded input frames; intended only for smoke tests.
    #[arg(long)]
    max_frames: Option<usize>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.inputs.len() != 3 {
        bail!("exactly three input files are required");
    }
    let output = args.output.unwrap_or_else(default_artifact_dir);
    std::fs::create_dir_all(&output)?;
    let mut inputs = Vec::new();
    for path in &args.inputs {
        let input = VideoInput::open(path)?;
        println!(
            "probe: {} | {} {} | {}x{} {:.3}fps | {} frames {:.3}s | {:.1}Mbps | GOP mean {:.1} max {} | audio {}",
            input.path.display(),
            input.codec.name(),
            input.codec.profile(),
            input.width,
            input.height,
            input.fps,
            input.frame_count,
            input.duration_seconds,
            input.bitrate_mbps,
            input.gop_mean_frames,
            input.gop_max_frames,
            input.audio_track_count,
        );
        inputs.push(input);
    }
    let report = bench::run_all(&inputs, args.runs, &output, args.max_frames)?;
    let report_path = output.join("phase0-report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)
        .with_context(|| format!("write {}", report_path.display()))?;
    println!("report: {}", report_path.display());
    println!("adapter: {}", report.adapter);
    println!("decoder: {}", report.decoder);
    for run in &report.runs {
        println!(
            "{} {} iter{} {}: {:.1}fps x{:.2} cpu {:.1}% err={}",
            run.stage,
            std::path::Path::new(&run.file)
                .file_name()
                .unwrap()
                .to_string_lossy(),
            run.iteration,
            run.configuration,
            run.processing_fps,
            run.realtime_multiplier,
            run.cpu_percent_of_one_core,
            run.error.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

fn default_artifact_dir() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    local.join("ClipTrim-dev-artifacts").join("phase0")
}
