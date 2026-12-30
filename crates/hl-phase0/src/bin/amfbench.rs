use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::Parser;
use hl_render::amf::AmfPreset;
use hl_render::amfbench::{EncodeOnlyReport, run_encode_only};
use hl_render::gpu::AdapterSelection;
use serde::Serialize;

mod metrics {
    #![allow(dead_code)]
    include!("../metrics.rs");
}

#[derive(Parser)]
struct Args {
    #[arg(long)]
    output: Option<PathBuf>,
    #[arg(long, default_value_t = 600)]
    encode_frames: usize,
    #[arg(long, default_value_t = 3)]
    full_runs: usize,
    #[arg(long)]
    encode_only: bool,
    #[arg(long)]
    full_only: bool,
    /// Override the AMF preset/queue backend used for full-pipeline runs.
    #[arg(long)]
    amf_backend: Option<String>,
}

#[derive(Serialize)]
struct BenchFile {
    encode_only: Vec<EncodeOnlyReport>,
    encode_only_probes: Vec<serde_json::Value>,
    best_amf: Option<String>,
    full_pipeline: Vec<serde_json::Value>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let out = args.output.unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
            .join("ClipTrim-dev-artifacts")
            .join("amf-direct")
    });
    std::fs::create_dir_all(&out)?;
    let mut file = BenchFile {
        encode_only: vec![],
        encode_only_probes: vec![],
        best_amf: None,
        full_pipeline: vec![],
    };
    if !args.full_only {
        for (w, h, label) in [(1920, 1080, "1080p60"), (2560, 1440, "1440p60")] {
            let mp4 = out.join(format!("encode-mf-{label}.mp4"));
            let r = run_encode_only(
                "mf",
                AmfPreset::TranscodingBalanced,
                w,
                h,
                60,
                args.encode_frames,
                36_000_000,
                8,
                &mp4,
                AdapterSelection::Auto,
            )?;
            println!(
                "encode {} mf: {:.1}fps x{:.2}",
                label, r.encode_fps, r.realtime_multiplier
            );
            file.encode_only_probes.push(probe(&mp4)?);
            file.encode_only.push(r);
            for preset in [
                AmfPreset::TranscodingBalanced,
                AmfPreset::TranscodingSpeed,
                AmfPreset::LowLatencySpeed,
            ] {
                for q in [2usize, 4, 8, 16] {
                    let mp4 = out.join(format!("encode-{}-q{q}-{label}.mp4", preset.label()));
                    match run_encode_only(
                        "amf",
                        preset,
                        w,
                        h,
                        60,
                        args.encode_frames,
                        36_000_000,
                        q,
                        &mp4,
                        AdapterSelection::Auto,
                    ) {
                        Ok(r) => {
                            println!(
                                "encode {} {} q{}: {:.1}fps x{:.2} fullwaits={} maxq={:?}",
                                label,
                                preset.label(),
                                q,
                                r.encode_fps,
                                r.realtime_multiplier,
                                r.input_full_waits.unwrap_or(0),
                                r.max_in_flight
                            );
                            file.encode_only_probes.push(probe(&mp4)?);
                            file.encode_only.push(r);
                        }
                        Err(e) => {
                            eprintln!("encode {} {} q{} failed: {e:#}", label, preset.label(), q)
                        }
                    }
                }
            }
        }
    }
    let mut amf: Vec<_> = file
        .encode_only
        .iter()
        .filter(|r| r.backend.starts_with("amf-") && r.width == 1920)
        .collect();
    amf.sort_by(|a, b| b.encode_fps.total_cmp(&a.encode_fps));
    let best = args.amf_backend.clone().unwrap_or_else(|| {
        amf.first()
            .map(|r| r.backend.clone())
            .unwrap_or_else(|| "amf-transcoding-balanced-q8".into())
    });
    file.best_amf = Some(best.clone());
    if !args.encode_only {
        let exe = std::env::current_exe()?
            .parent()
            .unwrap()
            .join("hl-render.exe");
        if !exe.exists() {
            bail!("hl-render.exe not found beside amfbench: {}", exe.display())
        }
        let luid = hl_render::gpu::Gpu::create()?.luid_counter_fragment();
        for (label, edit) in [
            ("1080p60", "measure-1080p60.json"),
            ("1440p60", "measure-1440p60.json"),
        ] {
            let edit =
                PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unset")?)
                    .join("ClipTrim-dev-artifacts")
                    .join("phase4")
                    .join(edit);
            for backend in ["mf", &best] {
                for run in 1..=args.full_runs {
                    let mp4 = out.join(format!(
                        "full-{label}-{}-run{run}.mp4",
                        backend.replace('+', "_")
                    ));
                    let _ = std::fs::remove_file(&mp4);
                    let mut cmd = std::process::Command::new(&exe);
                    cmd.arg(&edit).arg("--output").arg(&mp4);
                    if backend == "mf" {
                        cmd.args(["--encoder-backend", "mf"]);
                    } else {
                        cmd.args(["--encoder-backend", "amf"]);
                        let without_q = backend.strip_prefix("amf-").unwrap_or(backend);
                        let pos = without_q.rfind("-q").unwrap_or(without_q.len());
                        let preset = without_q[..pos].to_string();
                        let q = without_q[pos + 2..].to_string();
                        cmd.args(["--amf-preset", &preset, "--amf-queue-depth", &q]);
                    }
                    let wall = Instant::now();
                    let child = cmd
                        .spawn()
                        .with_context(|| format!("run {}", exe.display()))?;
                    let sampler = metrics::GpuSampler::start_for_process(child.id(), luid.clone());
                    let output = child
                        .wait_with_output()
                        .with_context(|| format!("wait {}", exe.display()))?;
                    let gpu_stats = sampler.stop();
                    let elapsed = wall.elapsed().as_secs_f64();
                    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                    if !output.status.success() {
                        eprintln!(
                            "full {label} {backend} run{run} failed: {}",
                            String::from_utf8_lossy(&output.stderr)
                        );
                        eprintln!("{stdout}");
                        continue;
                    }
                    let report_line = stdout
                        .lines()
                        .find(|l| l.starts_with("report-json: "))
                        .unwrap_or("{}");
                    let report: serde_json::Value =
                        serde_json::from_str(report_line.trim_start_matches("report-json: "))
                            .unwrap_or_default();
                    let mult = 60.0 / elapsed;
                    println!("full {label} {backend} run{run}: {elapsed:.3}s x{mult:.2}");
                    let probe = probe(&mp4).unwrap_or_else(|_| serde_json::json!({}));
                    file.full_pipeline.push(serde_json::json!({"resolution":label,"backend":backend,"run":run,"wall_seconds":elapsed,"realtime_multiplier":mult,"report":report,"probe":probe,"gpu":gpu_stats,"output":mp4}));
                }
            }
        }
    }
    let path = out.join("amf-bench-report.json");
    std::fs::write(&path, serde_json::to_string_pretty(&file)?)?;
    println!("report: {}", path.display());
    Ok(())
}

fn probe(path: &PathBuf) -> Result<serde_json::Value> {
    let o=std::process::Command::new("ffprobe").args(["-v","error","-show_entries","stream=codec_name,profile,level,width,height,r_frame_rate,bit_rate,nb_frames,color_range,color_space,color_transfer,color_primaries:stream_tags","-of","json"]).arg(path).output()?;
    if !o.status.success() {
        bail!("ffprobe failed: {}", String::from_utf8_lossy(&o.stderr))
    }
    Ok(serde_json::from_slice(&o.stdout)?)
}
