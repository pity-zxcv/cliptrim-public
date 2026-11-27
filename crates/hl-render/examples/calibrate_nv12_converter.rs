use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use hl_render::encoder::Nv12Converter;
use hl_render::gpu::Gpu;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const PATCH_WIDTH: usize = 32;
const HEIGHT: u32 = 64;

// Non-linear BT.709 RGB test colors in 0..1. This matches the FP16 contract
// of the deterministic compute-shader NV12 converter used by the renderer.
const COLORS: &[(&str, [f32; 3])] = &[
    ("black", [0.0, 0.0, 0.0]),
    ("gray06", [0.0625, 0.0625, 0.0625]),
    ("gray12", [0.125, 0.125, 0.125]),
    ("gray25", [0.25, 0.25, 0.25]),
    ("gray50", [0.5, 0.5, 0.5]),
    ("gray75", [0.75, 0.75, 0.75]),
    ("white", [1.0, 1.0, 1.0]),
    ("red", [1.0, 0.0, 0.0]),
    ("green", [0.0, 1.0, 0.0]),
    ("blue", [0.0, 0.0, 1.0]),
    ("cyan", [0.0, 1.0, 1.0]),
    ("magenta", [1.0, 0.0, 1.0]),
    ("yellow", [1.0, 1.0, 0.0]),
    ("skin-ish", [0.72, 0.48, 0.34]),
];

fn main() -> Result<()> {
    let out = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("nv12-converter-calibration.csv"));
    let gpu = Gpu::create()?;
    let width = (COLORS.len() * PATCH_WIDTH) as u32;
    let texture = create_fp16_texture(&gpu, width, HEIGHT)?;
    write_test_pattern(&gpu, &texture, width, HEIGHT)?;
    let mut converter = Nv12Converter::new(&gpu, &texture, (width, HEIGHT), (width, HEIGHT))?;
    let nv12 = converter.convert(&gpu)?;
    let samples = read_nv12(&gpu, &nv12)?;

    let mut csv = String::from(
        "name,input_r,input_g,input_b,out_y,out_u,out_v,ideal_y,ideal_u,ideal_v,error_y,error_u,error_v,roundtrip_r,roundtrip_g,roundtrip_b,roundtrip_max_error\n",
    );
    for (index, (name, rgb)) in COLORS.iter().enumerate() {
        let x = index * PATCH_WIDTH + PATCH_WIDTH / 2;
        let y = HEIGHT as usize / 2;
        let (yy, uu, vv) = sample_nv12(&samples, width as usize, HEIGHT as usize, x, y);
        let ideal = ideal_bt709_limited_yuv(*rgb);
        let roundtrip = bt709_limited_rgb(yy, uu, vv);
        let max_error = roundtrip
            .iter()
            .zip(rgb.iter())
            .map(|(actual, expected)| (actual - expected * 255.0).abs())
            .fold(0.0f32, f32::max);
        csv.push_str(&format!(
            "{},{:.6},{:.6},{:.6},{},{},{},{:.3},{:.3},{:.3},{:+.3},{:+.3},{:+.3},{:.1},{:.1},{:.1},{:.1}\n",
            name,
            rgb[0],
            rgb[1],
            rgb[2],
            yy,
            uu,
            vv,
            ideal[0],
            ideal[1],
            ideal[2],
            yy as f32 - ideal[0],
            uu as f32 - ideal[1],
            vv as f32 - ideal[2],
            roundtrip[0],
            roundtrip[1],
            roundtrip[2],
            max_error,
        ));
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out, &csv)?;
    println!("wrote {}", out.display());
    print!("{csv}");
    Ok(())
}

fn create_fp16_texture(gpu: &Gpu, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create calibration FP16 texture")?;
        texture.ok_or_else(|| anyhow!("CreateTexture2D returned no calibration texture"))
    }
}

fn write_test_pattern(gpu: &Gpu, texture: &ID3D11Texture2D, width: u32, height: u32) -> Result<()> {
    let mut texels = vec![0u16; width as usize * height as usize * 4];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let patch = (x / PATCH_WIDTH).min(COLORS.len() - 1);
            let rgb = COLORS[patch].1;
            // This is the same gamma-to-linear relationship currently used by
            // the compositor before FP16 is handed to the video processor.
            let linear = rgb;
            let p = (y * width as usize + x) * 4;
            texels[p] = f32_to_half(linear[0]);
            texels[p + 1] = f32_to_half(linear[1]);
            texels[p + 2] = f32_to_half(linear[2]);
            texels[p + 3] = f32_to_half(1.0);
        }
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(texels.as_ptr().cast::<u8>(), texels.len() * 2) };
    unsafe {
        gpu.context()
            .UpdateSubresource(texture, 0, None, bytes.as_ptr().cast(), width * 8, 0);
    }
    Ok(())
}

fn read_nv12(gpu: &Gpu, texture: &ID3D11Texture2D) -> Result<Vec<u8>> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .context("create NV12 calibration staging texture")?;
        let staging = staging.ok_or_else(|| anyhow!("no NV12 staging texture"))?;
        gpu.context().CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context()
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let byte_len = mapped.RowPitch as usize * desc.Height as usize * 3 / 2;
        let data = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), byte_len).to_vec();
        gpu.context().Unmap(&staging, 0);
        Ok(data)
    }
}

fn sample_nv12(data: &[u8], width: usize, height: usize, x: usize, y: usize) -> (u8, u8, u8) {
    let pitch = width;
    let yy = data[y * pitch + x];
    let uvx = x / 2 * 2;
    let uvy = height + y / 2;
    let uu = data[uvy * pitch + uvx];
    let vv = data[uvy * pitch + uvx + 1];
    (yy, uu, vv)
}

fn ideal_bt709_limited_yuv(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let cb = (b - y) / 1.8556;
    let cr = (r - y) / 1.5748;
    [y * 219.0 + 16.0, cb * 224.0 + 128.0, cr * 224.0 + 128.0]
}

fn bt709_limited_rgb(y: u8, u: u8, v: u8) -> [f32; 3] {
    let yy = (y as f32 - 16.0) / 219.0;
    let cb = (u as f32 - 128.0) / 224.0;
    let cr = (v as f32 - 128.0) / 224.0;
    [
        (yy + 1.5748 * cr).clamp(0.0, 1.0) * 255.0,
        (yy - 0.1873 * cb - 0.4681 * cr).clamp(0.0, 1.0) * 255.0,
        (yy + 1.8556 * cb).clamp(0.0, 1.0) * 255.0,
    ]
}

fn f32_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x007f_ffff;
    if exponent == 0 {
        return sign;
    }
    let half_exponent = exponent - 127 + 15;
    if half_exponent >= 31 {
        return sign | 0x7c00;
    }
    if half_exponent <= 0 {
        return sign;
    }
    let rounded = mantissa + 0x0000_0fff;
    sign | ((half_exponent as u16) << 10) | ((rounded >> 13) as u16)
}
