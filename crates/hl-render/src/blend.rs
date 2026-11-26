use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use crate::framestore::FrameStore;
use crate::gpu::Gpu;

pub const MAX_TAPS: usize = 64;

const SHADER: &str = r#"
cbuffer BlendParams : register(b0) {
    uint tap_count;
    float2 frame_scale;
    float reserved0;
    float4 weights[16];
    float4 origins_x[16];
    float4 origins_y[16];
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

float3 sample_rgb(float2 origin, float2 p) {
    float2 atlas_uv = origin + p * frame_scale;
    float y = y_plane.SampleLevel(linear_sampler, atlas_uv, 0).r;
    float2 uv = uv_plane.SampleLevel(linear_sampler, atlas_uv, 0).rg;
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
    float3 acc = float3(0.0, 0.0, 0.0);
    [loop]
    for (uint i = 0; i < tap_count; i++) {
        uint vector_index = i >> 2;
        uint component = i & 3;
        float2 origin = float2(origins_x[vector_index][component], origins_y[vector_index][component]);
        acc += weights[vector_index][component] * sample_rgb(origin, p);
    }
    // AMD's video processor treats FP16 input as linear. Phase 0 measured
    // correct output when gamma-space averaging is followed by conversion to
    // linear here, rather than when the gamma value is passed through.
    float3 linear_rgb = pow(max(acc, 0.0), 2.2);
    dst[id.xy] = float4(linear_rgb, 1.0);
}
"#;

#[repr(C)]
struct BlendConstants {
    tap_count: u32,
    frame_scale: [f32; 2],
    reserved0: f32,
    weights: [[f32; 4]; 16],
    origins_x: [[f32; 4]; 16],
    origins_y: [[f32; 4]; 16],
}

pub struct Blender {
    float_texture: ID3D11Texture2D,
    float_uav: ID3D11UnorderedAccessView,
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
}

impl Blender {
    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Result<Self> {
        unsafe {
            let shader = compile_compute_shader(&gpu.device())?;
            let desc = texture_desc(width, height);
            let mut float_texture = None;
            gpu.device()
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
            gpu.device()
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
            gpu.device()
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .context("create sampler")?;
            let constant_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<BlendConstants>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut constants = None;
            gpu.device()
                .CreateBuffer(&constant_desc, None, Some(&mut constants))
                .context("create blend constant buffer")?;
            Ok(Self {
                float_texture,
                float_uav: float_uav.ok_or_else(|| anyhow!("no blend UAV"))?,
                shader,
                sampler: sampler.ok_or_else(|| anyhow!("no sampler"))?,
                constants: constants.ok_or_else(|| anyhow!("no blend constants"))?,
            })
        }
    }

    pub fn float_texture(&self) -> ID3D11Texture2D {
        self.float_texture.clone()
    }

    /// Weighted-average cache slots into the floating point texture.
    ///
    /// `taps` must be in ascending source-time order for custom weight curves
    /// to mean the same thing as they do in the EditList document.
    pub fn blend(&self, gpu: &Gpu, store: &FrameStore, taps: &[(u32, f64)]) -> Result<()> {
        if taps.is_empty() || taps.len() > MAX_TAPS {
            bail!("blend tap count {} is outside 1..={MAX_TAPS}", taps.len());
        }
        let frame_scale = store.frame_scale_uv();
        let mut constants = BlendConstants {
            tap_count: taps.len() as u32,
            frame_scale: [frame_scale.0, frame_scale.1],
            reserved0: 0.0,
            weights: [[0.0; 4]; 16],
            origins_x: [[0.0; 4]; 16],
            origins_y: [[0.0; 4]; 16],
        };
        for (index, (slot, weight)) in taps.iter().copied().enumerate() {
            let origin = store.slot_origin_uv(slot);
            constants.weights[index / 4][index % 4] = weight as f32;
            constants.origins_x[index / 4][index % 4] = origin.0;
            constants.origins_y[index / 4][index % 4] = origin.1;
        }
        unsafe {
            gpu.context().UpdateSubresource(
                &self.constants,
                0,
                None,
                (&constants as *const BlendConstants).cast(),
                0,
                0,
            );
            let srvs = [Some(store.y_srv()), Some(store.uv_srv())];
            gpu.context().CSSetShader(&self.shader, None);
            gpu.context()
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            gpu.context().CSSetShaderResources(0, Some(&srvs));
            gpu.context()
                .CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            let uavs = [Some(self.float_uav.clone())];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            self.float_texture.GetDesc(&mut desc);
            gpu.context()
                .Dispatch(desc.Width.div_ceil(8), desc.Height.div_ceil(8), 1);
            let none_uavs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 2] = Default::default();
            gpu.context().CSSetShaderResources(0, Some(&none_srvs));
            Ok(())
        }
    }
}

fn texture_desc(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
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
