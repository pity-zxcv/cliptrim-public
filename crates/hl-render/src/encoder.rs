use std::mem::ManuallyDrop;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PSCreateMemoryPropertyStore};
use windows::core::Interface;

use crate::gpu::Gpu;

pub struct Nv12Converter {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input_view: ID3D11VideoProcessorInputView,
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
                gpu.device().cast().context("no ID3D11VideoDevice")?;
            let video_context: ID3D11VideoContext1 = gpu
                .context()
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
                _src: src,
                dst,
            })
        }
    }

    pub fn convert(&mut self, gpu: &Gpu) -> Result<ID3D11Texture2D> {
        // MF may keep input surfaces alive asynchronously. Reusing a small ring
        // silently rewrites queued frames (the synthetic barcode test catches
        // this), so each frame gets a fresh surface. Nv12Encoder drops them as
        // sink-writer statistics report completion, bounding live memory.
        let (output, output_view) = self.create_surface(gpu)?;
        unsafe {
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
                ..Default::default()
            };
            let result = self.video_context.VideoProcessorBlt(
                &self.processor,
                &output_view,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result.context("VideoProcessorBlt RGBA16F -> NV12")?;
        }
        Ok(output)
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
            gpu.device()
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

fn encoder_property_store(bitrate: u32) -> Result<IPropertyStore> {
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
) -> Result<(String, String)> {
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
        Ok((name, log.join("; ")))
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
            attrs.SetUINT32(&MF_LOW_LATENCY, u32::from(use_hardware))?;
            let encoder_store = encoder_property_store(bitrate)?;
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
            output_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            let stream_index = writer.AddStream(&output_type).context("sink AddStream")?;

            let input_type = MFCreateMediaType().context("input media type")?;
            input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps_num as u64) << 32) | fps_den as u64)?;
            input_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            input_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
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

            let (encoder_name, codec_api_log) =
                configure_encoder_rate_control(&writer, stream_index, bitrate, !use_hardware)
                    .unwrap_or_else(|e| {
                        (
                            "unavailable".to_string(),
                            format!("rate-control query failed: {e:#}"),
                        )
                    });
            writer.BeginWriting().context("sink BeginWriting")?;
            Ok(Self {
                writer,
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
            self.writer
                .WriteSample(self.stream_index, &sample)
                .context("sink WriteSample")?;
            self.frame_index += 1;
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
