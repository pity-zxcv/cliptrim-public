use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, ID3D11Texture2D,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::Interface;

use crate::gpu::Gpu;
use crate::input::CodecConfig;
use crate::mf::MediaFoundationLease;

pub struct Decoder {
    pub mft: IMFTransform,
    _media_foundation: MediaFoundationLease,
    output_format: windows::core::GUID,
    pub name: String,
    pub gpu_accepted: bool,
}

pub struct DecodedFrame {
    pub sample: IMFSample,
    pub texture: ID3D11Texture2D,
    pub subresource: u32,
}

impl Decoder {
    pub fn new(gpu: &Gpu, codec: &CodecConfig, width: u32, height: u32, fps: u32) -> Result<Self> {
        Self::new_with_output_sample_count(gpu, codec, width, height, fps, 0)
    }

    pub fn new_with_output_sample_count(
        gpu: &Gpu,
        codec: &CodecConfig,
        width: u32,
        height: u32,
        fps: u32,
        minimum_output_samples: u32,
    ) -> Result<Self> {
        let media_foundation = MediaFoundationLease::acquire()?;
        unsafe {
            let subtype = match codec {
                CodecConfig::Av1 { .. } => MFVideoFormat_AV1,
                CodecConfig::Hevc { .. } => MFVideoFormat_HEVC,
                CodecConfig::H264 { .. } => MFVideoFormat_H264,
            };
            let input_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            };
            let output_format = if codec.bit_depth() > 8 {
                MFVideoFormat_P010
            } else {
                MFVideoFormat_NV12
            };
            let output_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: output_format,
            };
            let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            let enum_flags = MFT_ENUM_FLAG(
                MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
            );
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                enum_flags,
                Some(&input_info),
                Some(&output_info),
                &mut activates,
                &mut count,
            )
            .context("MFTEnumEx(video decoder) failed")?;
            if (activates.is_null() || count == 0) && codec.bit_depth() > 8 {
                // Some hardware decoder MFTs accept P010 after negotiation even
                // though their registration only advertises NV12. Retry without
                // the output filter and let negotiate_output_format decide.
                activates = std::ptr::null_mut();
                count = 0;
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_DECODER,
                    enum_flags,
                    Some(&input_info),
                    None,
                    &mut activates,
                    &mut count,
                )
                .context("MFTEnumEx(video decoder, unfiltered output) failed")?;
            }
            if activates.is_null() || count == 0 {
                bail!("no synchronous MF decoder for {}", codec.name());
            }
            let activates_vec: Vec<Option<IMFActivate>> = (0..count as usize)
                .map(|i| std::ptr::read(activates.add(i)))
                .collect();
            CoTaskMemFree(Some(activates as *const _));
            let activate = activates_vec
                .into_iter()
                .flatten()
                .next()
                .ok_or_else(|| anyhow!("decoder activation list was empty"))?;
            let name = friendly_name(&activate);
            let mft = activate
                .ActivateObject::<IMFTransform>()
                .context("activate decoder")?;
            let gpu_accepted = use_gpu(&mft, &gpu.manager());
            if !gpu_accepted {
                let _ = activate.ShutdownObject();
                bail!("{name} did not accept the D3D11 device manager");
            }
            configure_output_surfaces(&mft, minimum_output_samples);

            let input_type = MFCreateMediaType().context("MFCreateMediaType")?;
            input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input_type.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            input_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
            input_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            if matches!(codec, CodecConfig::Hevc { .. }) && codec.bit_depth() > 8 {
                input_type.SetUINT32(
                    &MF_MT_VIDEO_PROFILE,
                    eAVEncH265VProfile_Main_420_10.0 as u32,
                )?;
            }
            mft.SetInputType(0, &input_type, 0)
                .context("decoder SetInputType")?;
            negotiate_output_format(&mft, output_format)?;
            configure_output_surfaces(&mft, minimum_output_samples);
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                mft,
                _media_foundation: media_foundation,
                output_format,
                name,
                gpu_accepted,
            })
        }
    }

    pub fn make_sample(
        &self,
        data: &[u8],
        time_100ns: i64,
        duration_100ns: i64,
    ) -> Result<IMFSample> {
        unsafe {
            let buffer =
                MFCreateMemoryBuffer(data.len().max(1) as u32).context("MFCreateMemoryBuffer")?;
            let mut ptr = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .context("input buffer Lock")?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            buffer.Unlock().context("input buffer Unlock")?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample().context("MFCreateSample")?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time_100ns)?;
            sample.SetSampleDuration(duration_100ns)?;
            Ok(sample)
        }
    }

    pub fn process_input(&self, sample: &IMFSample) -> Result<bool> {
        unsafe {
            match self.mft.ProcessInput(0, sample, 0) {
                Ok(()) => Ok(true),
                Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
                Err(e) => Err(anyhow!("decoder ProcessInput failed: {e}")),
            }
        }
    }

    pub fn receive(&self) -> Result<Option<DecodedFrame>> {
        self.receive_sample()?
            .map(DecodedFrame::from_sample)
            .transpose()
    }

    pub(crate) fn receive_sample(&self) -> Result<Option<IMFSample>> {
        unsafe {
            loop {
                let info = self
                    .mft
                    .GetOutputStreamInfo(0)
                    .context("decoder GetOutputStreamInfo")?;
                let provides = info.dwFlags
                    & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                    != 0;
                if !provides {
                    bail!("decoder does not provide output samples; refusing the CPU-memory path");
                }
                let mut output = MFT_OUTPUT_DATA_BUFFER::default();
                let mut status = 0u32;
                let result =
                    self.mft
                        .ProcessOutput(0, std::slice::from_mut(&mut output), &mut status);
                let sample = std::mem::ManuallyDrop::take(&mut output.pSample);
                drop(std::mem::ManuallyDrop::take(&mut output.pEvents));
                match result {
                    Ok(()) => {
                        let sample =
                            sample.ok_or_else(|| anyhow!("decoder output had no sample"))?;
                        return Ok(Some(sample));
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e)
                        if e.code() == MF_E_TRANSFORM_STREAM_CHANGE
                            || e.code() == MF_E_TRANSFORM_TYPE_NOT_SET =>
                    {
                        negotiate_output_format(&self.mft, self.output_format)?;
                        continue;
                    }
                    Err(e) => return Err(anyhow!("decoder ProcessOutput failed: {e}")),
                }
            }
        }
    }

    pub fn drain(&self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
    }
}

fn configure_output_surfaces(mft: &IMFTransform, minimum_output_samples: u32) {
    unsafe {
        if minimum_output_samples > 0
            && let Ok(attributes) = mft.GetAttributes()
        {
            let _ =
                attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, minimum_output_samples);
            let _ = attributes.SetUINT32(
                &MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE,
                minimum_output_samples,
            );
        }
        if let Ok(attributes) = mft.GetOutputStreamAttributes(0) {
            let _ = attributes.SetUINT32(
                &MF_SA_D3D11_BINDFLAGS,
                (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_DECODER.0) as u32,
            );
        }
    }
}

fn negotiate_output_format(mft: &IMFTransform, wanted: windows::core::GUID) -> Result<()> {
    unsafe {
        for i in 0.. {
            let Ok(ty) = mft.GetOutputAvailableType(0, i) else {
                break;
            };
            if ty.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default() == wanted {
                mft.SetOutputType(0, &ty, 0)
                    .context("decoder SetOutputType(NV12/P010)")?;
                return Ok(());
            }
        }
        bail!("decoder offers no requested NV12/P010 output")
    }
}

impl DecodedFrame {
    pub(crate) fn from_sample(sample: IMFSample) -> Result<Self> {
        unsafe {
            let buffer = sample
                .GetBufferByIndex(0)
                .context("decoded sample has no buffer")?;
            let dxgi: IMFDXGIBuffer = buffer
                .cast()
                .context("decoded output is not a DXGI buffer; refusing CPU output")?;
            let mut texture: Option<ID3D11Texture2D> = None;
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut texture as *mut _ as *mut _)
                .context("decoded DXGI buffer has no Texture2D")?;
            let texture =
                texture.ok_or_else(|| anyhow!("decoded DXGI buffer returned no texture"))?;
            let subresource = dxgi
                .GetSubresourceIndex()
                .context("decoded texture subresource")?;
            Ok(Self {
                sample,
                texture,
                subresource,
            })
        }
    }
}

fn friendly_name(activate: &IMFActivate) -> String {
    unsafe {
        let Ok(len) = activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) else {
            return "unknown".to_string();
        };
        let mut buf = vec![0u16; len as usize + 1];
        match activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) {
            Ok(()) => String::from_utf16_lossy(&buf[..len as usize]),
            Err(_) => "unknown".to_string(),
        }
    }
}

fn use_gpu(mft: &IMFTransform, manager: &IMFDXGIDeviceManager) -> bool {
    unsafe {
        let aware = mft
            .GetAttributes()
            .ok()
            .and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).ok())
            .unwrap_or(0)
            != 0;
        aware
            && mft
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .is_ok()
    }
}
