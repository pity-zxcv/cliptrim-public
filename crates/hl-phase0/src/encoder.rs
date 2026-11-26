use std::mem::ManuallyDrop;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use crate::gpu::Gpu;

pub struct Nv12Converter {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input_view: ID3D11VideoProcessorInputView,
    surfaces: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next_surface: usize,
    _src: (u32, u32),
    dst: (u32, u32),
}

impl Nv12Converter {
    pub fn new(
        gpu: &Gpu,
        input: &ID3D11Texture2D,
        src: (u32, u32),
        dst: (u32, u32),
    ) -> Result<Self> {
        unsafe {
            let video_device: ID3D11VideoDevice =
                gpu.device.cast().context("no ID3D11VideoDevice")?;
            let video_context: ID3D11VideoContext1 = gpu
                .context
                .cast::<ID3D11VideoContext>()
                .and_then(|c| c.cast::<ID3D11VideoContext1>())
                .context("no ID3D11VideoContext1")?;
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                InputWidth: src.0,
                InputHeight: src.1,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                OutputWidth: dst.0,
                OutputHeight: dst.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&desc)
                .context("CreateVideoProcessorEnumerator")?;
            let in_caps = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_R16G16B16A16_FLOAT)
                .context("check FP16 video-processor input")?;
            if in_caps & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0 {
                bail!("video processor does not accept R16G16B16A16_FLOAT input");
            }
            let out_caps = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_NV12)
                .context("check NV12 video-processor output")?;
            if out_caps & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0 {
                bail!("video processor does not write NV12 output");
            }
            let processor = video_device
                .CreateVideoProcessor(&enumerator, 0)
                .context("CreateVideoProcessor")?;
            let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut input_view = None;
            video_device
                .CreateVideoProcessorInputView(
                    input,
                    &enumerator,
                    &view_desc,
                    Some(&mut input_view),
                )
                .context("CreateVideoProcessorInputView(FP16)")?;
            let input_view = input_view.ok_or_else(|| anyhow!("no FP16 input view"))?;
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            video_context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
            );
            video_context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            let src_rect = rect(src);
            let dst_rect = rect(dst);
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));
            Ok(Self {
                video_device,
                video_context,
                enumerator,
                processor,
                input_view,
                surfaces: Vec::new(),
                next_surface: 0,
                _src: src,
                dst,
            })
        }
    }

    pub fn convert(&mut self, gpu: &Gpu) -> Result<ID3D11Texture2D> {
        unsafe {
            if self.surfaces.is_empty() {
                for _ in 0..16 {
                    self.surfaces.push(self.create_surface(gpu)?);
                }
            }
            let slot = self.next_surface % self.surfaces.len();
            self.next_surface += 1;
            let (output, output_view) = &self.surfaces[slot];
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
                ..Default::default()
            };
            let result = self.video_context.VideoProcessorBlt(
                &self.processor,
                output_view,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result.context("VideoProcessorBlt RGBA16F -> NV12")?;
            Ok(output.clone())
        }
    }

    fn create_surface(
        &self,
        gpu: &Gpu,
    ) -> Result<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.dst.0,
                Height: self.dst.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut output = None;
            gpu.device
                .CreateTexture2D(&desc, None, Some(&mut output))
                .context("create NV12 encoder texture")?;
            let output = output.ok_or_else(|| anyhow!("no NV12 encoder texture"))?;
            let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut output_view = None;
            self.video_device
                .CreateVideoProcessorOutputView(
                    &output,
                    &self.enumerator,
                    &view_desc,
                    Some(&mut output_view),
                )
                .context("CreateVideoProcessorOutputView(NV12)")?;
            Ok((
                output,
                output_view.ok_or_else(|| anyhow!("no NV12 output view"))?,
            ))
        }
    }
}

fn rect((w, h): (u32, u32)) -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: w as i32,
        bottom: h as i32,
    }
}

pub struct Nv12Encoder {
    writer: IMFSinkWriter,
    stream_index: u32,
    frame_duration_100ns: i64,
    next_time_100ns: i64,
}

impl Nv12Encoder {
    pub fn new(
        gpu: &Gpu,
        path: &Path,
        codec: &str,
        width: u32,
        height: u32,
        bitrate: u32,
    ) -> Result<Self> {
        unsafe {
            let attrs = {
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 4).context("MFCreateAttributes")?;
                attrs.ok_or_else(|| anyhow!("no sink attributes"))?
            };
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;
            attrs
                .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &gpu.manager)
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
            output_type.SetUINT64(&MF_MT_FRAME_RATE, (60u64 << 32) | 1)?;
            output_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            output_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            output_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            let stream_index = writer.AddStream(&output_type).context("sink AddStream")?;

            let input_type = MFCreateMediaType().context("input media type")?;
            input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, (60u64 << 32) | 1)?;
            input_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            input_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            writer
                .SetInputMediaType(stream_index, &input_type, None)
                .context("sink SetInputMediaType")?;
            writer.BeginWriting().context("sink BeginWriting")?;
            Ok(Self {
                writer,
                stream_index,
                frame_duration_100ns: 10_000_000 / 60,
                next_time_100ns: 0,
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
            let sample = MFCreateSample().context("encoder MFCreateSample")?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(self.next_time_100ns)?;
            sample.SetSampleDuration(self.frame_duration_100ns)?;
            self.writer
                .WriteSample(self.stream_index, &sample)
                .context("sink WriteSample")?;
            self.next_time_100ns += self.frame_duration_100ns;
            Ok(())
        }
    }

    pub fn finalize(self) -> Result<()> {
        unsafe {
            self.writer.Finalize().context("sink Finalize")?;
        }
        Ok(())
    }
}
