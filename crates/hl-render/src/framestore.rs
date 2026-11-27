use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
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

struct Atlas {
    texture: ID3D11Texture2D,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
    first_slot: u32,
    capacity: u32,
    columns: u32,
    atlas_width: u32,
    atlas_height: u32,
}

/// Shader views and normalized placement for one cached frame. Taps that share
/// these views can be combined in one compositor dispatch.
pub struct SlotView {
    pub y_srv: ID3D11ShaderResourceView,
    pub uv_srv: ID3D11ShaderResourceView,
    pub origin_uv: (f32, f32),
    pub frame_scale_uv: (f32, f32),
    pub atlas_key: usize,
}

/// NV12/P010 atlas-backed frame cache. One D3D11 texture cannot exceed 16384
/// pixels in either dimension, so large temporal windows span multiple atlases.
pub struct FrameStore {
    atlases: Vec<Atlas>,
    free_slots: Vec<u32>,
    pub width: u32,
    pub height: u32,
    pub slot_count: u32,
    pub format: YuvPixelFormat,
}

impl FrameStore {
    pub fn new(gpu: &Gpu, width: u32, height: u32, requested_slots: u32) -> Result<Self> {
        Self::new_with_format(gpu, width, height, requested_slots, YuvPixelFormat::Nv12)
    }

    pub fn new_with_format(
        gpu: &Gpu,
        width: u32,
        height: u32,
        requested_slots: u32,
        format: YuvPixelFormat,
    ) -> Result<Self> {
        const MAX_TEXTURE_DIMENSION: u32 = 16_384;
        let columns = (MAX_TEXTURE_DIMENSION / width).max(1);
        let max_rows = (MAX_TEXTURE_DIMENSION / height).max(1);
        let per_atlas_capacity = columns.saturating_mul(max_rows).max(1);
        let slot_count = requested_slots.max(1);
        let atlas_count = slot_count.div_ceil(per_atlas_capacity) as usize;
        let mut atlases = Vec::with_capacity(atlas_count);
        let mut first_slot = 0u32;
        while first_slot < slot_count {
            let capacity = per_atlas_capacity.min(slot_count - first_slot);
            let rows = capacity.div_ceil(columns).min(max_rows);
            let atlas_width = columns * width;
            let atlas_height = rows * height;
            unsafe {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: atlas_width,
                    Height: atlas_height,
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
                    .context("create frame cache atlas")?;
                let texture = texture.ok_or_else(|| anyhow!("no frame cache texture"))?;
                let (y_srv, uv_srv) = create_plane_views(&gpu.device(), &texture, format)?;
                atlases.push(Atlas {
                    texture,
                    y_srv,
                    uv_srv,
                    first_slot,
                    capacity,
                    columns,
                    atlas_width,
                    atlas_height,
                });
            }
            first_slot += capacity;
        }
        Ok(Self {
            atlases,
            free_slots: (0..slot_count).rev().collect(),
            width,
            height,
            slot_count,
            format,
        })
    }

    pub fn allocate_copy(&mut self, gpu: &Gpu, frame: &DecodedFrame) -> Result<u32> {
        let Some(slot) = self.free_slots.pop() else {
            bail!(
                "frame cache is full ({} slots); decoder ran too far ahead of the time window",
                self.slot_count
            );
        };
        let (atlas, x, y) = self.slot_position(slot)?;
        unsafe {
            gpu.context().CopySubresourceRegion(
                &self.atlases[atlas].texture,
                0,
                x,
                y,
                0,
                &frame.texture,
                frame.subresource,
                None,
            );
        }
        Ok(slot)
    }

    pub fn release(&mut self, slot: u32) {
        if slot < self.slot_count && !self.free_slots.contains(&slot) {
            self.free_slots.push(slot);
        }
    }

    pub fn slot_view(&self, slot: u32) -> Result<SlotView> {
        let (atlas_index, x, y) = self.slot_position(slot)?;
        let atlas = &self.atlases[atlas_index];
        Ok(SlotView {
            y_srv: atlas.y_srv.clone(),
            uv_srv: atlas.uv_srv.clone(),
            origin_uv: (
                x as f32 / atlas.atlas_width as f32,
                y as f32 / atlas.atlas_height as f32,
            ),
            frame_scale_uv: (
                self.width as f32 / atlas.atlas_width as f32,
                self.height as f32 / atlas.atlas_height as f32,
            ),
            atlas_key: atlas_index,
        })
    }

    fn slot_position(&self, slot: u32) -> Result<(usize, u32, u32)> {
        for (index, atlas) in self.atlases.iter().enumerate() {
            if slot >= atlas.first_slot && slot < atlas.first_slot + atlas.capacity {
                let local = slot - atlas.first_slot;
                let col = local % atlas.columns;
                let row = local / atlas.columns;
                return Ok((index, col * self.width, row * self.height));
            }
        }
        bail!(
            "frame cache slot {slot} is outside {} slots",
            self.slot_count
        )
    }
}

fn create_plane_views(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: YuvPixelFormat,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
    unsafe {
        let (y_format, uv_format) = format.plane_srv_formats();
        let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: y_format,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        desc.Anonymous.Texture2D = D3D11_TEX2D_SRV {
            MostDetailedMip: 0,
            MipLevels: 1,
        };
        let mut y = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut y))
            .context("create atlas Y SRV")?;
        desc.Format = uv_format;
        let mut uv = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut uv))
            .context("create atlas UV SRV")?;
        Ok((
            y.ok_or_else(|| anyhow!("no Y atlas SRV"))?,
            uv.ok_or_else(|| anyhow!("no UV atlas SRV"))?,
        ))
    }
}
