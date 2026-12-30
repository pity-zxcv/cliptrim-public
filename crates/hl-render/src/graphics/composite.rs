use std::collections::{HashMap, VecDeque};

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::DeliveryMode;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR};

use crate::gpu::Gpu;

const SHADER: &str = r#"
cbuffer CompositeParams : register(b0) {
    float4 dst_size; // width, height, inverse width, inverse height
    float4 src0_size;
    float4 src1_size;
    float4 control; // mode, second enabled, second mix weight, blur strength
};

Texture2D<float4> src0 : register(t0);
Texture2D<float4> src1 : register(t1);
RWTexture2D<float4> dst : register(u0);
SamplerState linear_sampler : register(s0);

float2 cover_uv(float2 out_px, float2 src_dim, float2 dst_dim) {
    float scale = max(dst_dim.x / src_dim.x, dst_dim.y / src_dim.y);
    float2 src_px = (out_px - dst_dim * 0.5) / scale + src_dim * 0.5;
    return src_px / src_dim;
}

float3 sample_area(Texture2D<float4> tex, float2 src_dim, float2 src_px, float footprint) {
    if (footprint <= 1.05) {
        return tex.SampleLevel(linear_sampler, src_px / src_dim, 0).rgb;
    }
    float2 lo = src_px - footprint * 0.5;
    float2 hi = src_px + footprint * 0.5;
    int x0 = max((int)floor(lo.x), 0);
    int y0 = max((int)floor(lo.y), 0);
    int x1 = min((int)ceil(hi.x), (int)src_dim.x);
    int y1 = min((int)ceil(hi.y), (int)src_dim.y);
    float3 acc = float3(0.0, 0.0, 0.0);
    float weight_sum = 0.0;
    [loop]
    for (int y = y0; y < y1; y++) {
        float wy = max(min(hi.y, (float)(y + 1)) - max(lo.y, (float)y), 0.0);
        [loop]
        for (int x = x0; x < x1; x++) {
            float wx = max(min(hi.x, (float)(x + 1)) - max(lo.x, (float)x), 0.0);
            float weight = wx * wy;
            acc += tex.Load(int3(x, y, 0)).rgb * weight;
            weight_sum += weight;
        }
    }
    return weight_sum > 0.0 ? acc / weight_sum : tex.SampleLevel(linear_sampler, src_px / src_dim, 0).rgb;
}

float3 sample_cover_sharp(Texture2D<float4> tex, float2 src_dim, float2 out_px, float2 dst_dim) {
    float scale = max(dst_dim.x / src_dim.x, dst_dim.y / src_dim.y);
    float2 src_px = (out_px - dst_dim * 0.5) / scale + src_dim * 0.5;
    return sample_area(tex, src_dim, src_px, max(1.0 / scale, 1.0));
}

float2 cover_sample_uv(float2 src_dim, float2 out_px, float2 dst_dim) {
    return cover_uv(out_px, src_dim, dst_dim);
}

float3 sample_cover_blurred(Texture2D<float4> tex, float2 src_dim, float2 out_px, float2 dst_dim) {
    float2 center_uv = cover_sample_uv(src_dim, out_px, dst_dim);
    float radius = max(src_dim.x, src_dim.y) * 0.012 * max(control.w, 0.25);
    float2 radius_uv = radius / src_dim;
    float3 acc = tex.SampleLevel(linear_sampler, center_uv, 0).rgb * 0.20;
    acc += tex.SampleLevel(linear_sampler, center_uv + float2(radius_uv.x, 0.0), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv - float2(radius_uv.x, 0.0), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv + float2(0.0, radius_uv.y), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv - float2(0.0, radius_uv.y), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv + radius_uv * float2(0.707, 0.707), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv - radius_uv * float2(0.707, 0.707), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv + radius_uv * float2(0.707, -0.707), 0).rgb * 0.10;
    acc += tex.SampleLevel(linear_sampler, center_uv + radius_uv * float2(-0.707, 0.707), 0).rgb * 0.10;
    return acc;
}

float3 sample_layer(Texture2D<float4> tex, float2 src_dim, float2 out_px, float2 dst_dim) {
    if (control.x < 0.5) {
        return sample_cover_sharp(tex, src_dim, out_px, dst_dim);
    }
    float fit_scale = min(dst_dim.x / src_dim.x, dst_dim.y / src_dim.y);
    float2 fg_size = src_dim * fit_scale;
    float2 fg_origin = (dst_dim - fg_size) * 0.5;
    float2 local = out_px - fg_origin;
    if (local.x >= 0.0 && local.y >= 0.0 && local.x < fg_size.x && local.y < fg_size.y) {
        float2 src_px = local / fit_scale;
        return sample_area(tex, src_dim, src_px, max(1.0 / fit_scale, 1.0));
    }
    return sample_cover_blurred(tex, src_dim, out_px, dst_dim);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint width;
    uint height;
    dst.GetDimensions(width, height);
    if (id.x >= width || id.y >= height) return;
    float2 dst_dim = float2((float)width, (float)height);
    float2 out_px = float2(id.xy) + 0.5;
    float3 color0 = sample_layer(src0, src0_size.xy, out_px, dst_dim);
    float3 color = color0;
    if (control.y > 0.5) {
        float3 color1 = sample_layer(src1, src1_size.xy, out_px, dst_dim);
        color = lerp(color0, color1, saturate(control.z));
    }
    dst[id.xy] = float4(saturate(color), 1.0);
}
"#;

#[repr(C)]
struct CompositeConstants {
    dst_size: [f32; 4],
    src0_size: [f32; 4],
    src1_size: [f32; 4],
    control: [f32; 4],
}

pub struct LayerCompositeInput<'a> {
    pub texture: &'a ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
}

/// Final frame compositor used for cut-crossing overlaps and delivery layouts.
/// Inputs are already color/LUT processed RGB FP16 frames; this pass performs
/// aspect-preserving delivery geometry, fit-over-blur, and the two-layer mix.
pub struct FrameCompositor {
    output: ID3D11Texture2D,
    output_uav: ID3D11UnorderedAccessView,
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    input_srvs: HashMap<usize, ID3D11ShaderResourceView>,
    input_srv_order: VecDeque<usize>,
    width: u32,
    height: u32,
    mode: DeliveryMode,
}

impl FrameCompositor {
    pub fn new(gpu: &Gpu, width: u32, height: u32, mode: DeliveryMode) -> Result<Self> {
        unsafe {
            let shader = compile_shader(&gpu.device())?;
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
            let mut output = None;
            gpu.device()
                .CreateTexture2D(&desc, None, Some(&mut output))
                .context("create compositor FP16 texture")?;
            let output = output.ok_or_else(|| anyhow!("no compositor output texture"))?;
            let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
                },
            };
            let mut output_uav = None;
            gpu.device()
                .CreateUnorderedAccessView(&output, Some(&uav_desc), Some(&mut output_uav))
                .context("create compositor UAV")?;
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
                .context("create compositor sampler")?;
            let constant_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<CompositeConstants>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut constants = None;
            gpu.device()
                .CreateBuffer(&constant_desc, None, Some(&mut constants))
                .context("create compositor constants")?;
            Ok(Self {
                output,
                output_uav: output_uav.ok_or_else(|| anyhow!("no compositor UAV"))?,
                shader,
                sampler: sampler.ok_or_else(|| anyhow!("no compositor sampler"))?,
                constants: constants.ok_or_else(|| anyhow!("no compositor constants"))?,
                input_srvs: HashMap::new(),
                input_srv_order: VecDeque::new(),
                width,
                height,
                mode,
            })
        }
    }

    pub fn output_texture(&self) -> ID3D11Texture2D {
        self.output.clone()
    }

    fn srv_for(
        &mut self,
        gpu: &Gpu,
        texture: &ID3D11Texture2D,
    ) -> Result<ID3D11ShaderResourceView> {
        let key = texture.as_raw() as usize;
        if let Some(srv) = self.input_srvs.get(&key) {
            return Ok(srv.clone());
        }
        unsafe {
            let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            desc.Anonymous.Texture2D = D3D11_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
            };
            let mut srv = None;
            gpu.device()
                .CreateShaderResourceView(texture, Some(&desc), Some(&mut srv))
                .context("create compositor input SRV")?;
            let srv = srv.ok_or_else(|| anyhow!("no compositor input SRV"))?;
            self.input_srvs.insert(key, srv.clone());
            self.input_srv_order.push_back(key);
            Ok(srv)
        }
    }

    fn trim_input_srv_cache(&mut self, keep0: usize, keep1: usize) {
        const MAX_CACHED_INPUTS: usize = 4;
        while self.input_srvs.len() > MAX_CACHED_INPUTS {
            let Some(position) = self
                .input_srv_order
                .iter()
                .position(|key| *key != keep0 && *key != keep1)
            else {
                break;
            };
            let Some(key) = self.input_srv_order.remove(position) else {
                break;
            };
            self.input_srvs.remove(&key);
        }
    }

    pub fn composite(
        &mut self,
        gpu: &Gpu,
        first: LayerCompositeInput<'_>,
        second: Option<(LayerCompositeInput<'_>, f64)>,
    ) -> Result<ID3D11Texture2D> {
        if first.width == 0 || first.height == 0 {
            bail!("compositor input dimensions must be positive");
        }
        let first_key = first.texture.as_raw() as usize;
        let second_key = second
            .as_ref()
            .map(|(layer, _)| layer.texture.as_raw() as usize)
            .unwrap_or(first_key);
        let srv0 = self.srv_for(gpu, first.texture)?;
        let (srv1, src1_size, mix, second_enabled) = if let Some((second, mix)) = second {
            (
                self.srv_for(gpu, second.texture)?,
                size_constant(second.width, second.height),
                mix as f32,
                1.0,
            )
        } else {
            (
                srv0.clone(),
                size_constant(first.width, first.height),
                0.0,
                0.0,
            )
        };
        self.trim_input_srv_cache(first_key, second_key);
        let constants = CompositeConstants {
            dst_size: size_constant(self.width, self.height),
            src0_size: size_constant(first.width, first.height),
            src1_size,
            control: [
                match self.mode {
                    DeliveryMode::CropCenter => 0.0,
                    DeliveryMode::FitOverBlur => 1.0,
                },
                second_enabled,
                mix,
                1.0,
            ],
        };
        unsafe {
            gpu.context().UpdateSubresource(
                &self.constants,
                0,
                None,
                (&constants as *const CompositeConstants).cast(),
                0,
                0,
            );
            gpu.context().CSSetShader(&self.shader, None);
            gpu.context()
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            gpu.context()
                .CSSetShaderResources(0, Some(&[Some(srv0), Some(srv1)]));
            gpu.context()
                .CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            let uavs = [Some(self.output_uav.clone())];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            gpu.context()
                .Dispatch(self.width.div_ceil(8), self.height.div_ceil(8), 1);
            let none_uavs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 2] = Default::default();
            gpu.context().CSSetShaderResources(0, Some(&none_srvs));
        }
        Ok(self.output.clone())
    }
}

fn size_constant(width: u32, height: u32) -> [f32; 4] {
    [
        width as f32,
        height as f32,
        1.0 / width.max(1) as f32,
        1.0 / height.max(1) as f32,
    ]
}

fn compile_shader(device: &ID3D11Device) -> Result<ID3D11ComputeShader> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let result = D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR::from_raw(c"main".as_ptr().cast()),
            PCSTR::from_raw(c"cs_5_0".as_ptr().cast()),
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
                    "composite shader compile failed: {}",
                    String::from_utf8_lossy(text)
                );
            }
            return Err(anyhow!("composite shader compile failed: {e}"));
        }
        let code = code.ok_or_else(|| anyhow!("shader compiler returned no bytecode"))?;
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let mut shader = None;
        device
            .CreateComputeShader(bytes, None, Some(&mut shader))
            .context("CreateComputeShader composite")?;
        shader.ok_or_else(|| anyhow!("CreateComputeShader composite returned none"))
    }
}
