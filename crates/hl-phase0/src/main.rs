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
use hl_render::amf::AmfPreset;
use hl_render::gpu::{AdapterSelection, enumerate_adapters};
use windows::Win32::Foundation::LUID;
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
    /// Print DXGI hardware adapters and exit.
    #[arg(long)]
    list_adapters: bool,
    /// Run an encode-only synthetic-texture benchmark instead of the input pipeline.
    #[arg(long)]
    encode_only: Option<String>,
    /// Adapter for encode-only: auto, integrated, discrete, or luid:0xHIGH:0xLOW.
    #[arg(long, default_value = "auto")]
    adapter: String,
    #[arg(long, default_value_t = 2560)]
    encode_width: u32,
    #[arg(long, default_value_t = 1440)]
    encode_height: u32,
    #[arg(long, default_value_t = 60)]
    encode_fps: u32,
    #[arg(long, default_value_t = 600)]
    encode_frames: usize,
    #[arg(long, default_value_t = 36_000_000)]
    encode_bitrate: u32,
    #[arg(long, default_value = "transcoding-speed")]
    amf_preset: String,
    #[arg(long, default_value_t = 8)]
    amf_queue_depth: usize,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.enumerate_encoders {
        enumerate_encoders()?;
        return Ok(());
    }
    if args.list_adapters {
        for adapter in enumerate_adapters()? {
            println!(
                "{}: {} | luid 0x{:08x}/0x{:08x} | dedicated {:.1} MiB | shared {:.1} MiB",
                adapter.index,
                adapter.name,
                adapter.luid.HighPart as u32,
                adapter.luid.LowPart,
                adapter.dedicated_video_memory as f64 / 1_048_576.0,
                adapter.shared_system_memory as f64 / 1_048_576.0,
            );
        }
        return Ok(());
    }
    let output = args.output.clone().unwrap_or_else(default_artifact_dir);
    std::fs::create_dir_all(&output)?;
    if let Some(backend) = args.encode_only.as_deref() {
        if !args.inputs.is_empty() {
            bail!("encode-only mode does not take input files");
        }
        let adapter = parse_adapter_selection(&args.adapter)?;
        let preset = parse_amf_preset(&args.amf_preset)?;
        let encode_output = output.join(format!(
            "encode-only-{}-{}x{}-{}fps.mp4",
            backend, args.encode_width, args.encode_height, args.encode_fps
        ));
        let report = hl_render::amfbench::run_encode_only(
            backend,
            preset,
            args.encode_width,
            args.encode_height,
            args.encode_fps,
            args.encode_frames,
            args.encode_bitrate,
            args.amf_queue_depth,
            &encode_output,
            adapter,
        )?;
        let report_path = output.join("encode-only-report.json");
        std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)
            .with_context(|| format!("write {}", report_path.display()))?;
        println!("report: {}", report_path.display());
        println!("{}", serde_json::to_string(&report)?);
        return Ok(());
    }
    if args.inputs.is_empty() || args.inputs.len() > 3 {
        bail!("one to three input files are required");
    }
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

fn parse_amf_preset(text: &str) -> Result<AmfPreset> {
    match text {
        "transcoding-balanced" => Ok(AmfPreset::TranscodingBalanced),
        "transcoding-speed" => Ok(AmfPreset::TranscodingSpeed),
        "lowlatency-speed" => Ok(AmfPreset::LowLatencySpeed),
        other => bail!("unknown AMF preset {other}"),
    }
}

fn parse_adapter_selection(text: &str) -> Result<AdapterSelection> {
    match text {
        "auto" => Ok(AdapterSelection::Auto),
        "integrated" => Ok(AdapterSelection::Integrated),
        "discrete" => Ok(AdapterSelection::Discrete),
        _ => {
            let Some(rest) = text.strip_prefix("luid:") else {
                bail!("unknown adapter selection {text}");
            };
            let Some((high, low)) = rest.split_once(':') else {
                bail!("adapter LUID must be luid:0xHIGH:0xLOW");
            };
            Ok(AdapterSelection::Luid(LUID {
                HighPart: parse_u32(high)? as i32,
                LowPart: parse_u32(low)?,
            }))
        }
    }
}

fn parse_u32(text: &str) -> Result<u32> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).with_context(|| format!("parse hex integer {text}"))
    } else {
        text.parse::<u32>()
            .with_context(|| format!("parse integer {text}"))
    }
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
