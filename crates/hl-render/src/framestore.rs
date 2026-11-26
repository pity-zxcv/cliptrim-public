use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::decoder::DecodedFrame;
use crate::gpu::Gpu;

/// NV12 atlas used as the decode-side frame cache.
///
/// AMD accepts large NV12 texture arrays only with decoder bind flags and then
/// refuses multi-slice shader views. An atlas avoids that driver limitation:
/// every cached frame occupies one tile in a single large NV12 texture, while
/// all production data movement remains GPU-side copies.
pub struct FrameStore {
    texture: ID3D11Texture2D,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
    free_slots: Vec<u32>,
    columns: u32,
    atlas_width: u32,
    atlas_height: u32,
    pub width: u32,
    pub height: u32,
    pub slot_count: u32,
}

impl FrameStore {
    pub fn new(gpu: &Gpu, width: u32, height: u32, requested_slots: u32) -> Result<Self> {
        const MAX_TEXTURE_DIMENSION: u32 = 16_384;
        let columns = (MAX_TEXTURE_DIMENSION / width).max(1);
        let max_rows = (MAX_TEXTURE_DIMENSION / height).max(1);
        let hardware_capacity = columns.saturating_mul(max_rows).max(1);
        let slot_count = requested_slots.min(hardware_capacity).max(1);
        let rows = slot_count.div_ceil(columns).min(max_rows);
        let atlas_width = columns * width;
        let atlas_height = rows * height;
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: atlas_width,
                Height: atlas_height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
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
                .context("create NV12 frame cache atlas")?;
            let texture = texture.ok_or_else(|| anyhow!("no NV12 frame cache texture"))?;
            let (y_srv, uv_srv) = create_plane_views(&gpu.device(), &texture)?;
            Ok(Self {
                texture,
                y_srv,
                uv_srv,
                free_slots: (0..slot_count).rev().collect(),
                columns,
                atlas_width,
                atlas_height,
                width,
                height,
                slot_count,
            })
        }
    }

    pub fn allocate_copy(&mut self, gpu: &Gpu, frame: &DecodedFrame) -> Result<u32> {
        let Some(slot) = self.free_slots.pop() else {
            bail!(
                "frame cache is full ({} slots); decoder ran too far ahead of the time window",
                self.slot_count
            );
        };
        let (x, y) = self.slot_origin_pixels(slot);
        unsafe {
            gpu.context().CopySubresourceRegion(
                &self.texture,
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

    pub fn y_srv(&self) -> ID3D11ShaderResourceView {
        self.y_srv.clone()
    }

    pub fn uv_srv(&self) -> ID3D11ShaderResourceView {
        self.uv_srv.clone()
    }

    /// Normalized top-left corner of a tile in the atlas.
    pub fn slot_origin_uv(&self, slot: u32) -> (f32, f32) {
        let (x, y) = self.slot_origin_pixels(slot);
        (
            x as f32 / self.atlas_width as f32,
            y as f32 / self.atlas_height as f32,
        )
    }

    /// Normalized size of one frame tile in the atlas.
    pub fn frame_scale_uv(&self) -> (f32, f32) {
        (
            self.width as f32 / self.atlas_width as f32,
            self.height as f32 / self.atlas_height as f32,
        )
    }

    fn slot_origin_pixels(&self, slot: u32) -> (u32, u32) {
        let col = slot % self.columns;
        let row = slot / self.columns;
        (col * self.width, row * self.height)
    }
}

fn create_plane_views(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView)> {
    unsafe {
        let mut desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8_UNORM,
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
            .context("create NV12 atlas Y SRV")?;
        desc.Format = DXGI_FORMAT_R8G8_UNORM;
        let mut uv = None;
        device
            .CreateShaderResourceView(texture, Some(&desc), Some(&mut uv))
            .context("create NV12 atlas UV SRV")?;
        Ok((
            y.ok_or_else(|| anyhow!("no Y atlas SRV"))?,
            uv.ok_or_else(|| anyhow!("no UV atlas SRV"))?,
        ))
    }
}
