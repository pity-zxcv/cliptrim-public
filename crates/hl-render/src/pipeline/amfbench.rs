//! Encode-only AMF/MF benchmark support used by `hl-phase0`.
//! Pixel generation and texture upload happen before the timed region; the
//! measured loop only submits existing GPU NV12 textures and finalizes.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow};
use serde::Serialize;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::amf::{AmfEncoderSettings, AmfH264Encoder, AmfPreset};
use crate::encoder::{Nv12Encoder, Nv12EncoderSettings};
use crate::gpu::{AdapterSelection, Gpu};

#[derive(Clone, Debug, Serialize)]
pub struct EncodeOnlyReport {
    pub backend: String,
    pub adapter_name: String,
    pub adapter_luid: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: usize,
    pub bitrate: u32,
    pub queue_depth: usize,
    pub elapsed_seconds: f64,
    pub encode_fps: f64,
    pub realtime_multiplier: f64,
    pub output_path: String,
    pub encoder_name: String,
    pub input_full_waits: Option<u64>,
    pub input_full_wait_seconds: Option<f64>,
    pub queue_blocked_seconds: Option<f64>,
    pub output_empty_polls: Option<u64>,
    pub max_in_flight: Option<usize>,
    pub amf_runtime_version: Option<String>,
    pub amf_readback: Option<std::collections::BTreeMap<String, String>>,
}

#[allow(clippy::too_many_arguments)]
pub fn run_encode_only(
    backend: &str,
    preset: AmfPreset,
    width: u32,
    height: u32,
    fps: u32,
    frames: usize,
    bitrate: u32,
    queue_depth: usize,
    output: &Path,
    adapter: AdapterSelection,
) -> Result<EncodeOnlyReport> {
    let gpu = Gpu::create_with_adapter(adapter)?;
    let textures = make_synthetic_textures(&gpu, width, height, 16)?;
    if output.exists() {
        std::fs::remove_file(output)?;
    }
    let start = Instant::now();
    let encoder_name;
    let mut amf_stats = None;
    match backend {
        "mf" => {
            let mut encoder = Nv12Encoder::new(
                &gpu,
                output,
                &Nv12EncoderSettings {
                    codec: "h264".into(),
                    width,
                    height,
                    fps_num: fps,
                    fps_den: 1,
                    bitrate,
                    use_hardware: true,
                },
            )?;
            encoder_name = encoder.encoder_name.clone();
            for frame in 0..frames {
                encoder.write_frame(&textures[frame % textures.len()])?;
            }
            encoder.finalize()?;
        }
        "amf" => {
            let mut encoder = AmfH264Encoder::new(
                &gpu,
                output,
                AmfEncoderSettings {
                    codec: crate::amf::AmfCodec::H264,
                    bit_depth: 8,
                    transfer: hl_editlist::OutputTransfer::Sdr,
                    width,
                    height,
                    fps_num: fps,
                    fps_den: 1,
                    bitrate,
                    preset,
                    queue_depth,
                },
            )?;
            encoder_name = preset.label().to_string();
            for frame in 0..frames {
                encoder.write_frame(&textures[frame % textures.len()])?;
            }
            let (_, stats) = encoder.finalize()?;
            amf_stats = Some(stats);
        }
        other => anyhow::bail!("unknown encode-only backend {other}"),
    }
    let elapsed = start.elapsed().as_secs_f64();
    let encode_fps = frames as f64 / elapsed;
    Ok(EncodeOnlyReport {
        backend: if backend == "amf" {
            format!("{}-q{}", preset.label(), queue_depth)
        } else {
            backend.to_string()
        },
        adapter_name: gpu.adapter_name.clone(),
        adapter_luid: format!(
            "0x{:08x}/0x{:08x}",
            gpu.adapter_luid.HighPart as u32, gpu.adapter_luid.LowPart
        ),
        width,
        height,
        fps,
        frames,
        bitrate,
        queue_depth,
        elapsed_seconds: elapsed,
        encode_fps,
        realtime_multiplier: encode_fps / fps as f64,
        output_path: output.to_string_lossy().to_string(),
        encoder_name,
        input_full_waits: amf_stats.as_ref().map(|s| s.input_full_waits),
        input_full_wait_seconds: amf_stats.as_ref().map(|s| s.input_full_wait_seconds),
        queue_blocked_seconds: amf_stats.as_ref().map(|s| s.queue_blocked_seconds),
        output_empty_polls: amf_stats.as_ref().map(|s| s.output_empty_polls),
        max_in_flight: amf_stats.as_ref().map(|s| s.max_in_flight),
        amf_runtime_version: amf_stats.as_ref().map(|s| s.runtime_version.clone()),
        amf_readback: amf_stats.as_ref().map(|s| s.readback.clone()),
    })
}

fn make_synthetic_textures(
    gpu: &Gpu,
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<ID3D11Texture2D>> {
    let mut out = Vec::new();
    let pitch = width as usize;
    let mut nv12 = vec![0u8; width as usize * height as usize * 3 / 2];
    for texture_index in 0..count.max(1) {
        fill_motion_nv12(&mut nv12, width as usize, height as usize, texture_index);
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
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_VIDEO_ENCODER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: nv12.as_ptr().cast(),
                SysMemPitch: pitch as u32,
                SysMemSlicePitch: 0,
            };
            let mut texture = None;
            gpu.device()
                .CreateTexture2D(&desc, Some(&raw const data), Some(&mut texture))
                .context("create encode-only NV12 texture")?;
            out.push(texture.ok_or_else(|| anyhow!("no encode-only texture"))?);
        }
    }
    Ok(out)
}

fn fill_motion_nv12(data: &mut [u8], width: usize, height: usize, frame: usize) {
    let luma_len = width * height;
    for y in 0..height {
        for x in 0..width {
            let v = ((x / 8 + y / 8 + frame * 3) as u32).wrapping_mul(37)
                ^ ((x / 32 + frame) as u32).wrapping_mul(17)
                ^ (y as u32 / 16).wrapping_mul(19);
            data[y * width + x] = (16 + v % 220) as u8;
        }
    }
    for px in data[luma_len..].iter_mut() {
        *px = 128;
    }
}
