use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::{D3D_SHADER_MACRO, Fxc::D3DCompile};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use hl_editlist::{ColorSpace, OutputTransfer, TransformSample};

use crate::color::{InputColorimetry, YuvShaderParams, input_yuv_shader_params};
use crate::framestore::{FrameStore, SlotView};
use crate::gpu::Gpu;
use crate::lut::GpuLut;

pub const MAX_TAPS_PER_PASS: usize = 8;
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
    float4 gamut0; // input -> output primaries row 0
    float4 gamut1;
    float4 gamut2;
    float4 color_control; // input transfer, output transfer, conversion active, unused
    float4 pass_control; // accumulate, final pass, unused, unused
    float4 edge_texels; // Y half-texel x/y, chroma half-texel x/y in frame-local UV
    float4 weights[8];
    float4 origins_x[8];
    float4 origins_y[8];
    float4 transform_a[8]; // scale, translate x px, translate y px, rotation radians
    float4 transform_b[8]; // exposure, center x normalized, center y normalized, unused
    float4 transform_c[8]; // radial blur px, chromatic aberration px, unused, unused
};

#ifdef BATCH_RESOURCES
Texture2DArray y_planes[8] : register(t0);
Texture2DArray uv_planes[8] : register(t8);
Texture3D clip_lut : register(t16);
Texture3D project_lut : register(t17);
#else
Texture2DArray y_plane : register(t0);
Texture2DArray uv_plane : register(t1);
Texture3D clip_lut : register(t2);
Texture3D project_lut : register(t3);
#endif
RWTexture2D<float4> dst : register(u0);
SamplerState linear_sampler : register(s0);

float bt709_inverse_transfer(float encoded) {
    if (encoded <= 0.081) return max(encoded / 4.5, 0.0);
    return pow((encoded + 0.099) / 1.099, 1.0 / 0.45);
}
float bt709_transfer(float linear_value) {
    if (linear_value <= 0.018) return 4.5 * max(linear_value, 0.0);
    return 1.099 * pow(max(linear_value, 0.0), 0.45) - 0.099;
}
float pq_transfer(float linear_value) {
    float y = pow(max(linear_value, 0.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
}
float pq_inverse_transfer(float encoded) {
    float x = pow(max(encoded, 0.0), 1.0 / 78.84375);
    return pow(max(x - 0.8359375, 0.0) / (18.8515625 - 18.6875 * x), 1.0 / 0.1593017578125);
}
float hlg_transfer(float linear_value) {
    linear_value = max(linear_value, 0.0);
    if (linear_value <= 1.0 / 12.0) return sqrt(3.0 * linear_value);
    return 0.17883277 * log(12.0 * linear_value - 0.28466892) + 0.55991073;
}
float hlg_inverse_transfer(float encoded) {
    encoded = max(encoded, 0.0);
    if (encoded <= 0.5) return encoded * encoded / 3.0;
    return (exp((encoded - 0.55991073) / 0.17883277) + 0.28466892) / 12.0;
}
float inverse_transfer_reference(float encoded, float transfer) {
    if (transfer > 1.5) return hlg_inverse_transfer(encoded) / 0.265;
    if (transfer > 0.5) return pq_inverse_transfer(encoded) * 100.0;
    return bt709_inverse_transfer(encoded);
}
float transfer_reference(float linear_value, float transfer) {
    if (transfer > 1.5) return hlg_transfer(linear_value * 0.265);
    if (transfer > 0.5) return pq_transfer(linear_value / 100.0);
    return bt709_transfer(linear_value);
}
float3 transfer_reference3(float3 linear_value, float transfer) {
    return float3(
        transfer_reference(linear_value.x, transfer),
        transfer_reference(linear_value.y, transfer),
        transfer_reference(linear_value.z, transfer));
}

float3 yuv_to_rgb(float y, float2 uv) {
    float yy = saturate((y - color_range.x) * color_range.y);
    float u = (uv.r - color_range.z) * color_range.w;
    float v = (uv.g - color_range.z) * color_range.w;
    float3 rgb = saturate(float3(
        yy + color_coefficients.x * v,
        yy - color_coefficients.y * u - color_coefficients.z * v,
        yy + color_coefficients.w * u));
    if (color_control.z < 0.5) {
        return rgb;
    }
    float input_transfer = color_control.x;
    float output_transfer = color_control.y;
    float3 linear_rgb = float3(
        inverse_transfer_reference(rgb.r, input_transfer),
        inverse_transfer_reference(rgb.g, input_transfer),
        inverse_transfer_reference(rgb.b, input_transfer));
    float3 converted = float3(
        dot(gamut0.xyz, linear_rgb),
        dot(gamut1.xyz, linear_rgb),
        dot(gamut2.xyz, linear_rgb));
    if (output_transfer < 0.5) {
        // Minimal HDR-to-SDR tone mapping: reference white is preserved and
        // values above it clip. The renderer reports this explicitly.
        converted = min(converted, 1.0);
    }
    return saturate(transfer_reference3(max(converted, 0.0), output_transfer));
}

float mirror01(float value) {
    value = abs(value);
    float wrapped = fmod(value, 2.0);
    return wrapped <= 1.0 ? wrapped : 2.0 - wrapped;
}

float2 mirror_clamp01(float2 p, float2 half_texel) {
    float2 mirrored = float2(mirror01(p.x), mirror01(p.y));
    return clamp(mirrored, half_texel, 1.0 - half_texel);
}

float3 sample_rgb(Texture2DArray y_plane, Texture2DArray uv_plane, float2 p) {
    // Mirroring keeps strong shake/rotation from reaching black. Y and chroma
    // have different texel footprints; clamp each independently after
    // mirroring. Every bound view contains exactly one frame as slice zero.
    float2 p_y = mirror_clamp01(p, edge_texels.xy);
    float2 p_chroma = mirror_clamp01(p, edge_texels.zw);
    float y = y_plane.SampleLevel(linear_sampler, float3(p_y, 0), 0).r;
    float2 uv = uv_plane.SampleLevel(linear_sampler, float3(p_chroma, 0), 0).rg;
    return yuv_to_rgb(y, uv);
}

float3 sample_rgb_center_fetch(Texture2DArray y_plane, Texture2DArray uv_plane, float2 p) {
    // The untransformed temporal-blend path samples exact luma texel centers.
    // A bilinear luma fetch there evaluates the same texel four times; loading
    // it once removes most of the sampler work in large windows. Chroma keeps
    // bilinear sampling because MPEG 4:2:0 chroma is intentionally positioned
    // between luma columns/rows.
    uint frame_width;
    uint frame_height;
    uint slices;
    y_plane.GetDimensions(frame_width, frame_height, slices);
    float2 p_y = mirror_clamp01(p, edge_texels.xy);
    float2 p_chroma = mirror_clamp01(p, edge_texels.zw);
    int2 texel = clamp(
        int2(floor(p_y * float2(frame_width, frame_height))),
        int2(0, 0),
        int2(frame_width - 1, frame_height - 1));
    float y = y_plane.Load(int4(texel, 0, 0)).r;
    float2 uv = uv_plane.SampleLevel(linear_sampler, float3(p_chroma, 0), 0).rg;
    return yuv_to_rgb(y, uv);
}
float3 sample_post_effects_rgb(Texture2DArray y_plane, Texture2DArray uv_plane, uint tap, float2 p, float2 dimensions) {
#ifdef BATCH_RESOURCES
    return lut_params1.w > 0.5 ? sample_rgb_center_fetch(y_plane, uv_plane, p) : sample_rgb(y_plane, uv_plane, p);
#else
    float radial_px = min(max(transform_c[tap].x, 0.0), 64.0);
    float chroma_px = min(max(transform_c[tap].y, 0.0), 16.0);
    if (radial_px < 0.01 && chroma_px < 0.01) {
        return lut_params1.w > 0.5 ? sample_rgb_center_fetch(y_plane, uv_plane, p) : sample_rgb(y_plane, uv_plane, p);
    }
    float2 center = transform_b[tap].yz;
    float2 delta_px = (p - center) * dimensions;
    float distance_px = max(length(delta_px), 0.001);
    float2 direction = (delta_px / distance_px) / dimensions;
    if (radial_px < 0.01) {
        float r = sample_rgb(y_plane, uv_plane, p + direction * chroma_px).r;
        float g = sample_rgb(y_plane, uv_plane, p).g;
        float b = sample_rgb(y_plane, uv_plane, p - direction * chroma_px).b;
        return float3(r, g, b);
    }
    float3 acc = float3(0.0, 0.0, 0.0);
    if (chroma_px < 0.01) {
        // Without chromatic separation the three channel fetches at each
        // radial position are identical. Sample the RGB texel once instead of
        // paying nine source samples for a three-tap radial blur.
        [unroll]
        for (int sample_index = 0; sample_index < 3; sample_index++) {
            float offset = (float(sample_index) - 1.0) * 0.5 * radial_px;
            acc += sample_rgb(y_plane, uv_plane, p + direction * offset);
        }
        return acc / 3.0;
    }
    // Radial blur and chromatic separation lie on the same ray. The direct
    // form uses nine independent RGB conversions per time tap. Fetch five
    // shared points on that ray instead: the green radial taps are exact, the
    // outer red/blue taps are exact, and the four inner split-channel taps are
    // linearly reconstructed between their neighbours. This preserves the ray
    // profile and endpoint behaviour while cutting the worst-case source
    // fetches for this combined effect nearly in half.
    float half_radial = 0.5 * radial_px;
    float share = half_radial > 0.001 ? min(chroma_px / half_radial, 1.0) : 0.0;
    float3 outer_negative = sample_rgb(y_plane, uv_plane, p - direction * (half_radial + chroma_px));
    float3 radial_negative = sample_rgb(y_plane, uv_plane, p - direction * half_radial);
    float3 radial_center = sample_rgb(y_plane, uv_plane, p);
    float3 radial_positive = sample_rgb(y_plane, uv_plane, p + direction * half_radial);
    float3 outer_positive = sample_rgb(y_plane, uv_plane, p + direction * (half_radial + chroma_px));

    acc.g = radial_negative.g + radial_center.g + radial_positive.g;
    acc.r = lerp(radial_negative.r, radial_center.r, share)
        + lerp(radial_center.r, radial_positive.r, share)
        + outer_positive.r;
    acc.b = outer_negative.b
        + lerp(radial_center.b, radial_negative.b, share)
        + lerp(radial_positive.b, radial_center.b, share);
    return acc / 3.0;
#endif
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
    float2 rotated = float2(delta.x * c - delta.y * s, delta.x * s + delta.y * c);
    float2 source_pixel = center + rotated / scale - float2(a.y, a.z);
    return source_pixel / dimensions;
}

float3 lut_texel(Texture3D lut, int3 base, int3 offset) {
    return lut.Load(int4(base + offset, 0)).rgb;
}

// Tetrahedral interpolation interpolates the four corners of the simplex that
// contains the point. Hardware 3D linear sampling is trilinear instead and can
// tint saturated colors by pulling in corners outside that simplex.
float3 sample_lut_tetrahedral(Texture3D lut, float3 color, float size) {
    float3 scaled = saturate(color) * (size - 1.0);
    int3 base = (int3)floor(scaled);
    base = clamp(base, int3(0, 0, 0), int3((int)size - 2, (int)size - 2, (int)size - 2));
    float3 f = scaled - (float3)base;
    float3 c000 = lut_texel(lut, base, int3(0, 0, 0));
    float3 c111 = lut_texel(lut, base, int3(1, 1, 1));
    if (f.x >= f.y) {
        if (f.y >= f.z) {
            return c000 * (1.0 - f.x)
                + lut_texel(lut, base, int3(1, 0, 0)) * (f.x - f.y)
                + lut_texel(lut, base, int3(1, 1, 0)) * (f.y - f.z)
                + c111 * f.z;
        } else if (f.x >= f.z) {
            return c000 * (1.0 - f.x)
                + lut_texel(lut, base, int3(1, 0, 0)) * (f.x - f.z)
                + lut_texel(lut, base, int3(1, 0, 1)) * (f.z - f.y)
                + c111 * f.y;
        }
        return c000 * (1.0 - f.z)
            + lut_texel(lut, base, int3(0, 0, 1)) * (f.z - f.x)
            + lut_texel(lut, base, int3(1, 0, 1)) * (f.x - f.y)
            + c111 * f.y;
    }
    if (f.z >= f.y) {
        return c000 * (1.0 - f.z)
            + lut_texel(lut, base, int3(0, 0, 1)) * (f.z - f.y)
            + lut_texel(lut, base, int3(0, 1, 1)) * (f.y - f.x)
            + c111 * f.x;
    } else if (f.x >= f.z) {
        return c000 * (1.0 - f.y)
            + lut_texel(lut, base, int3(0, 1, 0)) * (f.y - f.x)
            + lut_texel(lut, base, int3(1, 1, 0)) * (f.x - f.z)
            + c111 * f.z;
    }
    return c000 * (1.0 - f.y)
        + lut_texel(lut, base, int3(0, 1, 0)) * (f.y - f.z)
        + lut_texel(lut, base, int3(0, 1, 1)) * (f.z - f.x)
        + c111 * f.x;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w;
    uint h;
    dst.GetDimensions(w, h);
    if (id.x >= w || id.y >= h) return;
    float2 dimensions = float2(w, h);
    float2 pixel = float2(id.xy) + 0.5;
    float3 acc = float3(0.0, 0.0, 0.0);
#ifdef BATCH_RESOURCES
    [unroll(8)]
    for (uint i = 0; i < 8; i++) {
        if (i < tap_count) {
            uint vector_index = i >> 2;
            uint component = i & 3;
            float weight = weights[vector_index][component];
            float2 p = lut_params1.z > 0.5 ? transformed_point(i, pixel, dimensions) : pixel / dimensions;
            acc += weight * sample_post_effects_rgb(y_planes[i], uv_planes[i], i, p, dimensions) * transform_b[i].x;
        }
    }
#else
    float weight = weights[0].x;
    float2 p = lut_params1.z > 0.5 ? transformed_point(0, pixel, dimensions) : pixel / dimensions;
    acc += weight * sample_post_effects_rgb(y_plane, uv_plane, 0, p, dimensions) * transform_b[0].x;
#endif
    if (pass_control.x > 0.5) {
        acc += dst[id.xy].rgb;
    }
    if (pass_control.y > 0.5) {
        if (clip_lut_enabled > 0.5) {
            float3 mapped = sample_lut_tetrahedral(clip_lut, acc, lut_params1.x);
            acc = lerp(acc, mapped, lut_params0.y);
        }
        if (lut_params0.x > 0.5) {
            float3 mapped = sample_lut_tetrahedral(project_lut, acc, lut_params1.y);
            acc = lerp(acc, mapped, lut_params0.z);
        }
    }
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
    color_control: [f32; 4],
    pass_control: [f32; 4],
    edge_texels: [f32; 4],
    weights: [[f32; 4]; 8],
    origins_x: [[f32; 4]; 8],
    origins_y: [[f32; 4]; 8],
    transform_a: [[f32; 4]; MAX_TAPS_PER_PASS],
    transform_b: [[f32; 4]; MAX_TAPS_PER_PASS],
    transform_c: [[f32; 4]; MAX_TAPS_PER_PASS],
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
    batch_shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    clip_lut: LutBinding,
    project_lut: LutBinding,
    clip_lut_enabled: bool,
    project_lut_enabled: bool,
    color_params: YuvShaderParams,
    width: u32,
    height: u32,
}

struct PreparedTap {
    weight: f64,
    transform: TransformSample,
    view: SlotView,
}

fn has_post_effects(tap: &PreparedTap) -> bool {
    tap.transform.radial_blur_px != 0.0 || tap.transform.chromatic_aberration_px != 0.0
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
        Self::new_with_color(
            gpu,
            width,
            height,
            InputColorimetry::sdr(source_color_space),
            OutputTransfer::Sdr,
            clip_lut,
            project_lut,
        )
    }

    pub fn new_with_color(
        gpu: &Gpu,
        width: u32,
        height: u32,
        input_color: InputColorimetry,
        output_transfer: OutputTransfer,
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
            let shader = compile_compute_shader(&gpu.device(), false)?;
            let batch_shader = compile_compute_shader(&gpu.device(), true)?;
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
                batch_shader,
                sampler: sampler.ok_or_else(|| anyhow!("no sampler"))?,
                constants: constants.ok_or_else(|| anyhow!("no blend constants"))?,
                clip_lut,
                project_lut,
                clip_lut_enabled,
                project_lut_enabled,
                color_params: input_yuv_shader_params(input_color, output_transfer),
                width,
                height,
            })
        }
    }

    pub fn float_texture(&self) -> ID3D11Texture2D {
        self.float_texture.clone()
    }

    /// Weighted-average cache slots into the floating point texture. Large
    /// windows are split into batches of at most 8 taps, with post-effect taps
    /// accumulated individually; each pass is a partial weighted sum and later
    /// passes accumulate into the FP16 destination.
    pub fn blend(
        &self,
        gpu: &Gpu,
        store: &FrameStore,
        taps: &[(u32, f64)],
        transforms: &[TransformSample],
    ) -> Result<()> {
        if taps.is_empty() {
            bail!("blend tap count is zero");
        }
        if transforms.len() != taps.len() {
            bail!(
                "blend has {} transforms for {} taps",
                transforms.len(),
                taps.len()
            );
        }
        let mut prepared = Vec::with_capacity(taps.len());
        for (index, (slot, weight)) in taps.iter().copied().enumerate() {
            prepared.push(PreparedTap {
                weight,
                transform: auto_overscan_transform(transforms[index], self.width, self.height),
                view: store.slot_view(slot)?,
            });
        }
        let mut start = 0usize;
        let mut first = true;
        while start < prepared.len() {
            let first_has_post_effects = has_post_effects(&prepared[start]);
            let mut end = start + 1;
            if !first_has_post_effects {
                while end < prepared.len()
                    && end - start < MAX_TAPS_PER_PASS
                    && !has_post_effects(&prepared[end])
                {
                    end += 1;
                }
            }
            let final_pass = end == prepared.len();
            self.blend_pass(
                gpu,
                &prepared[start..end],
                first,
                final_pass,
                !first_has_post_effects,
            )?;
            first = false;
            start = end;
        }
        Ok(())
    }

    fn blend_pass(
        &self,
        gpu: &Gpu,
        taps: &[PreparedTap],
        first_pass: bool,
        final_pass: bool,
        use_batch_shader: bool,
    ) -> Result<()> {
        let spatial_transforms_enabled = taps.iter().any(|tap| {
            tap.transform.x_px != 0.0
                || tap.transform.y_px != 0.0
                || tap.transform.scale != 1.0
                || tap.transform.rotation_radians != 0.0
        });
        let mut constants = BlendConstants {
            tap_count: taps.len() as u32,
            frame_scale: [1.0, 1.0],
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
                if spatial_transforms_enabled { 0.0 } else { 1.0 },
            ],
            color_range: self.color_params.range,
            color_coefficients: self.color_params.coefficients,
            gamut0: self.color_params.gamut_rows[0],
            gamut1: self.color_params.gamut_rows[1],
            gamut2: self.color_params.gamut_rows[2],
            color_control: [
                self.color_params.input_transfer,
                self.color_params.output_transfer,
                self.color_params.conversion_active,
                0.0,
            ],
            pass_control: [
                if first_pass { 0.0 } else { 1.0 },
                if final_pass { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
            edge_texels: [
                0.5 / self.width as f32,
                0.5 / self.height as f32,
                1.0 / self.width as f32,
                1.0 / self.height as f32,
            ],
            weights: [[0.0; 4]; 8],
            origins_x: [[0.0; 4]; 8],
            origins_y: [[0.0; 4]; 8],
            transform_a: [[0.0; 4]; MAX_TAPS_PER_PASS],
            transform_b: [[0.0; 4]; MAX_TAPS_PER_PASS],
            transform_c: [[0.0; 4]; MAX_TAPS_PER_PASS],
        };
        for (index, tap) in taps.iter().enumerate() {
            constants.weights[index / 4][index % 4] = tap.weight as f32;
            constants.transform_a[index] = [
                tap.transform.scale as f32,
                tap.transform.x_px as f32,
                tap.transform.y_px as f32,
                tap.transform.rotation_radians as f32,
            ];
            constants.transform_b[index] = [
                tap.transform.exposure as f32,
                tap.transform.center_x as f32,
                tap.transform.center_y as f32,
                0.0,
            ];
            constants.transform_c[index] = [
                tap.transform.radial_blur_px as f32,
                tap.transform.chromatic_aberration_px as f32,
                0.0,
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
            if use_batch_shader {
                gpu.context().CSSetShader(&self.batch_shader, None);
            } else {
                gpu.context().CSSetShader(&self.shader, None);
            }
            gpu.context()
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            if use_batch_shader {
                let mut y_srvs: [Option<ID3D11ShaderResourceView>; MAX_TAPS_PER_PASS] =
                    Default::default();
                let mut uv_srvs: [Option<ID3D11ShaderResourceView>; MAX_TAPS_PER_PASS] =
                    Default::default();
                for (index, tap) in taps.iter().enumerate() {
                    y_srvs[index] = Some(tap.view.y_srv.clone());
                    uv_srvs[index] = Some(tap.view.uv_srv.clone());
                }
                let lut_srvs = [
                    Some(self.clip_lut.lut.srv()),
                    Some(self.project_lut.lut.srv()),
                ];
                gpu.context().CSSetShaderResources(0, Some(&y_srvs));
                gpu.context()
                    .CSSetShaderResources(MAX_TAPS_PER_PASS as u32, Some(&uv_srvs));
                gpu.context()
                    .CSSetShaderResources((2 * MAX_TAPS_PER_PASS) as u32, Some(&lut_srvs));
            } else {
                let srvs = [
                    Some(taps[0].view.y_srv.clone()),
                    Some(taps[0].view.uv_srv.clone()),
                    Some(self.clip_lut.lut.srv()),
                    Some(self.project_lut.lut.srv()),
                ];
                gpu.context().CSSetShaderResources(0, Some(&srvs));
            }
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
            if use_batch_shader {
                let none_srvs: [Option<ID3D11ShaderResourceView>; MAX_TAPS_PER_PASS] =
                    Default::default();
                gpu.context().CSSetShaderResources(0, Some(&none_srvs));
                gpu.context()
                    .CSSetShaderResources(MAX_TAPS_PER_PASS as u32, Some(&none_srvs));
                let none_luts: [Option<ID3D11ShaderResourceView>; 2] = Default::default();
                gpu.context()
                    .CSSetShaderResources((2 * MAX_TAPS_PER_PASS) as u32, Some(&none_luts));
            } else {
                let none_srvs: [Option<ID3D11ShaderResourceView>; 4] = Default::default();
                gpu.context().CSSetShaderResources(0, Some(&none_srvs));
            }
            Ok(())
        }
    }
}

/// Increase a spatial zoom just enough that the inverse-mapped destination
/// corners stay inside the source frame. Translation is not scaled away by
/// zooming (it is applied after the inverse rotation), so very large shakes
/// can still exceed the frame; the shader's mirror-clamped edge is the
/// deterministic fallback for those cases. The 2x cap prevents pathological
/// translations from turning an impact into an unrecognizable extreme crop.
pub(crate) fn auto_overscan_transform(
    mut transform: TransformSample,
    width: u32,
    height: u32,
) -> TransformSample {
    if width < 2
        || height < 2
        || (transform.x_px == 0.0 && transform.y_px == 0.0 && transform.rotation_radians == 0.0)
    {
        return transform;
    }
    let width = width as f64;
    let height = height as f64;
    let center_x = transform.center_x.clamp(0.0, 1.0) * width;
    let center_y = transform.center_y.clamp(0.0, 1.0) * height;
    let rotation = transform.rotation_radians.abs();
    let (sin, cos) = rotation.sin_cos();
    let half_width = width * 0.5;
    let half_height = height * 0.5;
    let extent_x = half_width * cos + half_height * sin;
    let extent_y = half_width * sin + half_height * cos;
    // Edge filtering itself is mirror-clamped in the shader, so no additional
    // half-pixel zoom is needed here. When a room is non-positive the
    // translation alone has moved the center crop outside the frame and no
    // finite zoom can fully repair it.
    let margin = 0.0;
    let rooms_x = [
        center_x - transform.x_px - margin,
        width - center_x + transform.x_px - margin,
    ];
    let rooms_y = [
        center_y - transform.y_px - margin,
        height - center_y + transform.y_px - margin,
    ];
    let mut required = 1.0f64;
    for room in rooms_x {
        if room > 0.0 {
            required = required.max(extent_x / room);
        }
    }
    for room in rooms_y {
        if room > 0.0 {
            required = required.max(extent_y / room);
        }
    }
    if required.is_finite() && required > transform.scale {
        transform.scale = required.min(2.0);
    }
    transform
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

fn compile_compute_shader(
    device: &ID3D11Device,
    batch_resources: bool,
) -> Result<ID3D11ComputeShader> {
    // The bytecode is independent of clip dimensions and D3D11 device.
    // Reuse it across prefetch, active playback and export clip boundaries.
    static SINGLE: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    static BATCH: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    let cache = if batch_resources { &BATCH } else { &SINGLE };
    let bytes = cache
        .get_or_init(|| {
            compile_blend_bytecode(batch_resources).map_err(|error| format!("{error:#}"))
        })
        .as_ref()
        .map_err(|error| anyhow!("{error}"))?;
    let mut shader = None;
    unsafe { device.CreateComputeShader(bytes, None, Some(&mut shader)) }
        .context("CreateComputeShader")?;
    shader.ok_or_else(|| anyhow!("CreateComputeShader returned none"))
}

fn compile_blend_bytecode(batch_resources: bool) -> Result<Vec<u8>> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let batch_define = D3D_SHADER_MACRO {
            Name: PCSTR::from_raw(c"BATCH_RESOURCES".as_ptr().cast()),
            Definition: PCSTR::from_raw(c"1".as_ptr().cast()),
        };
        let defines = [
            batch_define,
            D3D_SHADER_MACRO {
                Name: PCSTR::null(),
                Definition: PCSTR::null(),
            },
        ];
        let result = D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            batch_resources.then_some(defines.as_ptr()),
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
                    "compute shader compile failed: {}",
                    String::from_utf8_lossy(text)
                );
            }
            return Err(anyhow!("compute shader compile failed: {e}"));
        }
        let code = code.ok_or_else(|| anyhow!("shader compiler returned no bytecode"))?;
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_overscan_leaves_identity_unchanged() {
        assert_eq!(
            auto_overscan_transform(TransformSample::IDENTITY, 2560, 1440),
            TransformSample::IDENTITY
        );
    }

    #[test]
    fn auto_overscan_covers_shake_translation_and_rotation() {
        let transform = TransformSample {
            x_px: 18.0,
            y_px: -10.0,
            scale: 1.0,
            rotation_radians: 3.0f64.to_radians(),
            ..TransformSample::IDENTITY
        };
        let adjusted = auto_overscan_transform(transform, 2560, 1440);
        assert!(
            adjusted.scale > 1.03,
            "shake should add overscan: {}",
            adjusted.scale
        );
        assert!(adjusted.scale < 1.2);
        assert_eq!(adjusted.x_px, transform.x_px);
        assert_eq!(adjusted.rotation_radians, transform.rotation_radians);
    }

    #[test]
    fn auto_overscan_does_not_reduce_authored_punch_scale() {
        let transform = TransformSample {
            scale: 1.12,
            ..TransformSample::IDENTITY
        };
        let adjusted = auto_overscan_transform(transform, 2560, 1440);
        assert_eq!(adjusted.scale, 1.12);
    }

    #[test]
    fn auto_overscan_caps_impossible_translation() {
        let transform = TransformSample {
            x_px: 100.0,
            scale: 1.0,
            ..TransformSample::IDENTITY
        };
        let adjusted = auto_overscan_transform(transform, 320, 192);
        assert_eq!(adjusted.scale, 2.0);
    }
}
