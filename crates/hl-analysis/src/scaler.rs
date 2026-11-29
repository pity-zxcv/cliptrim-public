use anyhow::{Context, Result, anyhow, bail};
use hl_render::decoder::DecodedFrame;
use hl_render::gpu::Gpu;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use crate::model::NormalizedRoi;

const SHADER: &str = r#"
cbuffer CropRect : register(b0) {
    float4 crop_rect;
};

Texture2D y_plane : register(t0);
Texture2D uv_plane : register(t1);
RWTexture2D<float4> dst : register(u0);
SamplerState linear_sampler : register(s0);

float3 yuv_to_rgb(float y, float2 uv) {
    float yy = 1.16438356 * (y - 0.0625);
    float u = uv.r - 0.5;
    float v = uv.g - 0.5;
    return float3(
        yy + 1.5748 * v,
        yy - 0.1873 * u - 0.4681 * v,
        yy + 1.8556 * u);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w;
    uint h;
    dst.GetDimensions(w, h);
    if (id.x >= w || id.y >= h) {
        return;
    }
    float2 local_uv = (float2(id.xy) + 0.5) / float2(w, h);
    float2 uv = crop_rect.xy + local_uv * crop_rect.zw;
    float y = y_plane.SampleLevel(linear_sampler, uv, 0).r;
    float2 chroma = uv_plane.SampleLevel(linear_sampler, uv, 0).rg;
    dst[id.xy] = float4(saturate(yuv_to_rgb(y, chroma)), 1.0);
}
"#;

const FULL_FRAME_RECT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

#[derive(Clone)]
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl RgbFrame {
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let index = (y.min(self.height as usize - 1) * self.width as usize
            + x.min(self.width as usize - 1))
            * 3;
        [self.rgb[index], self.rgb[index + 1], self.rgb[index + 2]]
    }

    pub fn luma_at(&self, x: usize, y: usize) -> f32 {
        let [r, g, b] = self.pixel(x, y);
        0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32
    }
}

pub struct AnalysisScaleOutput {
    pub frame: RgbFrame,
    pub killfeed_roi: Option<RgbFrame>,
}

struct OutputPlane {
    texture: ID3D11Texture2D,
    uav: ID3D11UnorderedAccessView,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
}

pub struct AnalysisScaler {
    source: ID3D11Texture2D,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
    output: OutputPlane,
    killfeed_roi: Option<OutputPlane>,
    killfeed_roi_rect: [f32; 4],
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    crop_constants: ID3D11Buffer,
}

impl AnalysisScaler {
    pub fn new(gpu: &Gpu, input_width: u32, input_height: u32, output_width: u32) -> Result<Self> {
        Self::new_impl(gpu, input_width, input_height, output_width, None)
    }

    pub fn new_with_killfeed_roi(
        gpu: &Gpu,
        input_width: u32,
        input_height: u32,
        output_width: u32,
        roi: NormalizedRoi,
    ) -> Result<Self> {
        Self::new_impl(gpu, input_width, input_height, output_width, Some(roi))
    }

    fn new_impl(
        gpu: &Gpu,
        input_width: u32,
        input_height: u32,
        output_width: u32,
        roi: Option<NormalizedRoi>,
    ) -> Result<Self> {
        let output_width = output_width.max(16) & !1;
        let output_height =
            ((output_width as u64 * input_height as u64 / input_width as u64) as u32).max(16) & !1;
        unsafe {
            let source = create_texture(
                gpu,
                input_width,
                input_height,
                DXGI_FORMAT_NV12,
                D3D11_USAGE_DEFAULT,
                D3D11_BIND_SHADER_RESOURCE.0 as u32,
                0,
            )?;
            let (y_srv, uv_srv) = create_nv12_views(gpu, &source)?;
            let output = create_output_plane(gpu, output_width, output_height)?;
            let (killfeed_roi, killfeed_roi_rect) = if let Some(roi) = roi {
                let rect = normalized_rect(roi)?;
                let (width, height) = roi_output_dimensions(input_width, input_height, roi);
                (Some(create_output_plane(gpu, width, height)?), rect)
            } else {
                (None, FULL_FRAME_RECT)
            };
            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            gpu.device()
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .context("create analysis sampler")?;
            let constant_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<[f32; 4]>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut crop_constants = None;
            gpu.device()
                .CreateBuffer(&constant_desc, None, Some(&mut crop_constants))
                .context("create analysis crop constants")?;
            Ok(Self {
                source,
                y_srv,
                uv_srv,
                output,
                killfeed_roi,
                killfeed_roi_rect,
                shader: compile_shader(gpu)?,
                sampler: sampler.ok_or_else(|| anyhow!("no analysis sampler"))?,
                crop_constants: crop_constants
                    .ok_or_else(|| anyhow!("no analysis crop constants"))?,
            })
        }
    }

    pub fn scale_frames(&self, gpu: &Gpu, frame: &DecodedFrame) -> Result<AnalysisScaleOutput> {
        unsafe {
            gpu.context().CopySubresourceRegion(
                &self.source,
                0,
                0,
                0,
                0,
                &frame.texture,
                frame.subresource,
                None,
            );
            gpu.context().CSSetShader(&self.shader, None);
            gpu.context()
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            let srvs = [Some(self.y_srv.clone()), Some(self.uv_srv.clone())];
            gpu.context().CSSetShaderResources(0, Some(&srvs));
            gpu.context()
                .CSSetConstantBuffers(0, Some(&[Some(self.crop_constants.clone())]));

            self.dispatch_plane(gpu, &self.output, FULL_FRAME_RECT);
            if let Some(roi) = &self.killfeed_roi {
                self.dispatch_plane(gpu, roi, self.killfeed_roi_rect);
            }

            let none_uavs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 2] = Default::default();
            gpu.context().CSSetShaderResources(0, Some(&none_srvs));
            let none_constants: [Option<ID3D11Buffer>; 1] = [None];
            gpu.context().CSSetConstantBuffers(0, Some(&none_constants));

            gpu.context()
                .CopyResource(&self.output.staging, &self.output.texture);
            if let Some(roi) = &self.killfeed_roi {
                gpu.context().CopyResource(&roi.staging, &roi.texture);
            }
            let frame = read_output_plane(gpu, &self.output)?;
            let killfeed_roi = self
                .killfeed_roi
                .as_ref()
                .map(|roi| read_output_plane(gpu, roi))
                .transpose()?;
            Ok(AnalysisScaleOutput {
                frame,
                killfeed_roi,
            })
        }
    }

    fn dispatch_plane(&self, gpu: &Gpu, plane: &OutputPlane, rect: [f32; 4]) {
        unsafe {
            gpu.context().UpdateSubresource(
                &self.crop_constants,
                0,
                None,
                rect.as_ptr().cast(),
                0,
                0,
            );
            let uavs = [Some(plane.uav.clone())];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            gpu.context()
                .Dispatch(plane.width.div_ceil(8), plane.height.div_ceil(8), 1);
        }
    }
}

fn normalized_rect(roi: NormalizedRoi) -> Result<[f32; 4]> {
    if !roi.x.is_finite()
        || !roi.y.is_finite()
        || !roi.width.is_finite()
        || !roi.height.is_finite()
        || roi.width <= 0.0
        || roi.height <= 0.0
    {
        bail!("killfeed ROI must be finite and positive");
    }
    let right = roi.x + roi.width;
    let bottom = roi.y + roi.height;
    if roi.x < 0.0 || roi.y < 0.0 || right > 1.0 || bottom > 1.0 {
        bail!("killfeed ROI is outside the frame");
    }
    Ok([
        roi.x as f32,
        roi.y as f32,
        roi.width as f32,
        roi.height as f32,
    ])
}

fn roi_output_dimensions(input_width: u32, input_height: u32, roi: NormalizedRoi) -> (u32, u32) {
    let width = ((input_width as f64 * roi.width * 0.5).round() as u32).max(16) & !1;
    let height = ((input_height as f64 * roi.height * 0.5).round() as u32).max(16) & !1;
    (width, height)
}

fn create_output_plane(gpu: &Gpu, width: u32, height: u32) -> Result<OutputPlane> {
    unsafe {
        let texture = create_texture(
            gpu,
            width,
            height,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            0,
        )?;
        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
            },
        };
        let mut uav = None;
        gpu.device()
            .CreateUnorderedAccessView(&texture, Some(&uav_desc), Some(&mut uav))
            .context("create analysis output UAV")?;
        let staging = create_texture(
            gpu,
            width,
            height,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        Ok(OutputPlane {
            texture,
            uav: uav.ok_or_else(|| anyhow!("no analysis output UAV"))?,
            staging,
            width,
            height,
        })
    }
}

fn read_output_plane(gpu: &Gpu, plane: &OutputPlane) -> Result<RgbFrame> {
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context()
            .Map(&plane.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .context("map analysis staging texture")?;
        let width = plane.width as usize;
        let height = plane.height as usize;
        let pitch = mapped.RowPitch as usize;
        let base = mapped.pData.cast::<u8>();
        let rgb = rgba_plane_to_rgb(base, pitch, width, height);
        gpu.context().Unmap(&plane.staging, 0);
        Ok(RgbFrame {
            width: plane.width,
            height: plane.height,
            rgb,
        })
    }
}

fn rgba_plane_to_rgb(base: *const u8, pitch: usize, width: usize, height: usize) -> Vec<u8> {
    let mut rgb = vec![0u8; width * height * 3];
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("ssse3") {
        unsafe {
            rgba_plane_to_rgb_ssse3(base, pitch, width, height, rgb.as_mut_ptr());
        }
        return rgb;
    }
    unsafe {
        rgba_plane_to_rgb_scalar(base, pitch, width, height, rgb.as_mut_ptr());
    }
    rgb
}

unsafe fn rgba_plane_to_rgb_scalar(
    base: *const u8,
    pitch: usize,
    width: usize,
    height: usize,
    dst: *mut u8,
) {
    unsafe {
        for y in 0..height {
            let src_row = base.add(y * pitch);
            let dst_row = dst.add(y * width * 3);
            for x in 0..width {
                std::ptr::copy_nonoverlapping(src_row.add(x * 4), dst_row.add(x * 3), 3);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn rgba_plane_to_rgb_ssse3(
    base: *const u8,
    pitch: usize,
    width: usize,
    height: usize,
    dst: *mut u8,
) {
    unsafe {
        use std::arch::x86_64::{
            _mm_loadu_si128, _mm_setr_epi8, _mm_shuffle_epi8, _mm_storeu_si128,
        };

        // Four RGBA pixels become twelve RGB bytes. The sixteen-byte store
        // intentionally overlaps the next group; groups are written in order,
        // and the final group is handled scalar so the store never leaves the
        // destination allocation.
        let shuffle = _mm_setr_epi8(0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1);
        let vector_groups = (width / 4).saturating_sub(1);
        for y in 0..height {
            let src_row = base.add(y * pitch);
            let dst_row = dst.add(y * width * 3);
            for group in 0..vector_groups {
                let rgba = _mm_loadu_si128(src_row.add(group * 16).cast());
                let rgb = _mm_shuffle_epi8(rgba, shuffle);
                _mm_storeu_si128(dst_row.add(group * 12).cast(), rgb);
            }
            for x in vector_groups * 4..width {
                std::ptr::copy_nonoverlapping(src_row.add(x * 4), dst_row.add(x * 3), 3);
            }
        }
    }
}

fn create_texture(
    gpu: &Gpu,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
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
            Format: format,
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
            .context("create analysis texture")?;
        texture.ok_or_else(|| anyhow!("CreateTexture2D returned none"))
    }
}

fn create_nv12_views(
    gpu: &Gpu,
    texture: &ID3D11Texture2D,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
    unsafe {
        let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        desc.Anonymous.Texture2D = D3D11_TEX2D_SRV {
            MostDetailedMip: 0,
            MipLevels: 1,
        };
        let mut y = None;
        gpu.device()
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut y))
            .context("create analysis Y SRV")?;
        desc.Format = DXGI_FORMAT_R8G8_UNORM;
        let mut uv = None;
        gpu.device()
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut uv))
            .context("create analysis UV SRV")?;
        Ok((
            y.ok_or_else(|| anyhow!("no analysis Y SRV"))?,
            uv.ok_or_else(|| anyhow!("no analysis UV SRV"))?,
        ))
    }
}

fn compile_shader(gpu: &Gpu) -> Result<ID3D11ComputeShader> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let entry = PCSTR::from_raw(c"main".as_ptr().cast());
        let target = PCSTR::from_raw(c"cs_5_0".as_ptr().cast());
        let result = D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(error) = result {
            if let Some(blob) = errors {
                let text = std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                );
                bail!(
                    "analysis shader compile failed: {}",
                    String::from_utf8_lossy(text)
                );
            }
            return Err(anyhow!("analysis shader compile failed: {error}"));
        }
        let code = code.ok_or_else(|| anyhow!("shader compiler returned no bytecode"))?;
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let mut shader = None;
        gpu.device()
            .CreateComputeShader(bytes, None, Some(&mut shader))
            .context("CreateComputeShader")?;
        shader.ok_or_else(|| anyhow!("CreateComputeShader returned none"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_output_is_half_scale_and_even() {
        let roi = NormalizedRoi {
            x: 0.66,
            y: 0.06,
            width: 0.34,
            height: 0.22,
        };
        assert_eq!(roi_output_dimensions(2560, 1440, roi), (434, 158));
    }

    #[test]
    fn invalid_roi_is_rejected() {
        assert!(
            normalized_rect(NormalizedRoi {
                x: 0.8,
                y: 0.0,
                width: 0.4,
                height: 0.2,
            })
            .is_err()
        );
        assert!(
            normalized_rect(NormalizedRoi {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.2,
            })
            .is_err()
        );
    }

    #[test]
    fn rgba_packing_preserves_rgb_channel_order() {
        let width = 7usize;
        let height = 3usize;
        let pitch = width * 4 + 12;
        let mut rgba = vec![0u8; pitch * height];
        let mut expected = vec![0u8; width * height * 3];
        for y in 0..height {
            for x in 0..width {
                let src = y * pitch + x * 4;
                rgba[src] = (x + y * width) as u8;
                rgba[src + 1] = 100 + (x + y * width) as u8;
                rgba[src + 2] = 200u8.wrapping_sub((x + y * width) as u8);
                rgba[src + 3] = 255;
                let dst = (y * width + x) * 3;
                expected[dst] = rgba[src];
                expected[dst + 1] = rgba[src + 1];
                expected[dst + 2] = rgba[src + 2];
            }
        }
        assert_eq!(
            rgba_plane_to_rgb(rgba.as_ptr(), pitch, width, height),
            expected
        );
        let mut scalar = vec![0u8; expected.len()];
        unsafe {
            rgba_plane_to_rgb_scalar(rgba.as_ptr(), pitch, width, height, scalar.as_mut_ptr());
        }
        assert_eq!(scalar, expected);
    }
}
