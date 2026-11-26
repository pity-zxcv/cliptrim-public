use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::blend::{Blender, PreparedFrame};
use crate::decoder::{DecodedFrame, Decoder};
use crate::encoder::{Nv12Converter, Nv12Encoder};
use crate::gpu::Gpu;
use crate::input::VideoInput;
use crate::metrics::{GpuSampler, GpuStats, logical_cpus, process_time_100ns};

#[derive(Serialize)]
pub struct BenchReport {
    pub adapter: String,
    pub decoder: String,
    pub decoder_gpu_accepted: bool,
    pub generated_at: String,
    pub inputs: Vec<InputReport>,
    pub runs: Vec<RunReport>,
}

#[derive(Serialize)]
pub struct InputReport {
    pub file: String,
    pub codec: String,
    pub profile: String,
    pub bit_depth: u8,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frames: usize,
    pub duration_seconds: f64,
    pub bitrate_mbps: f64,
    pub gop_mean_frames: f64,
    pub gop_max_frames: u32,
    pub audio_tracks: usize,
}

#[derive(Serialize)]
pub struct RunReport {
    pub stage: String,
    pub file: String,
    pub iteration: usize,
    pub configuration: String,
    pub status: String,
    pub error: Option<String>,
    pub elapsed_seconds: f64,
    pub input_frames: usize,
    pub output_frames: usize,
    pub processing_fps: f64,
    pub realtime_multiplier: f64,
    pub cpu_percent_of_one_core: f64,
    pub cpu_percent_of_system: f64,
    pub gpu: GpuStats,
    pub copy_inputs: u64,
    pub direct_inputs: u64,
    pub output_path: Option<String>,
}

struct Outcome {
    input_frames: usize,
    output_frames: usize,
    copy_inputs: u64,
    direct_inputs: u64,
    output_path: Option<PathBuf>,
}

pub fn run_all(
    inputs: &[VideoInput],
    iterations: usize,
    artifact_dir: &Path,
    max_frames: Option<usize>,
) -> Result<BenchReport> {
    let gpu = Gpu::create()?;
    let probe_decoder = Decoder::new(
        &gpu,
        &inputs[0].codec,
        inputs[0].width,
        inputs[0].height,
        inputs[0].fps.round().max(1.0) as u32,
    )?;
    let mut report = BenchReport {
        adapter: gpu.adapter_name.clone(),
        decoder: probe_decoder.name.clone(),
        decoder_gpu_accepted: probe_decoder.gpu_accepted,
        generated_at: chrono_like_now(),
        inputs: inputs.iter().map(input_report).collect(),
        runs: Vec::new(),
    };
    let encoders = ["hevc", "h264"];
    let resolutions = [
        (inputs[0].width, inputs[0].height, "native"),
        (1920, 1080, "1080p"),
    ];
    for input in inputs {
        for iteration in 0..iterations {
            report.runs.push(measure(
                &gpu,
                input,
                iteration,
                "A",
                "decode-only",
                artifact_dir,
                |g, i, _| run_decode_only(g, i, false, max_frames),
            ));
            report.runs.push(measure(
                &gpu,
                input,
                iteration,
                "D",
                "decode-readback",
                artifact_dir,
                |g, i, _| run_decode_only(g, i, true, max_frames),
            ));
            report.runs.push(measure(
                &gpu,
                input,
                iteration,
                "B",
                "240-to-60-4tap-blend",
                artifact_dir,
                |g, i, _| run_blend(g, i, None, max_frames),
            ));
            for codec in encoders {
                for (w, h, label) in resolutions {
                    let config = format!("{codec}-{w}x{h}p60-{label}");
                    let out = artifact_dir.join(format!(
                        "{}-{}-{}-iter{}.mp4",
                        input
                            .path
                            .file_stem()
                            .unwrap()
                            .to_string_lossy()
                            .replace(' ', "_"),
                        codec,
                        label,
                        iteration + 1
                    ));
                    let _ = std::fs::remove_file(&out);
                    report.runs.push(measure(
                        &gpu,
                        input,
                        iteration,
                        "C",
                        &config,
                        artifact_dir,
                        |g, i, dir| {
                            run_blend(g, i, Some((codec, w, h, out.clone(), dir)), max_frames)
                        },
                    ));
                }
            }
        }
    }
    Ok(report)
}

fn measure(
    gpu: &Gpu,
    input: &VideoInput,
    iteration: usize,
    stage: &str,
    configuration: &str,
    artifact_dir: &Path,
    f: impl FnOnce(&Gpu, &VideoInput, &Path) -> Result<Outcome>,
) -> RunReport {
    let wall = Instant::now();
    let cpu0 = process_time_100ns();
    let sampler = GpuSampler::start(gpu.luid_counter_fragment());
    let result = f(gpu, input, artifact_dir);
    let gpu_stats = sampler.stop();
    let elapsed = wall.elapsed().as_secs_f64();
    let cpu_delta = (process_time_100ns().saturating_sub(cpu0)) as f64 / 10_000_000.0;
    let cpu_percent = if elapsed > 0.0 {
        cpu_delta / elapsed * 100.0
    } else {
        0.0
    };
    let cpus = logical_cpus();
    match result {
        Ok(o) => {
            let basis = if stage == "A" || stage == "D" {
                o.input_frames
            } else {
                o.output_frames
            };
            let target_fps = if stage == "A" || stage == "D" {
                input.fps
            } else {
                60.0
            };
            let fps = if elapsed > 0.0 {
                basis as f64 / elapsed
            } else {
                0.0
            };
            RunReport {
                stage: stage.to_string(),
                file: input.path.to_string_lossy().to_string(),
                iteration: iteration + 1,
                configuration: configuration.to_string(),
                status: "ok".to_string(),
                error: None,
                elapsed_seconds: elapsed,
                input_frames: o.input_frames,
                output_frames: o.output_frames,
                processing_fps: fps,
                realtime_multiplier: if target_fps > 0.0 {
                    fps / target_fps
                } else {
                    0.0
                },
                cpu_percent_of_one_core: cpu_percent,
                cpu_percent_of_system: cpu_percent / cpus,
                gpu: gpu_stats,
                copy_inputs: o.copy_inputs,
                direct_inputs: o.direct_inputs,
                output_path: o.output_path.map(|p| p.to_string_lossy().to_string()),
            }
        }
        Err(e) => RunReport {
            stage: stage.to_string(),
            file: input.path.to_string_lossy().to_string(),
            iteration: iteration + 1,
            configuration: configuration.to_string(),
            status: "error".to_string(),
            error: Some(format!("{e:#}")),
            elapsed_seconds: elapsed,
            input_frames: 0,
            output_frames: 0,
            processing_fps: 0.0,
            realtime_multiplier: 0.0,
            cpu_percent_of_one_core: cpu_percent,
            cpu_percent_of_system: cpu_percent / cpus,
            gpu: gpu_stats,
            copy_inputs: 0,
            direct_inputs: 0,
            output_path: None,
        },
    }
}

fn run_decode_only(
    gpu: &Gpu,
    input: &VideoInput,
    readback: bool,
    max_frames: Option<usize>,
) -> Result<Outcome> {
    if !input.codec.length_size().is_multiple_of(1) {
        bail!("invalid codec");
    }
    let mut readbacker = if readback {
        Some(Readback::new(gpu, input.width, input.height)?)
    } else {
        None
    };
    let mut count = 0usize;
    decode_frames(gpu, input, max_frames, |frame| {
        count += 1;
        if let Some(r) = readbacker.as_mut() {
            r.read(gpu, &frame)?;
        }
        Ok(())
    })?;
    Ok(Outcome {
        input_frames: count,
        output_frames: 0,
        copy_inputs: 0,
        direct_inputs: 0,
        output_path: None,
    })
}

fn run_blend(
    gpu: &Gpu,
    input: &VideoInput,
    encode: Option<(&str, u32, u32, PathBuf, &Path)>,
    max_frames: Option<usize>,
) -> Result<Outcome> {
    let group = (input.fps / 60.0).round() as usize;
    if group != 4 {
        bail!(
            "this implementation's fixed 4-tap shader requires a 240 fps input; actual fps {:.3}",
            input.fps
        );
    }
    let mut blender = Blender::new(gpu, input.width, input.height)?;
    let mut encoder_state = if let Some((codec, w, h, path, artifact_dir)) = encode {
        let converter = Nv12Converter::new(
            gpu,
            &blender.float_texture,
            (input.width, input.height),
            (w, h),
        )?;
        let bitrate = if codec == "hevc" {
            24_000_000
        } else {
            36_000_000
        };
        let encoder = Nv12Encoder::new(gpu, &path, codec, w, h, bitrate)?;
        Some((converter, encoder, path, artifact_dir.to_path_buf()))
    } else {
        None
    };
    let mut pending: BTreeMap<i64, PreparedFrame> = BTreeMap::new();
    let mut input_count = 0usize;
    let mut output_count = 0usize;
    let mut png_saved = false;
    decode_frames(gpu, input, max_frames, |frame| {
        input_count += 1;
        let pts = unsafe { frame.sample.GetSampleTime() }.unwrap_or(input_count as i64);
        let prepared = blender.prepare(gpu, frame)?;
        pending.insert(pts, prepared);
        while pending.len() >= 4 {
            let keys: Vec<i64> = pending.keys().copied().take(4).collect();
            let mut group_frames = Vec::new();
            for k in keys {
                if let Some(f) = pending.remove(&k) {
                    group_frames.push(f);
                }
            }
            if group_frames.len() != 4 {
                bail!("missing blend input frames");
            }
            blender.blend4(gpu, &group_frames)?;
            output_count += 1;
            if let Some((converter, encoder, _, artifact_dir)) = encoder_state.as_mut() {
                let nv12 = converter.convert(gpu)?;
                if !png_saved && output_count == 30 {
                    let png = artifact_dir.join(format!(
                        "{}-frame30.png",
                        input
                            .path
                            .file_stem()
                            .unwrap()
                            .to_string_lossy()
                            .replace(' ', "_")
                    ));
                    save_nv12_png(gpu, &nv12, &png)?;
                    png_saved = true;
                }
                encoder.write_frame(&nv12)?;
            }
        }
        Ok(())
    })?;
    if !pending.is_empty() {
        bail!("{} unpaired frames remained after drain", pending.len());
    }
    let output_path = if let Some((_, encoder, path, _)) = encoder_state {
        let written = output_count;
        encoder.finalize()?;
        validate_output(input, &path, written, max_frames)?;
        Some(path)
    } else {
        None
    };
    Ok(Outcome {
        input_frames: input_count,
        output_frames: output_count,
        copy_inputs: blender.copy_inputs,
        direct_inputs: blender.direct_inputs,
        output_path,
    })
}

fn decode_frames(
    gpu: &Gpu,
    input: &VideoInput,
    max_frames: Option<usize>,
    mut on_frame: impl FnMut(DecodedFrame) -> Result<()>,
) -> Result<()> {
    let _ = gpu;
    let decoder = Decoder::new(
        gpu,
        &input.codec,
        input.width,
        input.height,
        input.fps.round().max(1.0) as u32,
    )?;
    let mut file = File::open(&input.path)?;
    let mut read_buf = Vec::new();
    let mut packet = Vec::new();
    let sample_count = max_frames
        .unwrap_or(input.frame_count)
        .min(input.frame_count);
    for ordinal in 0..sample_count {
        let (pts, dur) =
            input.read_annexb_packet(&mut file, ordinal, &mut read_buf, &mut packet)?;
        let sample =
            decoder.make_sample(&packet, input.time_to_100ns(pts), input.time_to_100ns(dur))?;
        loop {
            if decoder.process_input(&sample)? {
                break;
            }
            receive_available(&decoder, &mut on_frame)?;
        }
        receive_available(&decoder, &mut on_frame)?;
    }
    decoder.drain();
    for _ in 0..10_000 {
        match decoder.receive()? {
            Some(frame) => on_frame(frame)?,
            None => break,
        }
    }
    Ok(())
}

fn receive_available(
    decoder: &Decoder,
    on_frame: &mut impl FnMut(DecodedFrame) -> Result<()>,
) -> Result<()> {
    for _ in 0..64 {
        match decoder.receive()? {
            Some(frame) => on_frame(frame)?,
            None => return Ok(()),
        }
    }
    Ok(())
}

struct Readback {
    copies: Vec<ID3D11Texture2D>,
    staging: ID3D11Texture2D,
    index: usize,
}

impl Readback {
    fn new(gpu: &Gpu, width: u32, height: u32) -> Result<Self> {
        {
            let mut copies = Vec::new();
            for _ in 0..4 {
                copies.push(create_texture(
                    gpu,
                    width,
                    height,
                    D3D11_USAGE_DEFAULT,
                    0,
                    0,
                )?);
            }
            let staging = create_texture(
                gpu,
                width,
                height,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?;
            Ok(Self {
                copies,
                staging,
                index: 0,
            })
        }
    }

    fn read(&mut self, gpu: &Gpu, frame: &DecodedFrame) -> Result<()> {
        unsafe {
            let copy = &self.copies[self.index % self.copies.len()];
            self.index += 1;
            gpu.context.CopySubresourceRegion(
                copy,
                0,
                0,
                0,
                0,
                &frame.texture,
                frame.subresource,
                None,
            );
            gpu.context.CopyResource(&self.staging, copy);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("readback Map")?;
            let _ = mapped.RowPitch;
            gpu.context.Unmap(&self.staging, 0);
            Ok(())
        }
    }
}

fn create_texture(
    gpu: &Gpu,
    width: u32,
    height: u32,
    usage: D3D11_USAGE,
    bind: u32,
    cpu: u32,
) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut texture = None;
        gpu.device
            .CreateTexture2D(&desc, None, Some(&mut texture))?;
        texture.ok_or_else(|| anyhow!("CreateTexture2D returned none"))
    }
}

fn save_nv12_png(gpu: &Gpu, texture: &ID3D11Texture2D, path: &Path) -> Result<()> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let staging = create_texture(
            gpu,
            desc.Width,
            desc.Height,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        gpu.context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let w = desc.Width as usize;
        let h = desc.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let base = mapped.pData.cast::<u8>();
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let yy = *base.add(y * pitch + x) as f32;
                let uvx = x / 2 * 2;
                let uvy = h + y / 2;
                let u = *base.add(uvy * pitch + uvx) as f32 - 128.0;
                let v = *base.add(uvy * pitch + uvx + 1) as f32 - 128.0;
                let c = 1.164 * (yy - 16.0);
                let r = (c + 1.5748 * v).clamp(0.0, 255.0) as u8;
                let g = (c - 0.1873 * u - 0.4681 * v).clamp(0.0, 255.0) as u8;
                let b = (c + 1.8556 * u).clamp(0.0, 255.0) as u8;
                let p = (y * w + x) * 3;
                rgb[p] = r;
                rgb[p + 1] = g;
                rgb[p + 2] = b;
            }
        }
        gpu.context.Unmap(&staging, 0);
        let file = File::create(path)?;
        let mut encoder = png::Encoder::new(file, desc.Width, desc.Height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgb)?;
        Ok(())
    }
}

fn validate_output(
    input: &VideoInput,
    path: &Path,
    expected_frames: usize,
    max_frames: Option<usize>,
) -> Result<()> {
    let out = VideoInput::open(path).context("encoded output cannot be probed")?;
    if out.frame_count != expected_frames {
        bail!(
            "encoded frame count {} != expected {}",
            out.frame_count,
            expected_frames
        );
    }
    let measured_input_frames = max_frames
        .unwrap_or(input.frame_count)
        .min(input.frame_count);
    let expected_duration = measured_input_frames as f64 / input.fps;
    if (out.duration_seconds - expected_duration).abs() > 0.2 {
        bail!(
            "encoded duration {:.3} != expected {:.3}",
            out.duration_seconds,
            expected_duration
        );
    }
    Ok(())
}

fn input_report(input: &VideoInput) -> InputReport {
    InputReport {
        file: input.path.to_string_lossy().to_string(),
        codec: input.codec.name().to_string(),
        profile: input.codec.profile().to_string(),
        bit_depth: input.codec.bit_depth(),
        width: input.width,
        height: input.height,
        fps: input.fps,
        frames: input.frame_count,
        duration_seconds: input.duration_seconds,
        bitrate_mbps: input.bitrate_mbps,
        gop_mean_frames: input.gop_mean_frames,
        gop_max_frames: input.gop_max_frames,
        audio_tracks: input.audio_track_count,
    }
}

fn chrono_like_now() -> String {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => format!("unix-{}", d.as_secs()),
        Err(_) => "unknown".to_string(),
    }
}
