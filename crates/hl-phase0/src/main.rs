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
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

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
    /// Print registered video encoders and exit.
    #[arg(long)]
    enumerate_encoders: bool,
    /// Benchmark matrix: original, extended, or software-only.
    #[arg(long, default_value = "original")]
    suite: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.enumerate_encoders {
        enumerate_encoders()?;
        return Ok(());
    }
    if args.inputs.is_empty() || args.inputs.len() > 3 {
        bail!("one to three input files are required");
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
    let suite = match args.suite.as_str() {
        "original" | "extended" | "software" => args.suite.as_str(),
        other => bail!("unknown suite {other}; expected original, extended, or software"),
    };
    let report = bench::run_all(&inputs, args.runs, &output, args.max_frames, suite)?;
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

fn enumerate_encoders() -> Result<()> {
    unsafe {
        for subtype in [MFVideoFormat_H264, MFVideoFormat_HEVC] {
            for (label, flags) in [
                ("sync", MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0),
                ("async", MFT_ENUM_FLAG_ASYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0),
                (
                    "hardware",
                    MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_LOCALMFT.0,
                ),
                ("all", MFT_ENUM_FLAG_ALL.0 | MFT_ENUM_FLAG_LOCALMFT.0),
            ] {
                let input = MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: MFVideoFormat_NV12,
                };
                let output = MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: subtype,
                };
                let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count = 0u32;
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    MFT_ENUM_FLAG(flags),
                    Some(&input),
                    Some(&output),
                    &mut activates,
                    &mut count,
                )?;
                println!(
                    "{} {} count={}",
                    if subtype == MFVideoFormat_H264 {
                        "h264"
                    } else {
                        "hevc"
                    },
                    label,
                    count
                );
                if !activates.is_null() {
                    for i in 0..count as usize {
                        if let Some(act) = std::ptr::read(activates.add(i)) {
                            let name = act
                                .GetStringLength(&MFT_FRIENDLY_NAME_Attribute)
                                .ok()
                                .and_then(|len| {
                                    let mut b = vec![0u16; len as usize + 1];
                                    act.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut b, None)
                                        .ok()
                                        .map(|_| String::from_utf16_lossy(&b[..len as usize]))
                                })
                                .unwrap_or_else(|| "unknown".into());
                            let flags_attr =
                                act.GetUINT32(&MF_TRANSFORM_FLAGS_Attribute).unwrap_or(0);
                            let clsid = act
                                .GetGUID(&MFT_TRANSFORM_CLSID_Attribute)
                                .map(|g| format!("{g:?}"))
                                .unwrap_or_else(|_| "no-clsid".into());
                            let asynced = act.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0);
                            let d3d = act.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0);
                            println!(
                                "  {name} flags=0x{flags_attr:x} async={asynced} d3d11={d3d} clsid={clsid}"
                            );
                        }
                    }
                    CoTaskMemFree(Some(activates as *const _));
                }
            }
        }
    }
    Ok(())
}
