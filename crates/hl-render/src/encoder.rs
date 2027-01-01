use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PSCreateMemoryPropertyStore};
use windows::core::{Interface, PCSTR};

use hl_editlist::OutputTransfer;

use crate::color::output_yuv_encode_params;
use crate::framestore::YuvPixelFormat;
use crate::gpu::Gpu;

struct EncoderSurface {
    texture: ID3D11Texture2D,
    y_uav: ID3D11UnorderedAccessView,
    uv_uav: ID3D11UnorderedAccessView,
}

pub struct Nv12Converter {
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    input_srv: ID3D11ShaderResourceView,
    src: (u32, u32),
    dst: (u32, u32),
    format: YuvPixelFormat,
    transfer: OutputTransfer,
    free_surfaces: Vec<EncoderSurface>,
    surface_views: HashMap<usize, (ID3D11UnorderedAccessView, ID3D11UnorderedAccessView)>,
}

const CONVERT_SHADER: &str = r#"
cbuffer ConvertParams : register(b0) {
    float4 src_size;
    float4 dst_size; // width, height, source pixels per output x/y
    float4 encode0; // integer y offset, y scale, chroma center, chroma scale
    float4 encode1; // Yr, Yg, Yb, Cb divisor
    float4 encode2; // Cr divisor, normalized output-code scale, unused, unused
};

Texture2D<float4> src_texture : register(t0);
RWTexture2D<float> dst_y : register(u0);
RWTexture2D<float2> dst_uv : register(u1);
SamplerState linear_sampler : register(s0);

float hash_noise(uint2 pos, uint channel) {
    uint h = pos.x * 1664525u + pos.y * 1013904223u + channel * 2246822519u;
    h ^= h >> 16;
    h *= 2246822519u;
    h ^= h >> 13;
    return float(h & 0x00ffffffu) / 16777216.0;
}

// Triangular dither of half an output code. It is deterministic by output
// pixel/channel and reduces quantization banding without temporal crawling.
float quantize_code(float code, uint2 pos, uint channel) {
    float noise = (hash_noise(pos, channel) + hash_noise(pos, channel + 17u)) * 0.5 - 0.5;
    return floor(code + noise + 0.5) * encode2.y;
}
float3 rgb_to_output_limited(float3 rgb, uint2 pos) {
    rgb = saturate(rgb);
    float y = dot(rgb, encode1.xyz);
    float cb = (rgb.b - y) / encode1.w;
    float cr = (rgb.r - y) / encode2.x;
    return float3(
        quantize_code(encode0.x + encode0.y * y, pos, 0u),
        quantize_code(encode0.z + encode0.w * cb, pos, 1u),
        quantize_code(encode0.z + encode0.w * cr, pos, 2u));
}

float3 sample_bilinear(float2 normalized) {
    return src_texture.SampleLevel(linear_sampler, normalized, 0).rgb;
}

float overlap1(float a0, float a1, float b0, float b1) {
    return max(min(a1, b1) - max(a0, b0), 0.0);
}

float sinc(float x) {
    return abs(x) < 0.0001 ? 1.0 : sin(3.14159265 * x) / (3.14159265 * x);
}

float lanczos2(float x) {
    x = abs(x);
    return x >= 2.0 ? 0.0 : sinc(x) * sinc(x * 0.5);
}

float3 sample_lanczos(float2 normalized) {
    if (dst_size.z <= 1.01 && dst_size.w <= 1.01) {
        return sample_bilinear(normalized);
    }
    float2 scale = max(dst_size.zw, float2(1.0, 1.0));
    float2 center = normalized * src_size.xy;
    float radius_x = min(2.0 * scale.x, 8.0);
    float radius_y = min(2.0 * scale.y, 8.0);
    int x0 = max((int)floor(center.x - radius_x), 0);
    int y0 = max((int)floor(center.y - radius_y), 0);
    int x1 = min((int)ceil(center.x + radius_x), (int)src_size.x - 1);
    int y1 = min((int)ceil(center.y + radius_y), (int)src_size.y - 1);
    float3 acc = float3(0.0, 0.0, 0.0);
    float weight_sum = 0.0;
    [loop]
    for (int y = y0; y <= y1; y++) {
        float wy = lanczos2(((float)y + 0.5 - center.y) / scale.y);
        [loop]
        for (int x = x0; x <= x1; x++) {
            float wx = lanczos2(((float)x + 0.5 - center.x) / scale.x);
            float w = wx * wy;
            acc += src_texture.Load(int3(x, y, 0)).rgb * w;
            weight_sum += w;
        }
    }
    return weight_sum > 0.0001 ? acc / weight_sum : sample_bilinear(normalized);
}

float3 sample_area(float2 normalized) {
    float2 scale = dst_size.zw;
    if (scale.x <= 2.5 && scale.y <= 2.5) {
        return sample_lanczos(normalized);
    }
    float2 center = normalized * src_size.xy;
    float2 lo = center - 0.5 * scale;
    float2 hi = center + 0.5 * scale;
    int x0 = max((int)floor(lo.x), 0);
    int y0 = max((int)floor(lo.y), 0);
    int x1 = min((int)ceil(hi.x), (int)src_size.x);
    int y1 = min((int)ceil(hi.y), (int)src_size.y);
    float3 acc = float3(0.0, 0.0, 0.0);
    float weight_sum = 0.0;
    [loop]
    for (int y = y0; y < y1; y++) {
        float wy = overlap1(lo.y, hi.y, (float)y, (float)(y + 1));
        [loop]
        for (int x = x0; x < x1; x++) {
            float wx = overlap1(lo.x, hi.x, (float)x, (float)(x + 1));
            float w = wx * wy;
            acc += src_texture.Load(int3(x, y, 0)).rgb * w;
            weight_sum += w;
        }
    }
    return weight_sum > 0.0 ? acc / weight_sum : sample_bilinear(normalized);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint width;
    uint height;
    dst_y.GetDimensions(width, height);
    if (id.x < width && id.y < height) {
        float2 normalized = (float2(id.xy) + 0.5) / float2(width, height);
        float3 yuv = rgb_to_output_limited(sample_area(normalized), id.xy);
        dst_y[id.xy] = yuv.x;
    }
    uint uv_width;
    uint uv_height;
    dst_uv.GetDimensions(uv_width, uv_height);
    if (id.x < uv_width && id.y < uv_height) {
        // MPEG-style 4:2:0 chroma siting: horizontally co-sited with the
        // left luma column and vertically centered between the two lines.
        float2 normalized = float2(
            (2.0 * id.x + 0.5) / width,
            (2.0 * id.y + 1.0) / height);
        float3 yuv = rgb_to_output_limited(sample_area(normalized), id.xy);
        dst_uv[id.xy] = yuv.yz;
    }
}
"#;

#[repr(C)]
struct ConvertConstants {
    src_size: [f32; 4],
    dst_size: [f32; 4],
    encode0: [f32; 4],
    encode1: [f32; 4],
    encode2: [f32; 4],
}

impl Nv12Converter {
    pub fn new(
        gpu: &Gpu,
        input: &ID3D11Texture2D,
        src: (u32, u32),
        dst: (u32, u32),
    ) -> Result<Self> {
        Self::new_with_format(
            gpu,
            input,
            src,
            dst,
            YuvPixelFormat::Nv12,
            OutputTransfer::Sdr,
        )
    }

    pub fn new_with_format(
        gpu: &Gpu,
        input: &ID3D11Texture2D,
        src: (u32, u32),
        dst: (u32, u32),
        format: YuvPixelFormat,
        transfer: OutputTransfer,
    ) -> Result<Self> {
        unsafe {
            let shader = compile_convert_shader(&gpu.device())?;
            let mut input_srv = None;
            gpu.device()
                .CreateShaderResourceView(input, None, Some(&mut input_srv))
                .context("create FP16 conversion input SRV")?;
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
                .context("create conversion sampler")?;
            let constant_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<ConvertConstants>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut constants = None;
            gpu.device()
                .CreateBuffer(&constant_desc, None, Some(&mut constants))
                .context("create conversion constant buffer")?;
            Ok(Self {
                shader,
                sampler: sampler.ok_or_else(|| anyhow!("no conversion sampler"))?,
                constants: constants.ok_or_else(|| anyhow!("no conversion constants"))?,
                input_srv: input_srv.ok_or_else(|| anyhow!("no FP16 conversion input SRV"))?,
                src,
                dst,
                format,
                transfer,
                free_surfaces: Vec::new(),
                surface_views: HashMap::new(),
            })
        }
    }

    /// Return an encoder surface whose asynchronous AMF input ownership has
    /// completed. Media Foundation does not expose the same ownership boundary,
    /// so callers must only recycle surfaces returned by the direct AMF output
    /// worker; other encoders continue to receive freshly allocated surfaces.
    pub fn recycle_surface(&mut self, texture: ID3D11Texture2D) {
        const FREE_SURFACE_LIMIT: usize = 32;
        let key = texture.as_raw() as usize;
        let views = self.surface_views.remove(&key);
        if self.free_surfaces.len() >= FREE_SURFACE_LIMIT {
            return;
        }
        let Some((y_uav, uv_uav)) = views else {
            return;
        };
        self.free_surfaces.push(EncoderSurface {
            texture,
            y_uav,
            uv_uav,
        });
    }

    pub fn convert(&mut self, gpu: &Gpu) -> Result<ID3D11Texture2D> {
        // MF may keep input surfaces alive asynchronously. Reusing a ring there
        // silently rewrites queued frames (the synthetic barcode test catches
        // this), so MF frames still allocate fresh surfaces. Direct AMF reports
        // exact input completion through its output worker; those surfaces are
        // returned with recycle_surface and reused here without copying pixels.
        let surface = match self.free_surfaces.pop() {
            Some(surface) => surface,
            None => self.create_surface(gpu)?,
        };
        let output = surface.texture.clone();
        let y_uav = surface.y_uav;
        let uv_uav = surface.uv_uav;
        // MF encoders never return input surfaces, so their views would
        // otherwise accumulate for the whole render. Bound the map; losing a
        // view only means that surface is not recycled (a fresh one is made).
        const SURFACE_VIEW_LIMIT: usize = 32;
        if self.surface_views.len() >= SURFACE_VIEW_LIMIT {
            self.surface_views.clear();
        }
        self.surface_views
            .insert(output.as_raw() as usize, (y_uav.clone(), uv_uav.clone()));
        let bit_depth = if self.format == YuvPixelFormat::P010 {
            10
        } else {
            8
        };
        let (encode_range, encode_coefficients) =
            output_yuv_encode_params(bit_depth, self.transfer);
        let normalized_code_scale = if bit_depth > 8 {
            64.0 / 65_535.0
        } else {
            1.0 / 255.0
        };
        let constants = ConvertConstants {
            src_size: [
                self.src.0 as f32,
                self.src.1 as f32,
                1.0 / self.src.0 as f32,
                1.0 / self.src.1 as f32,
            ],
            dst_size: [
                self.dst.0 as f32,
                self.dst.1 as f32,
                self.src.0 as f32 / self.dst.0 as f32,
                self.src.1 as f32 / self.dst.1 as f32,
            ],
            encode0: encode_range,
            encode1: [
                encode_coefficients[0],
                encode_coefficients[1],
                encode_coefficients[2],
                encode_coefficients[3],
            ],
            encode2: [encode_coefficients[4], normalized_code_scale, 0.0, 0.0],
        };
        unsafe {
            gpu.context().UpdateSubresource(
                &self.constants,
                0,
                None,
                (&constants as *const ConvertConstants).cast(),
                0,
                0,
            );
            gpu.context().CSSetShader(&self.shader, None);
            gpu.context()
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            gpu.context()
                .CSSetShaderResources(0, Some(&[Some(self.input_srv.clone())]));
            gpu.context()
                .CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            let uavs = [Some(y_uav), Some(uv_uav)];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 2, Some(uavs.as_ptr()), None);
            gpu.context()
                .Dispatch(self.dst.0.div_ceil(8), self.dst.1.div_ceil(8), 1);
            let none_uavs: [Option<ID3D11UnorderedAccessView>; 2] = [None, None];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 2, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
            gpu.context().CSSetShaderResources(0, Some(&none_srvs));
        }
        Ok(output)
    }

    fn create_surface(&mut self, gpu: &Gpu) -> Result<EncoderSurface> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.dst.0,
                Height: self.dst.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: self.format.dxgi(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                // AMD accepts VIDEO_ENCODER on NV12 but rejects it on P010.
                // Media Foundation only needs a shared/default DXGI surface;
                // keep the legacy NV12 flag and use UAV-only for 10-bit.
                BindFlags: if self.format == YuvPixelFormat::Nv12 {
                    (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32
                } else {
                    D3D11_BIND_UNORDERED_ACCESS.0 as u32
                },
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut output = None;
            gpu.device()
                .CreateTexture2D(&desc, None, Some(&mut output))
                .context("create NV12/P010 encoder texture")?;
            let output = output.ok_or_else(|| anyhow!("no NV12/P010 encoder texture"))?;
            let (y_format, uv_format) = match self.format {
                YuvPixelFormat::Nv12 => (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM),
                YuvPixelFormat::P010 => (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM),
            };
            let y_uav = create_plane_uav(gpu, &output, y_format)?;
            let uv_uav = create_plane_uav(gpu, &output, uv_format)?;
            Ok(EncoderSurface {
                texture: output,
                y_uav,
                uv_uav,
            })
        }
    }
}

fn create_plane_uav(
    gpu: &Gpu,
    texture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
) -> Result<ID3D11UnorderedAccessView> {
    unsafe {
        let mut desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: format,
            ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        desc.Anonymous.Texture2D = D3D11_TEX2D_UAV { MipSlice: 0 };
        let mut view = None;
        gpu.device()
            .CreateUnorderedAccessView(texture, Some(&desc), Some(&mut view))
            .with_context(|| format!("create NV12 plane UAV {format:?}"))?;
        view.ok_or_else(|| anyhow!("no NV12 plane UAV"))
    }
}

fn compile_convert_shader(device: &ID3D11Device) -> Result<ID3D11ComputeShader> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let result = D3DCompile(
            CONVERT_SHADER.as_ptr().cast(),
            CONVERT_SHADER.len(),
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
                    "NV12 conversion shader compile failed: {}",
                    String::from_utf8_lossy(text)
                );
            }
            return Err(anyhow!("NV12 conversion shader compile failed: {e}"));
        }
        let code = code.ok_or_else(|| anyhow!("shader compiler returned no bytecode"))?;
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let mut shader = None;
        device
            .CreateComputeShader(bytes, None, Some(&mut shader))
            .context("CreateComputeShader(NV12 conversion)")?;
        shader.ok_or_else(|| anyhow!("CreateComputeShader returned none"))
    }
}

fn set_limited_color_attributes(media_type: &IMFMediaType, transfer: OutputTransfer) -> Result<()> {
    unsafe {
        let (primaries, transfer_function, matrix) = match transfer {
            OutputTransfer::Sdr => (
                MFVideoPrimaries_BT709.0 as u32,
                MFVideoTransFunc_709.0 as u32,
                MFVideoTransferMatrix_BT709.0 as u32,
            ),
            OutputTransfer::Pq => (
                MFVideoPrimaries_BT2020.0 as u32,
                MFVideoTransFunc_2084.0 as u32,
                MFVideoTransferMatrix_BT2020_10.0 as u32,
            ),
            OutputTransfer::Hlg => (
                MFVideoPrimaries_BT2020.0 as u32,
                MFVideoTransFunc_HLG.0 as u32,
                MFVideoTransferMatrix_BT2020_10.0 as u32,
            ),
        };
        media_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, primaries)?;
        media_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer_function)?;
        media_type.SetUINT32(&MF_MT_YUV_MATRIX, matrix)?;
        media_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    }
    Ok(())
}

fn gop_size_frames(fps_num: u32, fps_den: u32) -> u32 {
    (((fps_num as f64 / fps_den.max(1) as f64) * 2.0)
        .round()
        .max(1.0)) as u32
}

fn encoder_property_store(bitrate: u32, gop_size: u32) -> Result<IPropertyStore> {
    unsafe {
        let mut raw = std::ptr::null_mut();
        PSCreateMemoryPropertyStore(&IPropertyStore::IID, &mut raw)
            .context("PSCreateMemoryPropertyStore")?;
        if raw.is_null() {
            bail!("PSCreateMemoryPropertyStore returned null");
        }
        let store = IPropertyStore::from_raw(raw);
        for (key, value) in [
            (
                CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_CBR.0 as u32,
            ),
            (CODECAPI_AVEncCommonMeanBitRate, bitrate),
            (CODECAPI_AVEncCommonMaxBitRate, bitrate),
            (CODECAPI_AVEncCommonBufferSize, bitrate / 8),
            (CODECAPI_AVEncMPVGOPSize, gop_size),
        ] {
            let property_key = PROPERTYKEY { fmtid: key, pid: 0 };
            store
                .SetValue(&property_key, &PROPVARIANT::from(value))
                .with_context(|| format!("encoder property store SetValue {key:?}"))?;
        }
        Ok(store)
    }
}

fn configure_encoder_rate_control(
    writer: &IMFSinkWriter,
    stream_index: u32,
    bitrate: u32,
    software_threading: bool,
    gop_size: u32,
) -> Result<(String, String, ICodecAPI)> {
    unsafe {
        let ex: IMFSinkWriterEx = writer
            .cast()
            .context("sink writer does not expose IMFSinkWriterEx")?;
        let mut category = windows::core::GUID::zeroed();
        let mut transform = None;
        ex.GetTransformForStream(stream_index, 0, Some(&mut category), &mut transform)
            .context("IMFSinkWriterEx::GetTransformForStream")?;
        let transform =
            transform.ok_or_else(|| anyhow!("sink writer returned no encoder transform"))?;
        let name = transform
            .GetAttributes()
            .ok()
            .and_then(|attrs| {
                attrs
                    .GetStringLength(&MFT_FRIENDLY_NAME_Attribute)
                    .ok()
                    .and_then(|len| {
                        let mut buf = vec![0u16; len as usize + 1];
                        attrs
                            .GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None)
                            .ok()
                            .map(|_| String::from_utf16_lossy(&buf[..len as usize]))
                    })
            })
            .unwrap_or_else(|| "unknown encoder".to_string());
        let codec_api: ICodecAPI = transform
            .cast()
            .context("encoder transform does not expose ICodecAPI")?;
        let mut log = Vec::new();
        set_codec_u32(
            &codec_api,
            &CODECAPI_AVEncCommonRateControlMode,
            eAVEncCommonRateControlMode_CBR.0 as u32,
            "RateControlMode=CBR",
            &mut log,
        );
        set_codec_u32(
            &codec_api,
            &CODECAPI_AVEncCommonMeanBitRate,
            bitrate,
            "MeanBitRate",
            &mut log,
        );
        set_codec_u32(
            &codec_api,
            &CODECAPI_AVEncCommonMaxBitRate,
            bitrate,
            "MaxBitRate",
            &mut log,
        );
        set_codec_u32(
            &codec_api,
            &CODECAPI_AVEncCommonBufferSize,
            bitrate / 8,
            "BufferSize",
            &mut log,
        );
        set_codec_u32(
            &codec_api,
            &CODECAPI_AVEncMPVGOPSize,
            gop_size,
            "GOPSize",
            &mut log,
        );
        if software_threading {
            set_codec_bool(
                &codec_api,
                &CODECAPI_AVLowLatencyMode,
                false,
                "LowLatencyMode=false",
                &mut log,
            );
            set_codec_u32(
                &codec_api,
                &CODECAPI_AVEncNumWorkerThreads,
                16,
                "NumWorkerThreads=16",
                &mut log,
            );
        }
        Ok((name, log.join("; "), codec_api))
    }
}

fn set_codec_bool(
    codec_api: &ICodecAPI,
    key: &windows::core::GUID,
    value: bool,
    label: &str,
    log: &mut Vec<String>,
) {
    unsafe {
        let result = codec_api.SetValue(key, &VARIANT::from(value));
        let readback = codec_api
            .GetValue(key)
            .map(|v| format!("readback-vt-{:?}", v.vt()))
            .unwrap_or_else(|e| format!("readback-error-{e:?}"));
        log.push(match result {
            Ok(()) => format!("{label}:set/{readback}"),
            Err(e) => format!("{label}:set-error-{e:?}/{readback}"),
        });
    }
}

fn set_codec_u32(
    codec_api: &ICodecAPI,
    key: &windows::core::GUID,
    value: u32,
    label: &str,
    log: &mut Vec<String>,
) {
    unsafe {
        match codec_api.SetValue(key, &VARIANT::from(value)) {
            Ok(()) => {
                let readback = codec_api
                    .GetValue(key)
                    .ok()
                    .map(|v| format!("{:?}", v.vt()))
                    .unwrap_or_else(|| "unreadable".to_string());
                log.push(format!("{label}={value}:set/readback-vt-{readback}"))
            }
            Err(e) => log.push(format!("{label}:set-failed:{e}")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Nv12EncoderSettings {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub bitrate: u32,
    pub use_hardware: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct AacEncoderSettings {
    pub sample_rate: u32,
    pub channels: u32,
    pub bitrate: u32,
}

pub struct Nv12Encoder {
    writer: IMFSinkWriter,
    path: PathBuf,
    pub encoder_name: String,
    pub codec_api_log: String,
    stream_index: u32,
    audio_stream_index: Option<u32>,
    audio_frame_index: i64,
    audio_sample_rate: u32,
    audio_channels: u32,
    frame_duration_100ns: i64,
    frame_index: i64,
    fps_num: u32,
    fps_den: u32,
    transfer: OutputTransfer,
    codec_api: Option<ICodecAPI>,
    gop_size: u32,
}

impl Nv12Encoder {
    pub fn new(gpu: &Gpu, path: &Path, settings: &Nv12EncoderSettings) -> Result<Self> {
        Self::new_with_audio(gpu, path, settings, None)
    }

    pub fn new_with_audio(
        gpu: &Gpu,
        path: &Path,
        settings: &Nv12EncoderSettings,
        audio: Option<AacEncoderSettings>,
    ) -> Result<Self> {
        Self::new_with_audio_and_color(gpu, path, settings, audio, 8, OutputTransfer::Sdr)
    }

    pub fn new_with_audio_and_color(
        gpu: &Gpu,
        path: &Path,
        settings: &Nv12EncoderSettings,
        audio: Option<AacEncoderSettings>,
        bit_depth: u8,
        transfer: OutputTransfer,
    ) -> Result<Self> {
        let Nv12EncoderSettings {
            codec,
            width,
            height,
            fps_num,
            fps_den,
            bitrate,
            use_hardware,
        } = settings.clone();
        let codec = codec.as_str();
        unsafe {
            let attrs = {
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 4).context("MFCreateAttributes")?;
                attrs.ok_or_else(|| anyhow!("no sink attributes"))?
            };
            attrs.SetUINT32(
                &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                u32::from(use_hardware),
            )?;
            attrs.SetUINT32(&MF_LOW_LATENCY, 0)?;
            let gop_size = gop_size_frames(fps_num, fps_den);
            let encoder_store = encoder_property_store(bitrate, gop_size)?;
            attrs
                .SetUnknown(&MF_SINK_WRITER_ENCODER_CONFIG, &encoder_store)
                .context("set sink encoder property store")?;
            attrs
                .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &gpu.manager())
                .context("set sink D3D manager")?;
            let wide: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let writer = MFCreateSinkWriterFromURL(
                windows::core::PCWSTR::from_raw(wide.as_ptr()),
                None,
                &attrs,
            )
            .context("MFCreateSinkWriterFromURL")?;

            let output_type = MFCreateMediaType().context("output media type")?;
            output_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            let subtype = match codec {
                "hevc" => MFVideoFormat_HEVC,
                "h264" => MFVideoFormat_H264,
                _ => bail!("unsupported encoder codec {codec}"),
            };
            output_type.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            output_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
            output_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps_num as u64) << 32) | fps_den as u64)?;
            output_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            output_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            if codec == "hevc" && bit_depth > 8 {
                output_type.SetUINT32(
                    &MF_MT_VIDEO_PROFILE,
                    eAVEncH265VProfile_Main_420_10.0 as u32,
                )?;
            }
            output_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            output_type.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, gop_size)?;
            set_limited_color_attributes(&output_type, transfer)
                .context("set compressed output color attributes")?;
            let stream_index = writer.AddStream(&output_type).context("sink AddStream")?;

            let input_type = MFCreateMediaType().context("input media type")?;
            input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input_type.SetGUID(
                &MF_MT_SUBTYPE,
                if bit_depth > 8 {
                    &MFVideoFormat_P010
                } else {
                    &MFVideoFormat_NV12
                },
            )?;
            input_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps_num as u64) << 32) | fps_den as u64)?;
            input_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            input_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_limited_color_attributes(&input_type, transfer)
                .context("set NV12 input color attributes")?;
            let mut encoding_params = None;
            MFCreateAttributes(&mut encoding_params, 4).context("encoder parameter attributes")?;
            let encoding_params =
                encoding_params.ok_or_else(|| anyhow!("no encoder parameters"))?;
            encoding_params.SetUINT32(
                &CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_CBR.0 as u32,
            )?;
            encoding_params.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, bitrate)?;
            encoding_params.SetUINT32(&CODECAPI_AVEncCommonMaxBitRate, bitrate)?;
            encoding_params.SetUINT32(&CODECAPI_AVEncCommonBufferSize, bitrate / 8)?;
            encoding_params.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop_size)?;
            writer
                .SetInputMediaType(stream_index, &input_type, Some(&encoding_params))
                .context("sink SetInputMediaType")?;

            let mut audio_stream_index = None;
            let mut audio_sample_rate = 0;
            let mut audio_channels = 0;
            if let Some(audio) = audio {
                let audio_output = MFCreateMediaType().context("AAC output media type")?;
                audio_output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                audio_output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                audio_output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, audio.channels)?;
                audio_output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio.sample_rate)?;
                audio_output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, audio.bitrate / 8)?;
                audio_output.SetUINT32(&MF_MT_AUDIO_PREFER_WAVEFORMATEX, 1)?;
                audio_output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                let index = writer
                    .AddStream(&audio_output)
                    .context("sink AddStream(AAC)")?;

                let audio_input = MFCreateMediaType().context("PCM input media type")?;
                audio_input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                audio_input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                audio_input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, audio.channels)?;
                audio_input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio.sample_rate)?;
                audio_input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                let block_align = audio.channels * 2;
                audio_input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
                audio_input.SetUINT32(
                    &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                    audio.sample_rate * block_align,
                )?;
                audio_input.SetUINT32(&MF_MT_AUDIO_PREFER_WAVEFORMATEX, 1)?;
                writer
                    .SetInputMediaType(index, &audio_input, None)
                    .context("sink SetInputMediaType(AAC PCM input)")?;
                audio_stream_index = Some(index);
                audio_sample_rate = audio.sample_rate;
                audio_channels = audio.channels;
            }

            let (encoder_name, codec_api_log, codec_api) = configure_encoder_rate_control(
                &writer,
                stream_index,
                bitrate,
                !use_hardware,
                gop_size,
            )
            .map(|(name, log, api)| (name, log, Some(api)))
            .unwrap_or_else(|e| {
                (
                    "unavailable".to_string(),
                    format!("rate-control query failed: {e:#}"),
                    None,
                )
            });
            writer.BeginWriting().context("sink BeginWriting")?;
            Ok(Self {
                writer,
                path: path.to_path_buf(),
                encoder_name,
                codec_api_log,
                stream_index,
                audio_stream_index,
                audio_frame_index: 0,
                audio_sample_rate,
                audio_channels,
                frame_duration_100ns: ((10_000_000u128 * fps_den as u128 + fps_num as u128 / 2)
                    / fps_num as u128) as i64,
                frame_index: 0,
                fps_num,
                fps_den,
                transfer,
                codec_api,
                gop_size,
            })
        }
    }

    pub fn write_frame(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                .context("MFCreateDXGISurfaceBuffer")?;
            if let Ok(b2) = buffer.cast::<IMF2DBuffer>()
                && let Ok(len) = b2.GetContiguousLength()
            {
                let _ = buffer.SetCurrentLength(len);
            }
            self.write_buffer(&buffer)?;
        }
        Ok(())
    }

    pub fn write_nv12_bytes(&mut self, data: &[u8]) -> Result<()> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(data.len().max(1) as u32)
                .context("MFCreateMemoryBuffer for synthetic NV12")?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            self.write_buffer(&buffer)
        }
    }

    pub fn write_audio_pcm(&mut self, samples: &[i16]) -> Result<()> {
        let Some(stream_index) = self.audio_stream_index else {
            bail!("encoder was created without an AAC audio stream");
        };
        if samples.is_empty() {
            return Ok(());
        }
        if !samples.len().is_multiple_of(self.audio_channels as usize) {
            bail!("PCM sample count is not divisible by the channel count");
        }
        let frames = samples.len() / self.audio_channels as usize;
        unsafe {
            let bytes =
                std::slice::from_raw_parts(samples.as_ptr().cast::<u8>(), samples.len() * 2);
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)
                .context("MFCreateMemoryBuffer for PCM audio")?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample().context("audio MFCreateSample")?;
            sample.AddBuffer(&buffer)?;
            let rate = self.audio_sample_rate as u128;
            let start = ((self.audio_frame_index as u128 * 10_000_000 + rate / 2) / rate) as i64;
            let end_frame = self.audio_frame_index as u128 + frames as u128;
            let end = ((end_frame * 10_000_000 + rate / 2) / rate) as i64;
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration((end - start).max(1))?;
            self.writer
                .WriteSample(stream_index, &sample)
                .context("sink WriteSample(AAC PCM)")?;
            self.audio_frame_index += frames as i64;
        }
        Ok(())
    }

    fn write_buffer(&mut self, buffer: &IMFMediaBuffer) -> Result<()> {
        unsafe {
            let sample = MFCreateSample().context("encoder MFCreateSample")?;
            sample.AddBuffer(buffer)?;
            let time = ((self.frame_index as u128 * 10_000_000u128 * self.fps_den as u128
                + self.fps_num as u128 / 2)
                / self.fps_num as u128) as i64;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(self.frame_duration_100ns)?;
            if self.gop_size > 0
                && self.frame_index % i64::from(self.gop_size) == 0
                && let Some(codec_api) = &self.codec_api
            {
                let _ = codec_api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            self.writer
                .WriteSample(self.stream_index, &sample)
                .context("sink WriteSample")?;
            self.frame_index += 1;
            Ok(())
        }
    }

    pub fn finalize(self) -> Result<()> {
        let Self {
            writer,
            path,
            transfer,
            ..
        } = self;
        unsafe {
            writer.Finalize().context("sink Finalize")?;
        }
        drop(writer);
        crate::input::mp4color::ensure_output_colr(&path, transfer).with_context(|| {
            format!(
                "write deterministic output color metadata to {}",
                path.display()
            )
        })?;
        Ok(())
    }
}

/// Standalone AAC encoder used by GOP-bridge smart rendering. Encoding one
/// continuous output-time audio stream avoids cutting AAC access units at video
/// GOP bridge boundaries or inventing per-boundary priming packets.
pub struct AacEncoder {
    writer: IMFSinkWriter,
    stream_index: u32,
    audio_frame_index: i64,
    sample_rate: u32,
    channels: u32,
}

impl AacEncoder {
    pub fn new(path: &Path, settings: AacEncoderSettings) -> Result<Self> {
        unsafe {
            let attrs = {
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 2).context("MFCreateAttributes(AAC)")?;
                attrs.ok_or_else(|| anyhow!("no AAC sink attributes"))?
            };
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;
            let wide: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let writer = MFCreateSinkWriterFromURL(
                windows::core::PCWSTR::from_raw(wide.as_ptr()),
                None,
                &attrs,
            )
            .context("MFCreateSinkWriterFromURL(AAC)")?;

            let output = MFCreateMediaType().context("AAC output media type")?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, settings.channels)?;
            output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, settings.sample_rate)?;
            output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, settings.bitrate / 8)?;
            output.SetUINT32(&MF_MT_AUDIO_PREFER_WAVEFORMATEX, 1)?;
            output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            let stream_index = writer.AddStream(&output).context("AAC AddStream")?;

            let input = MFCreateMediaType().context("AAC PCM input media type")?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, settings.channels)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, settings.sample_rate)?;
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            let block_align = settings.channels * 2;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
            input.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                settings.sample_rate * block_align,
            )?;
            input.SetUINT32(&MF_MT_AUDIO_PREFER_WAVEFORMATEX, 1)?;
            writer
                .SetInputMediaType(stream_index, &input, None)
                .context("AAC SetInputMediaType")?;
            writer.BeginWriting().context("AAC BeginWriting")?;
            Ok(Self {
                writer,
                stream_index,
                audio_frame_index: 0,
                sample_rate: settings.sample_rate,
                channels: settings.channels,
            })
        }
    }

    pub fn write_pcm(&mut self, samples: &[i16]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        if !samples.len().is_multiple_of(self.channels as usize) {
            bail!("PCM sample count is not divisible by the channel count");
        }
        let frames = samples.len() / self.channels as usize;
        unsafe {
            let bytes =
                std::slice::from_raw_parts(samples.as_ptr().cast::<u8>(), samples.len() * 2);
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)
                .context("MFCreateMemoryBuffer(AAC PCM)")?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample().context("AAC MFCreateSample")?;
            sample.AddBuffer(&buffer)?;
            let rate = self.sample_rate as u128;
            let start = ((self.audio_frame_index as u128 * 10_000_000 + rate / 2) / rate) as i64;
            let end_frame = self.audio_frame_index as u128 + frames as u128;
            let end = ((end_frame * 10_000_000 + rate / 2) / rate) as i64;
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration((end - start).max(1))?;
            self.writer
                .WriteSample(self.stream_index, &sample)
                .context("AAC WriteSample")?;
            self.audio_frame_index += frames as i64;
        }
        Ok(())
    }

    pub fn finalize(self) -> Result<()> {
        unsafe {
            self.writer.Finalize().context("AAC sink Finalize")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gop_size_frames_uses_two_seconds() {
        assert_eq!(gop_size_frames(60, 1), 120);
        assert_eq!(gop_size_frames(30, 1), 60);
        assert_eq!(gop_size_frames(60000, 1001), 120);
    }
}
