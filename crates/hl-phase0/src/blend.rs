use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2DARRAY;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_COMPARISON_NEVER, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::IMFSample;
use windows::core::PCSTR;

use crate::decoder::DecodedFrame;
use crate::gpu::Gpu;

const SHADER: &str = r#"
Texture2DArray y0 : register(t0);
Texture2DArray y1 : register(t1);
Texture2DArray y2 : register(t2);
Texture2DArray y3 : register(t3);
Texture2DArray uv0 : register(t4);
Texture2DArray uv1 : register(t5);
Texture2DArray uv2 : register(t6);
Texture2DArray uv3 : register(t7);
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

float3 sample_rgb(Texture2DArray ytex, Texture2DArray uvtex, float2 p) {
    float y = ytex.SampleLevel(linear_sampler, float3(p, 0.0), 0).r;
    float2 uv = uvtex.SampleLevel(linear_sampler, float3(p, 0.0), 0).rg;
    return yuv_to_rgb(y, uv);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w;
    uint h;
    dst.GetDimensions(w, h);
    if (id.x >= w || id.y >= h) {
        return;
    }
    float2 p = (float2(id.xy) + 0.5) / float2(w, h);
    float3 acc = sample_rgb(y0, uv0, p)
               + sample_rgb(y1, uv1, p)
               + sample_rgb(y2, uv2, p)
               + sample_rgb(y3, uv3, p);
    float3 linear_rgb = pow(max(acc * 0.25, 0.0), 2.2);
    dst[id.xy] = float4(linear_rgb, 1.0);
}
"#;

pub struct Blender {
    pub float_texture: ID3D11Texture2D,
    float_uav: ID3D11UnorderedAccessView,
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    copy_textures: Vec<(
        ID3D11Texture2D,
        ID3D11ShaderResourceView,
        ID3D11ShaderResourceView,
    )>,
    copy_index: usize,
    direct_broken: bool,
    pub copy_inputs: u64,
    pub direct_inputs: u64,
}

pub struct PreparedFrame {
    _sample: Option<IMFSample>,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
}

impl Blender {
    pub fn converter(
        &self,
        gpu: &Gpu,
        src: (u32, u32),
        dst: (u32, u32),
    ) -> Result<crate::encoder::Nv12Converter> {
        crate::encoder::Nv12Converter::new(gpu, &self.float_texture, src, dst)
    }

    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Result<Self> {
        unsafe {
            let shader = compile_compute_shader(&gpu.device)?;
            let desc = texture_desc(
                width,
                height,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            );
            let mut float_texture = None;
            gpu.device
                .CreateTexture2D(&desc, None, Some(&mut float_texture))
                .context("create R16G16B16A16_FLOAT texture")?;
            let float_texture = float_texture.ok_or_else(|| anyhow!("no blend texture"))?;
            let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
                },
            };
            let mut float_uav = None;
            gpu.device
                .CreateUnorderedAccessView(&float_texture, Some(&uav_desc), Some(&mut float_uav))
                .context("create blend UAV")?;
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
            gpu.device
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .context("create sampler")?;
            Ok(Self {
                float_texture,
                float_uav: float_uav.ok_or_else(|| anyhow!("no blend UAV"))?,
                shader,
                sampler: sampler.ok_or_else(|| anyhow!("no sampler"))?,
                copy_textures: Vec::new(),
                copy_index: 0,
                direct_broken: false,
                copy_inputs: 0,
                direct_inputs: 0,
            })
        }
    }

    pub fn prepare(&mut self, gpu: &Gpu, frame: DecodedFrame) -> Result<PreparedFrame> {
        unsafe {
            if !self.direct_broken {
                match create_nv12_views(&gpu.device, &frame.texture, frame.subresource) {
                    Ok((y_srv, uv_srv)) => {
                        self.direct_inputs += 1;
                        return Ok(PreparedFrame {
                            _sample: Some(frame.sample),
                            y_srv,
                            uv_srv,
                        });
                    }
                    Err(_) => {
                        self.direct_broken = true;
                    }
                }
            }

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            frame.texture.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_NV12 {
                bail!("decoded texture is not NV12");
            }
            if self.copy_textures.is_empty() {
                for _ in 0..8 {
                    let owned_desc = texture_desc(
                        desc.Width,
                        desc.Height,
                        DXGI_FORMAT_NV12,
                        D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    );
                    let mut texture = None;
                    gpu.device
                        .CreateTexture2D(&owned_desc, None, Some(&mut texture))
                        .context("create NV12 copy texture")?;
                    let texture = texture.ok_or_else(|| anyhow!("no NV12 copy texture"))?;
                    let views = create_nv12_views(&gpu.device, &texture, 0)
                        .context("create views for NV12 copy texture")?;
                    self.copy_textures.push((texture, views.0, views.1));
                }
            }
            let slot = self.copy_index % self.copy_textures.len();
            self.copy_index += 1;
            let (target, y_srv, uv_srv) = &self.copy_textures[slot];
            gpu.context.CopySubresourceRegion(
                target,
                0,
                0,
                0,
                0,
                &frame.texture,
                frame.subresource,
                None,
            );
            self.copy_inputs += 1;
            Ok(PreparedFrame {
                _sample: None,
                y_srv: y_srv.clone(),
                uv_srv: uv_srv.clone(),
            })
        }
    }

    pub fn blend4(&self, gpu: &Gpu, frames: &[PreparedFrame]) -> Result<()> {
        if frames.len() != 4 {
            bail!("blend4 requires exactly 4 frames");
        }
        unsafe {
            let srvs = [
                Some(frames[0].y_srv.clone()),
                Some(frames[1].y_srv.clone()),
                Some(frames[2].y_srv.clone()),
                Some(frames[3].y_srv.clone()),
                Some(frames[0].uv_srv.clone()),
                Some(frames[1].uv_srv.clone()),
                Some(frames[2].uv_srv.clone()),
                Some(frames[3].uv_srv.clone()),
            ];
            gpu.context.CSSetShader(&self.shader, None);
            gpu.context
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            gpu.context.CSSetShaderResources(0, Some(&srvs));
            let uavs = [Some(self.float_uav.clone())];
            gpu.context
                .CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            self.float_texture.GetDesc(&mut desc);
            gpu.context
                .Dispatch(desc.Width.div_ceil(8), desc.Height.div_ceil(8), 1);
            let none_uavs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            gpu.context
                .CSSetUnorderedAccessViews(0, 1, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 8] = Default::default();
            gpu.context.CSSetShaderResources(0, Some(&none_srvs));
            Ok(())
        }
    }
}

fn texture_desc(width: u32, height: u32, format: DXGI_FORMAT, bind: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

fn create_nv12_views(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    subresource: u32,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
    unsafe {
        let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2DARRAY,
            ..Default::default()
        };
        desc.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_SRV {
            MostDetailedMip: 0,
            MipLevels: 1,
            FirstArraySlice: subresource,
            ArraySize: 1,
        };
        let mut y = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut y))
            .context("create NV12 Y SRV")?;
        desc.Format = DXGI_FORMAT_R8G8_UNORM;
        let mut uv = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut uv))
            .context("create NV12 UV SRV")?;
        Ok((
            y.ok_or_else(|| anyhow!("no Y SRV"))?,
            uv.ok_or_else(|| anyhow!("no UV SRV"))?,
        ))
    }
}

fn compile_compute_shader(device: &ID3D11Device) -> Result<ID3D11ComputeShader> {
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
        if let Err(e) = result {
            if let Some(blob) = errors {
                let text = std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                );
                bail!(
                    "compute shader compile failed: {}",
                    String::from_utf8_lossy(text)
                );
            }
            return Err(anyhow!("compute shader compile failed: {e}"));
        }
        let code = code.ok_or_else(|| anyhow!("shader compiler returned no bytecode"))?;
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let mut shader = None;
        device
            .CreateComputeShader(bytes, None, Some(&mut shader))
            .context("CreateComputeShader")?;
        shader.ok_or_else(|| anyhow!("CreateComputeShader returned none"))
    }
}
