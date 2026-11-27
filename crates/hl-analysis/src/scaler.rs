use anyhow::{Context, Result, anyhow, bail};
use hl_render::decoder::DecodedFrame;
use hl_render::gpu::Gpu;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

const SHADER: &str = r#"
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
    float2 uv = (float2(id.xy) + 0.5) / float2(w, h);
    float y = y_plane.SampleLevel(linear_sampler, uv, 0).r;
    float2 chroma = uv_plane.SampleLevel(linear_sampler, uv, 0).rg;
    dst[id.xy] = float4(saturate(yuv_to_rgb(y, chroma)), 1.0);
}
"#;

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

pub struct AnalysisScaler {
    source: ID3D11Texture2D,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
    output: ID3D11Texture2D,
    output_uav: ID3D11UnorderedAccessView,
    staging: ID3D11Texture2D,
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    pub output_width: u32,
    pub output_height: u32,
}

impl AnalysisScaler {
    pub fn new(gpu: &Gpu, input_width: u32, input_height: u32, output_width: u32) -> Result<Self> {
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
            let output = create_texture(
                gpu,
                output_width,
                output_height,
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
            let mut output_uav = None;
            gpu.device()
                .CreateUnorderedAccessView(&output, Some(&uav_desc), Some(&mut output_uav))
                .context("create analysis output UAV")?;
            let staging = create_texture(
                gpu,
                output_width,
                output_height,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?;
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
            Ok(Self {
                source,
                y_srv,
                uv_srv,
                output,
                output_uav: output_uav.ok_or_else(|| anyhow!("no analysis output UAV"))?,
                staging,
                shader: compile_shader(gpu)?,
                sampler: sampler.ok_or_else(|| anyhow!("no analysis sampler"))?,
                output_width,
                output_height,
            })
        }
    }

    pub fn scale(&self, gpu: &Gpu, frame: &DecodedFrame) -> Result<RgbFrame> {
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
            let uavs = [Some(self.output_uav.clone())];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            gpu.context().Dispatch(
                self.output_width.div_ceil(8),
                self.output_height.div_ceil(8),
                1,
            );
            let none_uavs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 2] = Default::default();
            gpu.context().CSSetShaderResources(0, Some(&none_srvs));
            gpu.context().CopyResource(&self.staging, &self.output);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context()
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("map analysis staging texture")?;
            let width = self.output_width as usize;
            let height = self.output_height as usize;
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData.cast::<u8>();
            let mut rgb = vec![0u8; width * height * 3];
            for y in 0..height {
                for x in 0..width {
                    let src = y * pitch + x * 4;
                    let dst = (y * width + x) * 3;
                    rgb[dst] = *base.add(src);
                    rgb[dst + 1] = *base.add(src + 1);
                    rgb[dst + 2] = *base.add(src + 2);
                }
            }
            gpu.context().Unmap(&self.staging, 0);
            Ok(RgbFrame {
                width: self.output_width,
                height: self.output_height,
                rgb,
            })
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
