use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use hl_editlist::{ColorSpace, TransformSample};

use crate::color::{YuvShaderParams, yuv_shader_params};
use crate::framestore::FrameStore;
use crate::gpu::Gpu;
use crate::lut::GpuLut;

pub const MAX_TAPS: usize = 64;

const SHADER: &str = r#"
cbuffer BlendParams : register(b0) {
    uint tap_count;
    float2 frame_scale;
    float clip_lut_enabled;
    float4 lut_params0; // project enabled, clip intensity, project intensity, unused
    float4 lut_params1; // clip size, project size, spatial transforms enabled, unused
    float4 color_range; // y offset, y scale, chroma center, chroma scale
    float4 color_coefficients; // Cr->R, Cb->G, Cr->G, Cb->B
    float4 gamut0; // BT.2020 -> BT.709 row 0; w enables conversion
    float4 gamut1;
    float4 gamut2;
    float4 weights[16];
    float4 origins_x[16];
    float4 origins_y[16];
    float4 transform_a[64]; // scale, translate x px, translate y px, rotation radians
    float4 transform_b[64]; // exposure, center x normalized, center y normalized, unused
};

Texture2D y_plane : register(t0);
Texture2D uv_plane : register(t1);
Texture3D clip_lut : register(t2);
Texture3D project_lut : register(t3);
RWTexture2D<float4> dst : register(u0);
SamplerState linear_sampler : register(s0);

float bt709_inverse_transfer(float encoded) {
    if (encoded <= 0.081) {
        return max(encoded / 4.5, 0.0);
    }
    return pow((encoded + 0.099) / 1.099, 1.0 / 0.45);
}

float bt709_transfer(float linear_value) {
    if (linear_value <= 0.018) {
        return 4.5 * max(linear_value, 0.0);
    }
    return 1.099 * pow(linear_value, 0.45) - 0.099;
}

float3 bt709_transfer3(float3 linear_value) {
    return float3(
        bt709_transfer(linear_value.x),
        bt709_transfer(linear_value.y),
        bt709_transfer(linear_value.z));
}

float3 yuv_to_rgb(float y, float2 uv) {
    float yy = saturate((y - color_range.x) * color_range.y);
    float u = (uv.r - color_range.z) * color_range.w;
    float v = (uv.g - color_range.z) * color_range.w;
    float3 rgb = float3(
        yy + color_coefficients.x * v,
        yy - color_coefficients.y * u - color_coefficients.z * v,
        yy + color_coefficients.w * u);
    if (gamut0.w < 0.5) {
        return saturate(rgb);
    }
    float3 linear_rgb = float3(
        bt709_inverse_transfer(rgb.r),
        bt709_inverse_transfer(rgb.g),
        bt709_inverse_transfer(rgb.b));
    float3 converted = float3(
        dot(gamut0.xyz, linear_rgb),
        dot(gamut1.xyz, linear_rgb),
        dot(gamut2.xyz, linear_rgb));
    return bt709_transfer3(saturate(converted));
}

float3 sample_rgb(float2 origin, float2 p) {
    float2 atlas_uv = origin + p * frame_scale;
    float y = y_plane.SampleLevel(linear_sampler, atlas_uv, 0).r;
    float2 uv = uv_plane.SampleLevel(linear_sampler, atlas_uv, 0).rg;
    return yuv_to_rgb(y, uv);
}

float2 transformed_point(uint tap, float2 pixel, float2 dimensions) {
    float4 a = transform_a[tap];
    float4 b = transform_b[tap];
    float scale = max(a.x, 0.0001);
    float2 center = b.yz * dimensions;
    float2 delta = pixel - center;
    float inverse_rotation = -a.w;
    float c = cos(inverse_rotation);
    float s = sin(inverse_rotation);
    float2 rotated = float2(
        delta.x * c - delta.y * s,
        delta.x * s + delta.y * c);
    float2 source_pixel = center + rotated / scale - float2(a.y, a.z);
    return source_pixel / dimensions;
}

float3 lut_coordinates(float3 color, float size) {
    return saturate(color) * ((size - 1.0) / size) + 0.5 / size;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w;
    uint h;
    dst.GetDimensions(w, h);
    if (id.x >= w || id.y >= h) {
        return;
    }
    float2 dimensions = float2(w, h);
    float2 pixel = float2(id.xy) + 0.5;
    float3 acc = float3(0.0, 0.0, 0.0);
    [loop]
    for (uint i = 0; i < tap_count; i++) {
        uint vector_index = i >> 2;
        uint component = i & 3;
        float2 origin = float2(origins_x[vector_index][component], origins_y[vector_index][component]);
        float weight = weights[vector_index][component];
        float2 p = lut_params1.z > 0.5
            ? transformed_point(i, pixel, dimensions)
            : pixel / dimensions;
        acc += weight * sample_rgb(origin, p) * transform_b[i].x;
    }

    if (clip_lut_enabled > 0.5) {
        float3 mapped = clip_lut.SampleLevel(
            linear_sampler,
            lut_coordinates(acc, lut_params1.x),
            0).rgb;
        acc = lerp(acc, mapped, lut_params0.y);
    }
    if (lut_params0.x > 0.5) {
        float3 mapped = project_lut.SampleLevel(
            linear_sampler,
            lut_coordinates(acc, lut_params1.y),
            0).rgb;
        acc = lerp(acc, mapped, lut_params0.z);
    }

    // The compositor works in nonlinear BT.709 RGB. The deterministic NV12
    // converter consumes that encoding directly; unlike AMD's FP16 video
    // processor path it does not apply HDR tone mapping to bright colors.
    dst[id.xy] = float4(saturate(acc), 1.0);
}
"#;

#[repr(C)]
struct BlendConstants {
    tap_count: u32,
    frame_scale: [f32; 2],
    clip_lut_enabled: f32,
    lut_params0: [f32; 4],
    lut_params1: [f32; 4],
    color_range: [f32; 4],
    color_coefficients: [f32; 4],
    gamut0: [f32; 4],
    gamut1: [f32; 4],
    gamut2: [f32; 4],
    weights: [[f32; 4]; 16],
    origins_x: [[f32; 4]; 16],
    origins_y: [[f32; 4]; 16],
    transform_a: [[f32; 4]; MAX_TAPS],
    transform_b: [[f32; 4]; MAX_TAPS],
}

#[derive(Clone)]
pub struct LutBinding {
    pub lut: GpuLut,
    pub intensity: f32,
}

pub struct Blender {
    float_texture: ID3D11Texture2D,
    float_uav: ID3D11UnorderedAccessView,
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    clip_lut: LutBinding,
    project_lut: LutBinding,
    clip_lut_enabled: bool,
    project_lut_enabled: bool,
    color_params: YuvShaderParams,
}

impl Blender {
    pub fn new(
        gpu: &Gpu,
        width: u32,
        height: u32,
        source_color_space: ColorSpace,
        clip_lut: Option<LutBinding>,
        project_lut: Option<LutBinding>,
    ) -> Result<Self> {
        let clip_lut_enabled = clip_lut.is_some();
        let project_lut_enabled = project_lut.is_some();
        let clip_lut = match clip_lut {
            Some(binding) => binding,
            None => LutBinding {
                lut: GpuLut::identity(gpu)?,
                intensity: 0.0,
            },
        };
        let project_lut = match project_lut {
            Some(binding) => binding,
            None => LutBinding {
                lut: GpuLut::identity(gpu)?,
                intensity: 0.0,
            },
        };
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
                clip_lut,
                project_lut,
                clip_lut_enabled,
                project_lut_enabled,
                color_params: yuv_shader_params(source_color_space),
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
    pub fn blend(
        &self,
        gpu: &Gpu,
        store: &FrameStore,
        taps: &[(u32, f64)],
        transforms: &[TransformSample],
    ) -> Result<()> {
        if taps.is_empty() || taps.len() > MAX_TAPS {
            bail!("blend tap count {} is outside 1..={MAX_TAPS}", taps.len());
        }
        if transforms.len() != taps.len() {
            bail!(
                "blend has {} transforms for {} taps",
                transforms.len(),
                taps.len()
            );
        }
        let frame_scale = store.frame_scale_uv();
        let spatial_transforms_enabled = transforms.iter().any(|transform| {
            transform.x_px != 0.0
                || transform.y_px != 0.0
                || transform.scale != 1.0
                || transform.rotation_radians != 0.0
        });
        let mut constants = BlendConstants {
            tap_count: taps.len() as u32,
            frame_scale: [frame_scale.0, frame_scale.1],
            clip_lut_enabled: if self.clip_lut_enabled { 1.0 } else { 0.0 },
            lut_params0: [
                if self.project_lut_enabled { 1.0 } else { 0.0 },
                self.clip_lut.intensity,
                self.project_lut.intensity,
                0.0,
            ],
            lut_params1: [
                self.clip_lut.lut.size as f32,
                self.project_lut.lut.size as f32,
                if spatial_transforms_enabled { 1.0 } else { 0.0 },
                0.0,
            ],
            color_range: self.color_params.range,
            color_coefficients: self.color_params.coefficients,
            gamut0: self.color_params.gamut_rows[0],
            gamut1: self.color_params.gamut_rows[1],
            gamut2: self.color_params.gamut_rows[2],
            weights: [[0.0; 4]; 16],
            origins_x: [[0.0; 4]; 16],
            origins_y: [[0.0; 4]; 16],
            transform_a: [[0.0; 4]; MAX_TAPS],
            transform_b: [[0.0; 4]; MAX_TAPS],
        };
        for (index, (slot, weight)) in taps.iter().copied().enumerate() {
            let origin = store.slot_origin_uv(slot);
            let transform = transforms[index];
            constants.weights[index / 4][index % 4] = weight as f32;
            constants.origins_x[index / 4][index % 4] = origin.0;
            constants.origins_y[index / 4][index % 4] = origin.1;
            constants.transform_a[index] = [
                transform.scale as f32,
                transform.x_px as f32,
                transform.y_px as f32,
                transform.rotation_radians as f32,
            ];
            constants.transform_b[index] = [
                transform.exposure as f32,
                transform.center_x as f32,
                transform.center_y as f32,
                0.0,
            ];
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
            let srvs = [
                Some(store.y_srv()),
                Some(store.uv_srv()),
                Some(self.clip_lut.lut.srv()),
                Some(self.project_lut.lut.srv()),
            ];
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
            let none_srvs: [Option<ID3D11ShaderResourceView>; 4] = Default::default();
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
