use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use hl_render::amf::AmfPreset;
use hl_render::render::{
    EncoderAdapter, RenderOptions, VideoEncoderBackend, render_typed_editlist,
};

#[derive(Parser)]
#[command(about = "Render a highlight-editor JSON EditList headlessly")]
struct Args {
    /// Input EditList JSON.
    editlist: PathBuf,
    /// Output MP4 path. The file must not already exist.
    #[arg(short, long)]
    output: PathBuf,
    /// Directory for diagnostic PNG frames.
    #[arg(long)]
    frames_png: Option<PathBuf>,
    /// Write every Nth frame when --frames-png is used.
    #[arg(long, default_value_t = 30)]
    every: usize,
    /// Split supported constant-speed timelines across hardware and software H.264 encoders.
    /// Opt-in: about 15-20% faster in Phase 4 measurements, but a rare native access violation
    /// in the AMD/MF path is still unexplained, and HW/SW segments differ in quantization.
    #[arg(long, conflicts_with = "no_parallel_encode")]
    parallel_encode: bool,
    /// Force the serial path (the default; kept so existing scripts keep working).
    #[arg(long)]
    no_parallel_encode: bool,
    /// Number of timeline segments used with --parallel-encode.
    #[arg(long, default_value_t = 2)]
    parallel_segments: usize,
    /// Video encoder implementation for full re-encode output: auto (default), amf, or mf.
    /// Smart-render bridge/reencode pieces always use Media Foundation.
    #[arg(long = "encoder", alias = "encoder-backend", default_value = "auto")]
    encoder: String,
    /// Adapter used for AMF encoding: auto/dgpu (stable) or igpu (experimental cross-adapter).
    #[arg(long, default_value = "auto")]
    encoder_adapter: String,
    /// AMF usage/quality combination: transcoding-balanced, transcoding-speed, transcoding-quality, or lowlatency-speed.
    #[arg(long, default_value = "transcoding-speed")]
    amf_preset: String,
    /// Experimental AMF application-side input queue depth.
    #[arg(long, default_value_t = 8)]
    amf_queue_depth: usize,
    /// Record D3D11 timestamp-query and CPU stage timings in the report JSON.
    #[arg(long)]
    profile_stages: bool,
    /// Internal serialized RenderOptions used by process-isolated parallel child renders.
    #[arg(long, hide = true)]
    render_options_json: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let options = if let Some(path) = &args.render_options_json {
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text)?
    } else {
        RenderOptions {
            frames_png_dir: args.frames_png.clone(),
            png_every: args.every,
            parallel_encode: args.parallel_encode && !args.no_parallel_encode,
            parallel_segments: args.parallel_segments,
            ..RenderOptions::default()
        }
    };
    let mut options = options;
    if args.render_options_json.is_none() {
        options.video_encoder_backend = match args.encoder.as_str() {
            "mf" => VideoEncoderBackend::Mf,
            "amf" => VideoEncoderBackend::Amf,
            "auto" => VideoEncoderBackend::Auto,
            other => anyhow::bail!("unknown encoder {other}"),
        };
        options.amf_preset = match args.amf_preset.as_str() {
            "transcoding-balanced" => AmfPreset::TranscodingBalanced,
            "transcoding-speed" => AmfPreset::TranscodingSpeed,
            "transcoding-quality" => AmfPreset::TranscodingQuality,
            "lowlatency-speed" => AmfPreset::LowLatencySpeed,
            other => anyhow::bail!("unknown AMF preset {other}"),
        };
        options.amf_queue_depth = args.amf_queue_depth;
        options.encoder_adapter = match args.encoder_adapter.as_str() {
            "auto" => EncoderAdapter::Auto,
            "dgpu" => EncoderAdapter::Dgpu,
            "igpu" => EncoderAdapter::Igpu,
            other => anyhow::bail!("unknown encoder adapter {other}"),
        };
        options.profile_stages = args.profile_stages;
    }
    let edit_text = std::fs::read_to_string(&args.editlist)?;
    let editlist: hl_editlist::EditList = serde_json::from_str(&edit_text)?;
    let base_dir = args
        .editlist
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();
    let report = render_typed_editlist(&editlist, &base_dir, &args.output, &options)?;
    println!("output: {}", report.output_path);
    println!(
        "frames: {} ({:.3}s at {:.3}fps)",
        report.frames, report.output_duration_seconds, report.fps
    );
    println!(
        "elapsed: {:.3}s | realtime: {:.2}x | encoder: {}",
        report.elapsed_seconds, report.realtime_multiplier, report.encoder_name
    );
    for warning in &report.warnings {
        println!("warning: {warning}");
    }
    println!("report-json: {}", serde_json::to_string(&report)?);
    Ok(())
}
