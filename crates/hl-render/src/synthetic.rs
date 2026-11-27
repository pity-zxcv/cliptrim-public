use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::audio::{AAC_BITRATE, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::decoder::Decoder;
use crate::encoder::{AacEncoderSettings, Nv12Encoder, Nv12EncoderSettings};
use crate::gpu::Gpu;
use crate::input::VideoInput;

/// CPU copy of one decoded NV12 frame. Intended for small synthetic test
/// videos only; production rendering never uses this readback path.
#[derive(Clone, Debug)]
pub struct CpuNv12Frame {
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    pub data: Vec<u8>,
}

impl CpuNv12Frame {
    pub fn y_at(&self, x: usize, y: usize) -> u8 {
        self.data[y * self.pitch + x]
    }

    pub fn mean_luma(&self) -> f64 {
        self.mean_luma_rows(0, self.height as usize)
    }

    pub fn mean_luma_rows(&self, start: usize, end: usize) -> f64 {
        let mut sum = 0u64;
        let mut count = 0u64;
        for y in start..end.min(self.height as usize) {
            for x in 0..self.width as usize {
                sum += u64::from(self.y_at(x, y));
                count += 1;
            }
        }
        sum as f64 / count as f64
    }
}

/// Write a deterministic MF/H.264 test video. The frame number modulo 256 is
/// carried as eight large black/white barcode blocks in the top quarter, while
/// the rest of the frame has a slowly varying mid-gray background.
pub fn write_synthetic_video(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
) -> Result<()> {
    write_synthetic_video_with_offset(path, width, height, fps, frame_count, 0)
}

pub fn write_synthetic_video_with_offset(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
    frame_offset: usize,
) -> Result<()> {
    write_synthetic_video_impl(
        path,
        width,
        height,
        fps,
        frame_count,
        frame_offset,
        false,
        "h264",
    )
}

/// Synthetic input with fixed high-contrast landmarks, used to measure zoom
/// transforms in rendered output.
pub fn write_transform_probe_video(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
) -> Result<()> {
    write_synthetic_video_impl(path, width, height, fps, frame_count, 0, true, "h264")
}

pub fn write_synthetic_hevc_video_with_offset(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
    frame_offset: usize,
) -> Result<()> {
    write_synthetic_video_impl(
        path,
        width,
        height,
        fps,
        frame_count,
        frame_offset,
        false,
        "hevc",
    )
}

#[allow(clippy::too_many_arguments)]
fn write_synthetic_video_impl(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
    frame_offset: usize,
    landmarks: bool,
    codec: &str,
) -> Result<()> {
    if !width.is_multiple_of(16) || !height.is_multiple_of(16) {
        bail!("synthetic dimensions must be multiples of 16")
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    let gpu = Gpu::create()?;
    let mut encoder = Nv12Encoder::new(
        &gpu,
        path,
        &Nv12EncoderSettings {
            codec: codec.into(),
            width,
            height,
            fps_num: fps,
            fps_den: 1,
            bitrate: 2_000_000,
            use_hardware: true,
        },
    )?;
    let mut nv12 = vec![0u8; width as usize * height as usize * 3 / 2];
    for frame in 0..frame_count {
        fill_synthetic_frame(
            &mut nv12,
            width as usize,
            height as usize,
            frame + frame_offset,
        );
        if landmarks {
            add_transform_landmarks(&mut nv12, width as usize, height as usize);
        }
        encoder.write_nv12_bytes(&nv12)?;
    }
    encoder.finalize()?;
    let probe = VideoInput::open(path).context("synthetic output does not probe")?;
    if probe.frame_count != frame_count {
        bail!(
            "synthetic output has {} frames, expected {}",
            probe.frame_count,
            frame_count
        );
    }
    Ok(())
}

/// Write a deterministic test video with an AAC 48 kHz stereo sine-wave track.
/// Audio samples are fed in small chunks interleaved with video frames, matching
/// the production renderer's sink-writer usage.
pub fn write_synthetic_av_video(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
) -> Result<()> {
    if !width.is_multiple_of(16) || !height.is_multiple_of(16) {
        bail!("synthetic dimensions must be multiples of 16")
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    let gpu = Gpu::create()?;
    let mut encoder = Nv12Encoder::new_with_audio(
        &gpu,
        path,
        &Nv12EncoderSettings {
            codec: "h264".into(),
            width,
            height,
            fps_num: fps,
            fps_den: 1,
            bitrate: 2_000_000,
            use_hardware: true,
        },
        Some(AacEncoderSettings {
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: AUDIO_CHANNELS,
            bitrate: AAC_BITRATE,
        }),
    )?;
    let audio_frames = (frame_count as u128 * AUDIO_SAMPLE_RATE as u128 + fps as u128 - 1)
        .div_ceil(fps as u128) as usize;
    let mut audio = vec![0i16; audio_frames * AUDIO_CHANNELS as usize];
    for frame in 0..audio_frames {
        let t = frame as f64 / AUDIO_SAMPLE_RATE as f64;
        let value = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.2 * 32767.0;
        let base = frame * AUDIO_CHANNELS as usize;
        audio[base] = value as i16;
        audio[base + 1] = value as i16;
    }

    let mut nv12 = vec![0u8; width as usize * height as usize * 3 / 2];
    let mut next_audio_frame = 0usize;
    for frame in 0..frame_count {
        fill_synthetic_frame(&mut nv12, width as usize, height as usize, frame);
        encoder.write_nv12_bytes(&nv12)?;
        let target = ((frame + 1) as u128 * AUDIO_SAMPLE_RATE as u128 / fps as u128) as usize;
        let target = target.min(audio_frames);
        if target > next_audio_frame {
            let start = next_audio_frame * AUDIO_CHANNELS as usize;
            let end = target * AUDIO_CHANNELS as usize;
            encoder.write_audio_pcm(&audio[start..end])?;
            next_audio_frame = target;
        }
    }
    if next_audio_frame < audio_frames {
        encoder.write_audio_pcm(&audio[next_audio_frame * AUDIO_CHANNELS as usize..])?;
    }
    encoder.finalize()?;
    let probe = VideoInput::open(path).context("synthetic AV output does not probe")?;
    if probe.frame_count != frame_count || probe.audio_track_count != 1 {
        bail!(
            "synthetic AV output has {} video frames and {} audio tracks, expected {} and 1",
            probe.frame_count,
            probe.audio_track_count,
            frame_count
        );
    }
    Ok(())
}

fn fill_synthetic_frame(data: &mut [u8], width: usize, height: usize, frame: usize) {
    let y_size = width * height;
    for v in &mut data[..y_size] {
        *v = 72 + (frame % 24) as u8;
    }
    for v in &mut data[y_size..] {
        *v = 128;
    }
    let band_height = height / 4;
    for y in 0..band_height {
        for x in 0..width {
            let bit = (x * 8 / width).min(7);
            let white = (frame as u8) & (0x80 >> bit) != 0;
            // Inset outer edges so scaling and compression ringing cannot flip
            // the large central samples used by frame_index().
            let inset = x > width / 32 && x < width - width / 32;
            if inset {
                data[y * width + x] = if white { 224 } else { 24 };
            }
        }
    }
    // A small moving diagonal gives blended frames nonzero spatial structure
    // without affecting the barcode samples.
    let marker_x = (frame * 5) % width.max(1);
    for y in band_height..height {
        for dx in 0..3 {
            let x = (marker_x + dx) % width;
            data[y * width + x] = 150 + (frame % 40) as u8;
        }
    }
}

fn add_transform_landmarks(data: &mut [u8], width: usize, height: usize) {
    // A static vertical stripe left of center. Zooming around the center moves
    // it outward, giving tests a large and directionally meaningful centroid shift.
    let stripe_x = width / 4;
    for y in height / 2..height {
        for dx in 0..3 {
            let x = (stripe_x + dx).min(width - 1);
            data[y * width + x] = 226;
        }
    }
}

/// Decode the low 8-bit frame barcode.
pub fn frame_index(frame: &CpuNv12Frame) -> usize {
    let mut value = 0usize;
    let y = frame.height as usize / 8;
    for bit in 0..8 {
        let x = ((bit as f64 + 0.5) / 8.0 * frame.width as f64) as usize;
        let sample = frame.y_at(x.min(frame.width as usize - 1), y);
        if sample > 112 {
            value |= 0x80 >> bit;
        }
    }
    value
}

/// Decode up to `max_frames` frames to CPU memory. This is deliberately part of
/// the test-support path, not the renderer.
pub fn decode_nv12_frames(path: &Path, max_frames: usize) -> Result<Vec<CpuNv12Frame>> {
    let gpu = Gpu::create()?;
    let input = VideoInput::open(path)?;
    let decoder = Decoder::new(
        &gpu,
        &input.codec(),
        input.width,
        input.height,
        input.fps.round().max(1.0) as u32,
    )?;
    let mut file = File::open(input.path())?;
    let mut read_buffer = Vec::new();
    let mut packet = Vec::new();
    let mut output = Vec::new();
    let sample_count = input.frame_count.min(max_frames);
    for ordinal in 0..sample_count {
        let (pts, duration) =
            input.read_annexb_packet(&mut file, ordinal, &mut read_buffer, &mut packet)?;
        let sample = decoder.make_sample(
            &packet,
            input.time_to_100ns(pts),
            input.time_to_100ns(duration).max(1),
        )?;
        loop {
            if decoder.process_input(&sample)? {
                break;
            }
            receive_decoded(&gpu, &decoder, &mut output, max_frames)?;
        }
        receive_decoded(&gpu, &decoder, &mut output, max_frames)?;
    }
    decoder.drain();
    for _ in 0..4096 {
        let before = output.len();
        match decoder.receive()? {
            Some(frame) => copy_decoded_frame(&gpu, &frame, &mut output)?,
            None => break,
        }
        if output.len() >= max_frames || output.len() == before && output.len() >= max_frames {
            break;
        }
    }
    if output.len() < sample_count.min(max_frames) {
        bail!(
            "decoded {} frames from {}, expected at least {}",
            output.len(),
            path.display(),
            sample_count.min(max_frames)
        );
    }
    output.truncate(max_frames);
    Ok(output)
}

fn receive_decoded(
    gpu: &Gpu,
    decoder: &Decoder,
    output: &mut Vec<CpuNv12Frame>,
    max_frames: usize,
) -> Result<()> {
    for _ in 0..64 {
        if output.len() >= max_frames {
            return Ok(());
        }
        match decoder.receive()? {
            Some(frame) => copy_decoded_frame(gpu, &frame, output)?,
            None => return Ok(()),
        }
    }
    Ok(())
}

fn copy_decoded_frame(
    gpu: &Gpu,
    frame: &crate::decoder::DecodedFrame,
    output: &mut Vec<CpuNv12Frame>,
) -> Result<()> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.texture.GetDesc(&mut desc);
        let staging = create_staging_nv12(gpu, desc.Width, desc.Height)?;
        gpu.context().CopySubresourceRegion(
            &staging,
            0,
            0,
            0,
            0,
            &frame.texture,
            frame.subresource,
            None,
        );
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context()
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let byte_len = pitch * desc.Height as usize * 3 / 2;
        let data = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), byte_len).to_vec();
        gpu.context().Unmap(&staging, 0);
        output.push(CpuNv12Frame {
            width: desc.Width,
            height: desc.Height,
            pitch,
            data,
        });
    }
    Ok(())
}

fn create_staging_nv12(gpu: &Gpu, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    create_nv12_texture(
        gpu,
        width,
        height,
        D3D11_USAGE_STAGING,
        0,
        D3D11_CPU_ACCESS_READ.0 as u32,
    )
}

fn create_nv12_texture(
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
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create synthetic NV12 texture")?;
        texture.ok_or_else(|| anyhow!("CreateTexture2D returned no texture"))
    }
}
