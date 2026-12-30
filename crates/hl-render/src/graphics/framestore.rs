use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2DARRAY;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::decoder::DecodedFrame;
use crate::gpu::Gpu;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvPixelFormat {
    Nv12,
    P010,
}

impl YuvPixelFormat {
    pub fn for_bit_depth(bit_depth: u8) -> Self {
        if bit_depth > 8 {
            Self::P010
        } else {
            Self::Nv12
        }
    }

    pub fn dxgi(self) -> DXGI_FORMAT {
        match self {
            Self::Nv12 => DXGI_FORMAT_NV12,
            Self::P010 => DXGI_FORMAT_P010,
        }
    }

    fn plane_srv_formats(self) -> (DXGI_FORMAT, DXGI_FORMAT) {
        match self {
            Self::Nv12 => (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM),
            Self::P010 => (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM),
        }
    }
}

struct CopySurface {
    _texture: ID3D11Texture2D,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
}

enum SlotBacking {
    Free,
    Copy,
    #[allow(dead_code)]
    Decoder(DecodedFrame),
}

struct Slot {
    copy_surface: Option<CopySurface>,
    backing: SlotBacking,
    view: Option<SlotView>,
}

/// Shader views for one cached frame. Every view addresses exactly one NV12/P010
/// frame as a one-element texture array, independent of whether the storage is
/// renderer-owned copy memory or a decoder-owned surface.
#[derive(Clone)]
pub struct SlotView {
    pub y_srv: ID3D11ShaderResourceView,
    pub uv_srv: ID3D11ShaderResourceView,
}

/// NV12/P010 frame cache. Renderer-owned slots keep one reusable texture per
/// slot as the copy fallback. Decoder output that is shader-resource bindable is
/// referenced directly instead, with the IMFSample retained in the slot until
/// the temporal window no longer needs that frame.
pub struct FrameStore {
    slots: Vec<Slot>,
    free_slots: Vec<u32>,
    zero_copy_enabled: bool,
    pub width: u32,
    pub height: u32,
    pub slot_count: u32,
    pub format: YuvPixelFormat,
}

fn format_bytes_per_pixel_numerator(format: YuvPixelFormat) -> u64 {
    match format {
        YuvPixelFormat::Nv12 => 3,
        YuvPixelFormat::P010 => 6,
    }
}

impl FrameStore {
    pub fn new(gpu: &Gpu, width: u32, height: u32, requested_slots: u32) -> Result<Self> {
        Self::new_with_format(gpu, width, height, requested_slots, YuvPixelFormat::Nv12)
    }

    pub fn new_with_format(
        _gpu: &Gpu,
        width: u32,
        height: u32,
        requested_slots: u32,
        format: YuvPixelFormat,
    ) -> Result<Self> {
        let slot_count = requested_slots.max(1);
        let mut slots = Vec::with_capacity(slot_count as usize);
        for _ in 0..slot_count {
            slots.push(Slot {
                copy_surface: None,
                backing: SlotBacking::Free,
                view: None,
            });
        }
        Ok(Self {
            slots,
            free_slots: (0..slot_count).rev().collect(),
            zero_copy_enabled: std::env::var_os("HL_RENDER_DISABLE_ZERO_COPY").is_none(),
            width,
            height,
            slot_count,
            format,
        })
    }

    pub fn allocate_decoded(&mut self, gpu: &Gpu, frame: DecodedFrame) -> Result<u32> {
        let Some(slot) = self.free_slots.pop() else {
            bail!(
                "frame cache is full ({} slots); decoder ran too far ahead of the time window",
                self.slot_count
            );
        };
        let index = slot as usize;
        if self.zero_copy_enabled
            && let Some(view) = self.decoder_view(gpu, &frame)
        {
            self.slots[index].view = Some(view);
            self.slots[index].backing = SlotBacking::Decoder(frame);
            return Ok(slot);
        }

        if self.slots[index].copy_surface.is_none() {
            self.slots[index].copy_surface = Some(create_copy_surface(
                gpu,
                self.width,
                self.height,
                self.format,
            )?);
        }
        let copy_surface = self.slots[index]
            .copy_surface
            .as_ref()
            .expect("copy surface initialized");
        unsafe {
            gpu.context().CopySubresourceRegion(
                &copy_surface._texture,
                0,
                0,
                0,
                0,
                &frame.texture,
                frame.subresource,
                None,
            );
        }
        let y_srv = copy_surface.y_srv.clone();
        let uv_srv = copy_surface.uv_srv.clone();
        self.slots[index].view = Some(SlotView { y_srv, uv_srv });
        self.slots[index].backing = SlotBacking::Copy;
        Ok(slot)
    }

    /// Move a decoder-backed slot into renderer-owned memory. This is the
    /// pressure valve for decoder implementations that cap their output pool
    /// below a large temporal window: copying one retained frame releases its
    /// IMFSample while preserving the already-decoded pixels in the slot.
    pub fn materialize_decoder_slot(&mut self, gpu: &Gpu, slot: u32) -> Result<bool> {
        if slot >= self.slot_count {
            bail!(
                "frame cache slot {slot} is outside {} slots",
                self.slot_count
            );
        }
        let index = slot as usize;
        let (texture, subresource) = match &self.slots[index].backing {
            SlotBacking::Decoder(frame) => (frame.texture.clone(), frame.subresource),
            _ => return Ok(false),
        };
        if self.slots[index].copy_surface.is_none() {
            self.slots[index].copy_surface = Some(create_copy_surface(
                gpu,
                self.width,
                self.height,
                self.format,
            )?);
        }
        let copy_surface = self.slots[index]
            .copy_surface
            .as_ref()
            .expect("copy surface initialized");
        unsafe {
            gpu.context().CopySubresourceRegion(
                &copy_surface._texture,
                0,
                0,
                0,
                0,
                &texture,
                subresource,
                None,
            );
        }
        let y_srv = copy_surface.y_srv.clone();
        let uv_srv = copy_surface.uv_srv.clone();
        self.slots[index].view = Some(SlotView { y_srv, uv_srv });
        self.slots[index].backing = SlotBacking::Copy;
        Ok(true)
    }

    pub fn decoder_backed_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| matches!(&slot.backing, SlotBacking::Decoder(_)))
            .count()
    }

    pub fn release(&mut self, slot: u32) {
        if slot >= self.slot_count || self.free_slots.contains(&slot) {
            return;
        }
        let slot_state = &mut self.slots[slot as usize];
        slot_state.backing = SlotBacking::Free;
        slot_state.view = None;
        self.free_slots.push(slot);
    }

    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.backing = SlotBacking::Free;
            slot.view = None;
        }
        self.free_slots = (0..self.slot_count).rev().collect();
    }

    pub fn allocated_bytes(&self) -> u64 {
        let allocated_slots = self
            .slots
            .iter()
            .filter(|slot| slot.copy_surface.is_some())
            .count() as u64;
        allocated_slots
            * u64::from(self.width)
            * u64::from(self.height)
            * format_bytes_per_pixel_numerator(self.format)
            / 2
    }

    pub fn slot_view(&self, slot: u32) -> Result<SlotView> {
        if slot >= self.slot_count {
            bail!(
                "frame cache slot {slot} is outside {} slots",
                self.slot_count
            );
        }
        self.slots[slot as usize]
            .view
            .clone()
            .ok_or_else(|| anyhow!("frame cache slot {slot} is not allocated"))
    }

    fn decoder_view(&mut self, gpu: &Gpu, frame: &DecodedFrame) -> Option<SlotView> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            frame.texture.GetDesc(&mut desc);
        }
        if desc.Width != self.width
            || desc.Height != self.height
            || desc.Format != self.format.dxgi()
            || frame.subresource >= desc.ArraySize * desc.MipLevels.max(1)
        {
            self.zero_copy_enabled = false;
            return None;
        }
        // Do not retain these views after the slot is released: an SRV keeps
        // the decoder surface alive and would prevent MF from returning it to
        // the output pool. Creating the two plane views per decoded frame is
        // small compared with the full-frame copy they replace.
        match create_plane_slice_views(gpu, &frame.texture, self.format, frame.subresource) {
            Ok((y_srv, uv_srv)) => Some(SlotView { y_srv, uv_srv }),
            Err(_) => {
                self.zero_copy_enabled = false;
                None
            }
        }
    }
}

fn create_copy_surface(
    gpu: &Gpu,
    width: u32,
    height: u32,
    format: YuvPixelFormat,
) -> Result<CopySurface> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format.dxgi(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create frame cache texture")?;
        let texture = texture.ok_or_else(|| anyhow!("no frame cache texture"))?;
        let (y_srv, uv_srv) = create_plane_views(&gpu.device(), &texture, format, 0)?;
        Ok(CopySurface {
            _texture: texture,
            y_srv,
            uv_srv,
        })
    }
}

fn create_plane_slice_views(
    gpu: &Gpu,
    texture: &ID3D11Texture2D,
    format: YuvPixelFormat,
    subresource: u32,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
    create_plane_views(&gpu.device(), texture, format, subresource)
}

fn create_plane_views(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: YuvPixelFormat,
    first_slice: u32,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
    unsafe {
        let (y_format, uv_format) = format.plane_srv_formats();
        let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: y_format,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2DARRAY,
            ..Default::default()
        };
        desc.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_SRV {
            MostDetailedMip: 0,
            MipLevels: 1,
            FirstArraySlice: first_slice,
            ArraySize: 1,
        };
        let mut y = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut y))
            .context("create frame Y SRV")?;
        desc.Format = uv_format;
        let mut uv = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut uv))
            .context("create frame UV SRV")?;
        Ok((
            y.ok_or_else(|| anyhow!("no Y frame SRV"))?,
            uv.ok_or_else(|| anyhow!("no UV frame SRV"))?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_and_p010_byte_sizes_match_420_plane_layouts() {
        assert_eq!(
            format_bytes_per_pixel_numerator(YuvPixelFormat::Nv12) * 4,
            12
        );
        assert_eq!(
            format_bytes_per_pixel_numerator(YuvPixelFormat::P010) * 4,
            24
        );
    }
}
