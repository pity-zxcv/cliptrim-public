//! Experimental GPU-only cross-adapter transfer into an iGPU AMF encoder.
//!
//! Pixels are never mapped or copied by the CPU.  This first implementation
//! uses CPU waits only for synchronization: the NV12 frame is copied on the
//! rendering GPU into an NT-handle shared texture, copied through a row-major
//! SHARED_CROSS_ADAPTER texture by D3D12 copy queues, then copied into a fresh
//! iGPU-local shared D3D11 texture consumed by AMF.

use std::mem::ManuallyDrop;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIResource1;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use crate::amf::{AmfEncoderSettings, AmfEncoderStats, AmfH264Encoder};
use crate::gpu::{AdapterSelection, Gpu, select_adapter};

const RING_SLOTS: usize = 4;

struct SharedTexture11 {
    texture: ID3D11Texture2D,
    handle: HANDLE,
}

impl Drop for SharedTexture11 {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

struct CrossSlot {
    source11: SharedTexture11,
    source12: ID3D12Resource,
    local11: SharedTexture11,
    local12: ID3D12Resource,
    _heap_dgpu: ID3D12Heap,
    _heap_igpu: ID3D12Heap,
    cross_dgpu: ID3D12Resource,
    cross_igpu: ID3D12Resource,
    stage_dgpu: ID3D12Resource,
    stage_igpu: ID3D12Resource,
    stage_bytes: u64,
    heap_handle: HANDLE,
    footprints: [D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
}

impl Drop for CrossSlot {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.heap_handle);
        }
    }
}

pub struct CrossAmfEncoderInit {
    igpu: Gpu,
    encoder: AmfH264Encoder,
    width: u32,
    height: u32,
    queue_depth: usize,
}

impl CrossAmfEncoderInit {
    /// Create the iGPU AMF context/component before any dGPU D3D11/MF/AMF
    /// device exists in this process. AMD loads parts of its user-mode encode
    /// stack using the first device/driver combination it sees, so this object
    /// must be created as early as possible and then attached to the renderer.
    pub fn new(output: &Path, settings: AmfEncoderSettings) -> Result<Self> {
        if std::env::var_os("HL_RENDER_PRINT_CROSS_MARKER").is_some() {
            eprintln!("hlq4-cross-early-v8");
        }
        let igpu = Gpu::create_with_adapter(AdapterSelection::Integrated)
            .context("create iGPU D3D11 device")?;
        let encoder = AmfH264Encoder::new(&igpu, output, settings.clone())?;
        Ok(Self {
            igpu,
            encoder,
            width: settings.width,
            height: settings.height,
            queue_depth: settings.queue_depth,
        })
    }

    pub fn attach_dgpu(self, dgpu: &Gpu) -> Result<CrossAmfEncoder> {
        CrossAmfEncoder::attach_dgpu(self, dgpu)
    }
}

pub struct CrossAmfEncoder {
    dgpu_context: ID3D11DeviceContext,
    dgpu12: ID3D12Device,
    dgpu_queue: ID3D12CommandQueue,
    _igpu: Gpu,
    igpu12: ID3D12Device,
    igpu_queue: ID3D12CommandQueue,
    transfer_fence_dgpu: ID3D12Fence,
    transfer_fence_igpu: ID3D12Fence,
    completion_fence: ID3D12Fence,
    completion_event: HANDLE,
    fence_value: u64,
    slots: Vec<CrossSlot>,
    next_slot: usize,
    encoder: Option<AmfH264Encoder>,
}

impl Drop for CrossAmfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.completion_event);
        }
    }
}

impl CrossAmfEncoder {
    fn attach_dgpu(init: CrossAmfEncoderInit, dgpu: &Gpu) -> Result<Self> {
        let CrossAmfEncoderInit {
            igpu,
            encoder,
            width,
            height,
            queue_depth,
        } = init;
        let dgpu12 = create_d3d12(AdapterSelection::Luid(dgpu.adapter_luid))
            .context("create matching dGPU D3D12 device")?;
        let igpu12 =
            create_d3d12(AdapterSelection::Integrated).context("create iGPU D3D12 device")?;
        let dgpu_queue = create_copy_queue(&dgpu12).context("create dGPU copy queue")?;
        let igpu_queue = create_copy_queue(&igpu12).context("create iGPU copy queue")?;

        let transfer_fence_dgpu: ID3D12Fence = unsafe {
            dgpu12
                .CreateFence(
                    0,
                    D3D12_FENCE_FLAG_SHARED | D3D12_FENCE_FLAG_SHARED_CROSS_ADAPTER,
                )
                .context("create cross-adapter transfer fence")?
        };
        let fence_handle =
            share_d3d12_object(&dgpu12, &transfer_fence_dgpu).context("share transfer fence")?;
        let transfer_fence_igpu: ID3D12Fence =
            open_d3d12_shared(&igpu12, fence_handle).context("open transfer fence on iGPU")?;
        unsafe {
            let _ = CloseHandle(fence_handle);
        }
        let completion_fence: ID3D12Fence = unsafe {
            igpu12
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .context("create iGPU completion fence")?
        };
        let completion_event =
            unsafe { CreateEventW(None, false, false, None) }.context("create fence event")?;

        let mut slots = Vec::new();
        for _ in 0..queue_depth.max(RING_SLOTS) {
            slots.push(create_slot(dgpu, &dgpu12, &igpu, &igpu12, width, height)?);
        }
        let mut encoder = Self {
            dgpu_context: dgpu.context(),
            dgpu12,
            dgpu_queue,
            _igpu: igpu,
            igpu12,
            igpu_queue,
            transfer_fence_dgpu,
            transfer_fence_igpu,
            completion_fence,
            completion_event,
            fence_value: 0,
            slots,
            next_slot: 0,
            encoder: Some(encoder),
        };
        encoder
            .self_test(dgpu, width, height)
            .context("cross-adapter copy self-test")?;
        Ok(encoder)
    }

    fn self_test(&mut self, dgpu: &Gpu, width: u32, height: u32) -> Result<()> {
        // Exercise the exact first-frame sequence before exposing the encoder:
        // a D3D11 copy into a shared texture after D3D12 has opened it, followed
        // by both cross-adapter copies. If the driver is going to remove either
        // device for this basic sequence, fail here while dGPU AMF fallback is
        // still possible.
        let input = create_private_nv12(dgpu, width, height)?;
        let slot = &self.slots[0];
        unsafe {
            self.dgpu_context.CopySubresourceRegion(
                &slot.source11.texture,
                0,
                0,
                0,
                0,
                &input,
                0,
                None,
            );
        }
        wait_d3d11_copy(&self.dgpu_context)?;
        self.fence_value += 1;
        let value = self.fence_value;
        copy_dgpu_to_cross(
            &self.dgpu12,
            &self.dgpu_queue,
            slot,
            value,
            &self.transfer_fence_dgpu,
        )?;
        self.copy_cross_to_local(slot, value)
    }

    pub fn write_frame(&mut self, input: &ID3D11Texture2D) -> Result<()> {
        // Do not overwrite a slot while AMF may still hold its local texture.
        // Inputs are submitted in presentation order and this H.264 configuration
        // emits them in the same order, so ring-depth credits are sufficient.
        while self
            .encoder
            .as_ref()
            .ok_or_else(|| anyhow!("cross AMF encoder already finalized"))?
            .in_flight()
            >= self.slots.len()
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let slot_index = self.next_slot % self.slots.len();
        self.next_slot += 1;
        let slot = &self.slots[slot_index];
        unsafe {
            self.dgpu_context.CopySubresourceRegion(
                &slot.source11.texture,
                0,
                0,
                0,
                0,
                input,
                0,
                None,
            );
        }
        wait_d3d11_copy(&self.dgpu_context)?;
        self.fence_value += 1;
        let value = self.fence_value;
        copy_dgpu_to_cross(
            &self.dgpu12,
            &self.dgpu_queue,
            slot,
            value,
            &self.transfer_fence_dgpu,
        )?;
        self.copy_cross_to_local(slot, value)?;
        self.encoder
            .as_mut()
            .ok_or_else(|| anyhow!("cross AMF encoder already finalized"))?
            .write_frame(&slot.local11.texture)
    }

    fn copy_cross_to_local(&self, slot: &CrossSlot, fence_value: u64) -> Result<()> {
        let (_allocator, list) = command_list(&self.igpu12, "iGPU")?;
        unsafe {
            self.igpu_queue
                .Wait(&self.transfer_fence_igpu, fence_value)
                .context("wait transfer fence")?;
            list.CopyBufferRegion(&slot.stage_igpu, 0, &slot.cross_igpu, 0, slot.stage_bytes);
            for plane in 0..2u32 {
                let dst = location(&slot.local12, plane);
                let src = footprint_location(&slot.stage_igpu, slot.footprints[plane as usize]);
                list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            }
            list.Close().context("close iGPU copy list")?;
            execute_list(&self.igpu_queue, &list)?;
            self.igpu_queue
                .Signal(&self.completion_fence, fence_value)
                .context("signal iGPU copy completion")?;
            self.completion_fence
                .SetEventOnCompletion(fence_value, self.completion_event)
                .context("arm completion fence event")?;
            if WaitForSingleObject(self.completion_event, 10_000) != WAIT_OBJECT_0 {
                anyhow::bail!("timed out waiting for iGPU copy completion");
            }
        }
        Ok(())
    }

    pub fn finalize(mut self) -> Result<(usize, AmfEncoderStats)> {
        let encoder = self
            .encoder
            .take()
            .ok_or_else(|| anyhow!("cross AMF encoder finalized twice"))?;
        encoder.finalize()
    }
}

fn create_d3d12(selection: AdapterSelection) -> Result<ID3D12Device> {
    let adapter = select_adapter(selection)?;
    unsafe {
        let mut device = None;
        if let Some(adapter) = adapter {
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)
        } else {
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)
        }
        .context("D3D12CreateDevice")?;
        device.ok_or_else(|| anyhow!("D3D12CreateDevice returned no device"))
    }
}

fn create_copy_queue(device: &ID3D12Device) -> Result<ID3D12CommandQueue> {
    let desc = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_COPY,
        ..Default::default()
    };
    unsafe {
        device
            .CreateCommandQueue(&desc)
            .context("CreateCommandQueue(copy)")
    }
}

fn create_private_nv12(gpu: &Gpu, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    unsafe {
        let mut texture = None;
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create private NV12 self-test input")?;
        texture.ok_or_else(|| anyhow!("private NV12 texture was null"))
    }
}

fn create_shared_nv12(gpu: &Gpu, width: u32, height: u32) -> Result<SharedTexture11> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        // NT-handle sharing rejects D3D11_BIND_VIDEO_ENCODER on this AMD driver.
        // AMF consumes the texture as a native DXGI surface and does not require
        // the D3D11 video-encoder bind flag.
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
    };
    unsafe {
        let mut texture = None;
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create shared NV12 texture")?;
        let texture = texture.ok_or_else(|| anyhow!("shared NV12 texture was null"))?;
        let resource: IDXGIResource1 =
            texture.cast().context("shared NV12 is not DXGI resource")?;
        let handle = resource
            .CreateSharedHandle(None, GENERIC_ALL.0, windows::core::PCWSTR::null())
            .context("create shared NV12 handle")?;
        Ok(SharedTexture11 { texture, handle })
    }
}

fn open_d3d12_shared<T: Interface>(device: &ID3D12Device, handle: HANDLE) -> Result<T> {
    unsafe {
        let mut resource = None;
        device
            .OpenSharedHandle(handle, &mut resource)
            .context("open shared object in D3D12")?;
        resource.ok_or_else(|| anyhow!("OpenSharedHandle returned no object"))
    }
}

fn share_d3d12_object<P0>(device: &ID3D12Device, object: P0) -> Result<HANDLE>
where
    P0: windows::core::Param<ID3D12DeviceChild>,
{
    unsafe {
        device
            .CreateSharedHandle(object, None, GENERIC_ALL.0, windows::core::PCWSTR::null())
            .context("CreateSharedHandle")
    }
}

fn nv12_desc(width: u32, height: u32) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: width as u64,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    }
}

fn align_u64(value: u64, alignment: u64) -> u64 {
    value.div_ceil(alignment) * alignment
}

fn copy_layouts(
    device: &ID3D12Device,
    desc: &D3D12_RESOURCE_DESC,
) -> ([D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2], u64) {
    let mut layouts = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
    let mut total_bytes = 0u64;
    unsafe {
        device.GetCopyableFootprints(
            desc,
            0,
            2,
            0,
            Some(layouts.as_mut_ptr()),
            None,
            None,
            Some(&mut total_bytes),
        );
    }
    (layouts, total_bytes)
}

fn create_slot(
    dgpu: &Gpu,
    dgpu12: &ID3D12Device,
    igpu: &Gpu,
    igpu12: &ID3D12Device,
    width: u32,
    height: u32,
) -> Result<CrossSlot> {
    let source11 = create_shared_nv12(dgpu, width, height)?;
    let source12 =
        open_d3d12_shared(dgpu12, source11.handle).context("open source NV12 in dGPU D3D12")?;
    let local11 = create_shared_nv12(igpu, width, height)?;
    let local12 =
        open_d3d12_shared(igpu12, local11.handle).context("open local NV12 in iGPU D3D12")?;
    let texture_desc = nv12_desc(width, height);
    let (dgpu_layouts, dgpu_bytes) = copy_layouts(dgpu12, &texture_desc);
    let (igpu_layouts, igpu_bytes) = copy_layouts(igpu12, &texture_desc);
    if dgpu_layouts != igpu_layouts || dgpu_bytes != igpu_bytes || dgpu_bytes == 0 {
        anyhow::bail!(
            "NV12 copy footprints differ between adapters ({} vs {} bytes)",
            dgpu_bytes,
            igpu_bytes
        );
    }
    let allocation_size = align_u64(dgpu_bytes, 65_536);
    let heap_desc = D3D12_HEAP_DESC {
        SizeInBytes: allocation_size,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_SHARED | D3D12_HEAP_FLAG_SHARED_CROSS_ADAPTER,
    };
    let heap_dgpu: ID3D12Heap = unsafe {
        let mut heap = None;
        dgpu12
            .CreateHeap(&heap_desc, &mut heap)
            .context("create SHARED_CROSS_ADAPTER heap")?;
        heap.ok_or_else(|| anyhow!("cross-adapter heap was null"))?
    };
    let heap_handle = share_d3d12_object(dgpu12, &heap_dgpu).context("share cross-adapter heap")?;
    let heap_igpu: ID3D12Heap =
        open_d3d12_shared(igpu12, heap_handle).context("open cross-adapter heap on iGPU")?;
    let buffer_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: allocation_size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
    };
    let cross_dgpu: ID3D12Resource = unsafe {
        let mut resource = None;
        dgpu12
            .CreatePlacedResource(
                &heap_dgpu,
                0,
                &buffer_desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut resource,
            )
            .context("create dGPU cross-adapter buffer")?;
        resource.ok_or_else(|| anyhow!("dGPU cross-adapter buffer was null"))?
    };
    let cross_igpu: ID3D12Resource = unsafe {
        let mut resource = None;
        igpu12
            .CreatePlacedResource(
                &heap_igpu,
                0,
                &buffer_desc,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                None,
                &mut resource,
            )
            .context("create iGPU cross-adapter buffer")?;
        resource.ok_or_else(|| anyhow!("iGPU cross-adapter buffer was null"))?
    };
    let stage_dgpu = create_stage_buffer(dgpu12, allocation_size, D3D12_RESOURCE_STATE_COPY_DEST)
        .context("create dGPU staging buffer")?;
    let stage_igpu = create_stage_buffer(igpu12, allocation_size, D3D12_RESOURCE_STATE_COPY_DEST)
        .context("create iGPU staging buffer")?;
    Ok(CrossSlot {
        source11,
        source12,
        local11,
        local12,
        _heap_dgpu: heap_dgpu,
        _heap_igpu: heap_igpu,
        cross_dgpu,
        cross_igpu,
        stage_dgpu,
        stage_igpu,
        stage_bytes: allocation_size,
        heap_handle,
        footprints: dgpu_layouts,
    })
}

fn create_stage_buffer(
    device: &ID3D12Device,
    bytes: u64,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource> {
    let heap_properties = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    unsafe {
        let mut resource = None;
        device
            .CreateCommittedResource(
                &heap_properties,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut resource,
            )
            .context("create staging buffer")?;
        resource.ok_or_else(|| anyhow!("staging buffer was null"))
    }
}

fn wait_d3d11_copy(context: &ID3D11DeviceContext) -> Result<()> {
    unsafe {
        let mut query = None;
        let device = context.GetDevice();
        device?
            .CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut query),
            )
            .context("create D3D11 event query")?;
        let query = query.ok_or_else(|| anyhow!("D3D11 event query was null"))?;
        context.End(&query);
        context.Flush();
        loop {
            let mut ready = windows::core::BOOL(0);
            match context.GetData(&query, Some(&mut ready as *mut _ as *mut _), 4, 0) {
                Ok(()) if ready.0 != 0 => return Ok(()),
                Ok(()) => std::thread::sleep(std::time::Duration::from_millis(1)),
                Err(error) => return Err(error).context("wait for D3D11 copy completion"),
            }
        }
    }
}

fn location(resource: &ID3D12Resource, subresource: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(resource.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: subresource,
        },
    }
}

fn footprint_location(
    resource: &ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(resource.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: footprint,
        },
    }
}

fn command_list(
    device: &ID3D12Device,
    label: &str,
) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> {
    unsafe {
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
            .with_context(|| format!("create {label} copy command allocator"))?;
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)
            .with_context(|| format!("create {label} copy command list"))?;
        Ok((allocator, list))
    }
}

fn execute_list(queue: &ID3D12CommandQueue, list: &ID3D12GraphicsCommandList) -> Result<()> {
    unsafe {
        let command_list: ID3D12CommandList = list.cast().context("cast graphics command list")?;
        queue.ExecuteCommandLists(&[Some(command_list)]);
    }
    Ok(())
}

fn copy_dgpu_to_cross(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    slot: &CrossSlot,
    fence_value: u64,
    fence: &ID3D12Fence,
) -> Result<()> {
    let (_allocator, list) = command_list(device, "dGPU")?;
    unsafe {
        for plane in 0..2u32 {
            let dst = footprint_location(&slot.stage_dgpu, slot.footprints[plane as usize]);
            let src = location(&slot.source12, plane);
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        }
        list.CopyBufferRegion(&slot.cross_dgpu, 0, &slot.stage_dgpu, 0, slot.stage_bytes);
        list.Close().context("close dGPU copy list")?;
        execute_list(queue, &list)?;
        queue
            .Signal(fence, fence_value)
            .context("signal transfer fence")?;
    }
    Ok(())
}
