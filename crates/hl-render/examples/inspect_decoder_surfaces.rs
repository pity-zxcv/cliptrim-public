use std::path::PathBuf;

use anyhow::{Context, Result};
use hl_render::decoder::{DecodedFrame, Decoder};
use hl_render::gpu::Gpu;
use hl_render::input::VideoInput;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2DARRAY;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

fn main() -> Result<()> {
    let path = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or_else(|| anyhow::anyhow!("usage: inspect_decoder_surfaces <media>"))?,
    );
    let input = VideoInput::open(&path)?;
    println!(
        "input: {}x{} fps={} frames={} codec={}",
        input.width,
        input.height,
        input.fps,
        input.frame_count,
        input.codec().name()
    );
    let gpu = Gpu::create()?;
    let decoder = Decoder::new_with_output_sample_count(
        &gpu,
        &input.codec(),
        input.width,
        input.height,
        input.fps.round().max(1.0) as u32,
        32,
    )?;
    println!("decoder: {}", decoder.name);
    let mut file = std::fs::File::open(input.path())?;
    let mut read_buffer = Vec::new();
    let mut packet = Vec::new();
    let mut received = 0usize;
    let mut held: Vec<DecodedFrame> = Vec::new();
    let max_decode = input.frame_count.min(80);
    for decode in 0..max_decode {
        let (pts, duration) =
            input.read_annexb_packet(&mut file, decode, &mut read_buffer, &mut packet)?;
        let sample = decoder.make_sample(
            &packet,
            input.time_to_100ns(pts),
            input.time_to_100ns(duration).max(1),
        )?;
        let mut accepted = false;
        for _ in 0..512 {
            if decoder.process_input(&sample)? {
                accepted = true;
                break;
            }
            receive_some(&gpu, &decoder, &mut received, &mut held)?;
        }
        if !accepted {
            anyhow::bail!("decoder stopped accepting input while {received} frames were held");
        }
        receive_some(&gpu, &decoder, &mut received, &mut held)?;
        if received >= 24 {
            break;
        }
    }
    decoder.drain();
    while received < 24 {
        let before = received;
        receive_some(&gpu, &decoder, &mut received, &mut held)?;
        if received == before {
            break;
        }
    }
    println!("received {received} frames; holding {} samples", held.len());
    Ok(())
}

fn receive_some(
    gpu: &Gpu,
    decoder: &Decoder,
    received: &mut usize,
    held: &mut Vec<DecodedFrame>,
) -> Result<()> {
    for _ in 0..8 {
        let Some(frame) = decoder.receive()? else {
            return Ok(());
        };
        *received += 1;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.texture.GetDesc(&mut desc) };
        let raw = frame.texture.as_raw() as usize;
        let whole = create_array_srv(gpu, &frame.texture, desc.Format, 0, desc.ArraySize);
        let slice = create_array_srv(gpu, &frame.texture, desc.Format, frame.subresource, 1);
        println!(
            "frame {:02}: texture=0x{raw:x} subresource={} array={} {}x{} format={:?} bind=0x{:x} misc=0x{:x} usage={:?} whole_srv={} slice_srv={}",
            *received,
            frame.subresource,
            desc.ArraySize,
            desc.Width,
            desc.Height,
            desc.Format,
            desc.BindFlags,
            desc.MiscFlags,
            desc.Usage,
            fmt_result(whole),
            fmt_result(slice),
        );
        held.push(frame);
    }
    Ok(())
}

fn fmt_result(result: Result<bool>) -> String {
    match result {
        Ok(value) => format!("ok/{value}"),
        Err(error) => format!("err/{error:#}"),
    }
}

fn create_array_srv(
    gpu: &Gpu,
    texture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    first_slice: u32,
    array_size: u32,
) -> Result<bool> {
    let plane_format = match format {
        DXGI_FORMAT_NV12 => DXGI_FORMAT_R8_UNORM,
        DXGI_FORMAT_P010 => DXGI_FORMAT_R16_UNORM,
        other => anyhow::bail!("unhandled format {other:?}"),
    };
    let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: plane_format,
        ViewDimension: D3D_SRV_DIMENSION_TEXTURE2DARRAY,
        ..Default::default()
    };
    desc.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_SRV {
        MostDetailedMip: 0,
        MipLevels: 1,
        FirstArraySlice: first_slice,
        ArraySize: array_size,
    };
    let mut view = None;
    unsafe {
        gpu.device()
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut view))
            .context("create decoded frame array SRV")?;
    }
    Ok(view.is_some())
}
