//! Standalone D3D12 heterogeneous-adapter copy probe.
//!
//! This deliberately does not use Media Foundation, D3D11, AMF, or the renderer.
//! It initializes one NV12 texture on the dGPU, copies its two planes through a
//! SHARED_CROSS_ADAPTER buffer, copies them back into an iGPU-local NV12 texture,
//! and validates the bytes with a readback buffer.  CPU access is only for the
//! probe's initial pattern and final validation, never for the transfer itself.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use anyhow::{Context, Result, anyhow, bail};
use clap::Parser;
use hl_render::gpu::{AdapterSelection, Gpu};
use hl_render::pipeline::amf::{AmfEncoderSettings, AmfH264Encoder, AmfPreset};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, HMODULE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1,
    IDXGIResource1,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, PCWSTR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyMode {
    Direct,
    Staged,
}

impl std::str::FromStr for CopyMode {
    type Err = String;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "direct" => Ok(Self::Direct),
            "staged" => Ok(Self::Staged),
            _ => Err("expected direct or staged".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueKind {
    Copy,
    Direct,
}

impl std::str::FromStr for QueueKind {
    type Err = String;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "copy" => Ok(Self::Copy),
            "direct" => Ok(Self::Direct),
            _ => Err("expected copy or direct".into()),
        }
    }
}

impl QueueKind {
    fn d3d12(self) -> D3D12_COMMAND_LIST_TYPE {
        match self {
            Self::Copy => D3D12_COMMAND_LIST_TYPE_COPY,
            Self::Direct => D3D12_COMMAND_LIST_TYPE_DIRECT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncMode {
    QueueWait,
    CpuWait,
    Chain,
}

impl std::str::FromStr for SyncMode {
    type Err = String;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "queuewait" => Ok(Self::QueueWait),
            "cpuwait" => Ok(Self::CpuWait),
            "chain" => Ok(Self::Chain),
            _ => Err("expected queuewait, cpuwait, or chain".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApiKind {
    D3d12,
    D3d11,
}

impl std::str::FromStr for ApiKind {
    type Err = String;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "d3d12" => Ok(Self::D3d12),
            "d3d11" => Ok(Self::D3d11),
            _ => Err("expected d3d12 or d3d11".into()),
        }
    }
}

#[derive(Debug, Parser)]
struct Args {
    #[arg(long, default_value_t = 1920)]
    width: u32,
    #[arg(long, default_value_t = 1080)]
    height: u32,
    #[arg(long, default_value = "staged")]
    copy_mode: CopyMode,
    #[arg(long, default_value = "copy")]
    queue: QueueKind,
    #[arg(long, default_value = "queuewait")]
    sync: SyncMode,
    #[arg(long, default_value = "d3d12")]
    source_api: ApiKind,
    #[arg(long, default_value = "d3d12")]
    local_api: ApiKind,
    #[arg(long)]
    amf: bool,
    #[arg(long)]
    dgpu_luid_low: Option<u32>,
    #[arg(long)]
    igpu_luid_low: Option<u32>,
}

struct AdapterEntry {
    adapter: IDXGIAdapter1,
    name: String,
    luid_low: u32,
    memory: u64,
    index: u32,
}

struct Cmd {
    _allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
}

struct EventHandle(HANDLE);

struct D3d11SharedTexture {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    handle: HANDLE,
}

impl Drop for D3d11SharedTexture {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

impl EventHandle {
    fn new() -> Result<Self> {
        let handle = unsafe { CreateEventW(None, false, false, None) }.context("CreateEventW")?;
        Ok(Self(handle))
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.width % 2 != 0 || args.height % 2 != 0 {
        bail!("width and height must be even for NV12");
    }
    println!(
        "probe: {}x{} copy={:?} queue={:?} sync={:?} source={:?} local={:?}",
        args.width,
        args.height,
        args.copy_mode,
        args.queue,
        args.sync,
        args.source_api,
        args.local_api
    );
    enable_debug_and_dred();
    let adapters = enumerate_adapters()?;
    for adapter in &adapters {
        println!(
            "adapter[{}]: {} luid-low=0x{:08x} memory={}MiB",
            adapter.index,
            adapter.name,
            adapter.luid_low,
            adapter.memory / (1024 * 1024)
        );
    }
    let dgpu_entry = choose_dgpu(&adapters, args.dgpu_luid_low)?;
    let igpu_entry = choose_igpu(&adapters, args.igpu_luid_low)?;
    println!(
        "using dGPU[{}]={} / iGPU[{}]={}",
        dgpu_entry.index, dgpu_entry.name, igpu_entry.index, igpu_entry.name
    );

    let _amf_guard = if args.amf {
        let gpu = Gpu::create_with_adapter(AdapterSelection::Integrated)
            .context("create AMF iGPU device")?;
        let artifact_root = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("ClipTrim-dev-artifacts")
            .join("hl-q4-probe");
        std::fs::create_dir_all(&artifact_root).context("create probe artifact directory")?;
        let output = artifact_root.join("amf-probe.mp4");
        let encoder = AmfH264Encoder::new(
            &gpu,
            &output,
            AmfEncoderSettings {
                codec: hl_render::amf::AmfCodec::H264,
                bit_depth: 8,
                transfer: hl_editlist::OutputTransfer::Sdr,
                width: args.width,
                height: args.height,
                fps_num: 60,
                fps_den: 1,
                bitrate: 36_000_000,
                preset: AmfPreset::TranscodingSpeed,
                queue_depth: 8,
            },
        )
        .context("initialize probe iGPU AMF encoder")?;
        println!("iGPU AMF encoder initialized before D3D12 devices");
        Some((gpu, encoder))
    } else {
        None
    };

    let dgpu = create_device(&dgpu_entry.adapter).context("create dGPU D3D12 device")?;
    let igpu = create_device(&igpu_entry.adapter).context("create iGPU D3D12 device")?;
    let dgpu_queue = create_queue(&dgpu, args.queue.d3d12(), "crossprobe-dgpu-main")?;
    let igpu_queue = create_queue(&igpu, args.queue.d3d12(), "crossprobe-igpu-main")?;
    let igpu_direct_queue = if args.sync == SyncMode::Chain {
        Some(create_queue(
            &igpu,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            "crossprobe-igpu-chain",
        )?)
    } else {
        None
    };

    let desc = nv12_desc(args.width, args.height);
    let (dgpu_layouts, dgpu_total) = copy_layouts(&dgpu, &desc);
    let (igpu_layouts, igpu_total) = copy_layouts(&igpu, &desc);
    print_layouts("dGPU", &dgpu_layouts, dgpu_total);
    print_layouts("iGPU", &igpu_layouts, igpu_total);
    if dgpu_layouts != igpu_layouts || dgpu_total != igpu_total || dgpu_total == 0 {
        bail!("copy footprints differ or are empty");
    }
    let allocation_size = dgpu_total.div_ceil(65_536) * 65_536;
    println!(
        "allocation: total={} aligned={}",
        dgpu_total, allocation_size
    );

    let mut source = create_texture(
        &dgpu,
        args.width,
        args.height,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_FLAG_NONE,
        "crossprobe-source",
    )?;
    let mut local = create_texture(
        &igpu,
        args.width,
        args.height,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_FLAG_NONE,
        "crossprobe-local",
    )?;
    let dgpu_stage = create_buffer(
        &dgpu,
        D3D12_HEAP_TYPE_DEFAULT,
        allocation_size,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_FLAG_NONE,
        "crossprobe-dgpu-stage",
    )?;
    let igpu_stage = create_buffer(
        &igpu,
        D3D12_HEAP_TYPE_DEFAULT,
        allocation_size,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_FLAG_NONE,
        "crossprobe-igpu-stage",
    )?;
    let readback = create_buffer(
        &igpu,
        D3D12_HEAP_TYPE_READBACK,
        allocation_size,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_FLAG_NONE,
        "crossprobe-readback",
    )?;

    let (heap_dgpu, heap_igpu, heap_handle) = create_cross_heap(&dgpu, &igpu, allocation_size)?;
    let (cross_dgpu, cross_igpu) =
        create_cross_buffers(&dgpu, &igpu, &heap_dgpu, &heap_igpu, allocation_size)?;

    if args.source_api == ApiKind::D3d12 {
        let upload = create_buffer(
            &dgpu,
            D3D12_HEAP_TYPE_UPLOAD,
            allocation_size,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            D3D12_RESOURCE_FLAG_NONE,
            "crossprobe-upload",
        )?;
        fill_upload(&upload, &dgpu_layouts)?;

        let init_fence = create_fence(&dgpu, D3D12_FENCE_FLAG_NONE)?;
        let init_event = EventHandle::new()?;
        let mut cmd = create_cmd(&dgpu, args.queue.d3d12(), "crossprobe-upload-list")?;
        unsafe {
            for plane in 0..2u32 {
                let dst = texture_location(&source, plane);
                let src = footprint_location(&upload, dgpu_layouts[plane as usize]);
                cmd.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            }
            transition(
                &cmd.list,
                &source,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            close_execute(&mut cmd, &dgpu_queue)?;
            dgpu_queue
                .Signal(&init_fence, 1)
                .context("signal upload fence")?;
        }
        wait_fence(&init_fence, 1, init_event.0, 5_000).context("wait upload completion")?;
        println!("upload/source texture initialized");
    }

    let mut _source11_guard = None;
    if args.source_api == ApiKind::D3d11 {
        let shared = create_d3d11_shared_nv12(dgpu_entry, args.width, args.height)
            .context("create dGPU D3D11 shared source")?;
        source = open_shared(&dgpu, shared.handle).context("open D3D11 source in D3D12")?;
        fill_d3d11_shared_nv12(&shared, args.width, args.height)
            .context("fill dGPU D3D11 shared source after D3D12 open")?;
        _source11_guard = Some(shared);
        println!("D3D11 shared source initialized after D3D12 open");
    }

    let mut _local11_guard = None;
    if args.local_api == ApiKind::D3d11 {
        let shared = create_d3d11_shared_nv12(igpu_entry, args.width, args.height)
            .context("create iGPU D3D11 shared local texture")?;
        local = open_shared(&igpu, shared.handle).context("open D3D11 local in D3D12")?;
        _local11_guard = Some(shared);
        println!("D3D11 shared local texture opened in D3D12");
    }
    let shared_dgpu = create_fence(
        &dgpu,
        D3D12_FENCE_FLAG_SHARED | D3D12_FENCE_FLAG_SHARED_CROSS_ADAPTER,
    )?;
    let shared_handle = share_object(&dgpu, &shared_dgpu)?;
    let shared_igpu: ID3D12Fence = open_shared(&igpu, shared_handle)?;
    unsafe {
        let _ = CloseHandle(shared_handle);
    }
    let dgpu_done = create_fence(&dgpu, D3D12_FENCE_FLAG_NONE)?;
    let igpu_done = create_fence(&igpu, D3D12_FENCE_FLAG_NONE)?;
    let chain_fence = create_fence(&igpu, D3D12_FENCE_FLAG_NONE)?;
    let dgpu_event = EventHandle::new()?;
    let shared_event = EventHandle::new()?;
    let igpu_event = EventHandle::new()?;

    let mut out_cmd = create_cmd(&dgpu, args.queue.d3d12(), "crossprobe-dgpu-out")?;
    unsafe {
        match args.copy_mode {
            CopyMode::Direct => {
                for plane in 0..2u32 {
                    let dst = footprint_location(&cross_dgpu, dgpu_layouts[plane as usize]);
                    let src = texture_location(&source, plane);
                    out_cmd.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                }
            }
            CopyMode::Staged => {
                for plane in 0..2u32 {
                    let dst = footprint_location(&dgpu_stage, dgpu_layouts[plane as usize]);
                    let src = texture_location(&source, plane);
                    out_cmd.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                }
                out_cmd
                    .list
                    .CopyBufferRegion(&cross_dgpu, 0, &dgpu_stage, 0, allocation_size);
            }
        }
        close_execute(&mut out_cmd, &dgpu_queue)?;
        dgpu_queue
            .Signal(&shared_dgpu, 1)
            .context("signal shared fence")?;
        dgpu_queue
            .Signal(&dgpu_done, 1)
            .context("signal dGPU done fence")?;
    }
    println!("dGPU copy submitted");
    if let Err(error) = wait_fence(&dgpu_done, 1, dgpu_event.0, 5_000) {
        eprintln!("dGPU copy completion failed: {error:#}");
        dump_removed("dGPU", &dgpu);
        dump_removed("iGPU", &igpu);
        bail!("dGPU copy did not complete");
    }
    println!("dGPU copy completed and shared fence signaled");

    if args.sync == SyncMode::CpuWait {
        if let Err(error) = wait_fence(&shared_igpu, 1, shared_event.0, 5_000) {
            eprintln!("CPU wait for cross-adapter fence failed: {error:#}");
            dump_removed("dGPU", &dgpu);
            dump_removed("iGPU", &igpu);
            bail!("cross-adapter fence was not visible to the CPU on the iGPU side");
        }
        println!("CPU observed cross-adapter fence on iGPU object");
    }

    let mut in_cmd = create_cmd(&igpu, args.queue.d3d12(), "crossprobe-igpu-in")?;
    unsafe {
        match args.sync {
            SyncMode::QueueWait => {
                igpu_queue
                    .Wait(&shared_igpu, 1)
                    .context("queue wait on cross-adapter fence")?;
            }
            SyncMode::CpuWait => {}
            SyncMode::Chain => {
                let direct = igpu_direct_queue
                    .as_ref()
                    .ok_or_else(|| anyhow!("chain queue missing"))?;
                direct
                    .Wait(&shared_igpu, 1)
                    .context("direct queue wait on cross-adapter fence")?;
                direct
                    .Signal(&chain_fence, 1)
                    .context("signal chain fence")?;
                igpu_queue
                    .Wait(&chain_fence, 1)
                    .context("copy queue wait on chain fence")?;
            }
        }

        // Preserve the raw cross-buffer bytes in the readback buffer first. This
        // separates "source -> cross buffer" failure from "buffer -> NV12" failure.
        in_cmd
            .list
            .CopyBufferRegion(&readback, 0, &cross_igpu, 0, allocation_size);
        match args.copy_mode {
            CopyMode::Direct => {
                for plane in 0..2u32 {
                    let dst = texture_location(&local, plane);
                    let src = footprint_location(&cross_igpu, igpu_layouts[plane as usize]);
                    in_cmd.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                }
            }
            CopyMode::Staged => {
                in_cmd
                    .list
                    .CopyBufferRegion(&igpu_stage, 0, &cross_igpu, 0, allocation_size);
                for plane in 0..2u32 {
                    let dst = texture_location(&local, plane);
                    let src = footprint_location(&igpu_stage, igpu_layouts[plane as usize]);
                    in_cmd.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                }
            }
        }
        close_execute(&mut in_cmd, &igpu_queue)?;
        igpu_queue
            .Signal(&igpu_done, 1)
            .context("signal iGPU done fence")?;
    }
    println!("iGPU copy submitted");
    if let Err(error) = wait_fence(&igpu_done, 1, igpu_event.0, 5_000) {
        eprintln!("iGPU copy completion failed: {error:#}");
        dump_removed("dGPU", &dgpu);
        dump_removed("iGPU", &igpu);
        bail!("iGPU copy did not complete");
    }
    println!("iGPU copy completed");

    validate_buffer(&readback, &igpu_layouts, "raw cross-buffer bytes")?;

    let rb2 = create_buffer(
        &igpu,
        D3D12_HEAP_TYPE_READBACK,
        allocation_size,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_FLAG_NONE,
        "crossprobe-readback-texture",
    )?;
    let rb_fence = create_fence(&igpu, D3D12_FENCE_FLAG_NONE)?;
    let rb_event = EventHandle::new()?;
    let mut rb_cmd = create_cmd(&igpu, args.queue.d3d12(), "crossprobe-readback-list")?;
    unsafe {
        transition(
            &rb_cmd.list,
            &local,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        for plane in 0..2u32 {
            let dst = footprint_location(&rb2, igpu_layouts[plane as usize]);
            let src = texture_location(&local, plane);
            rb_cmd.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        }
        close_execute(&mut rb_cmd, &igpu_queue)?;
        igpu_queue
            .Signal(&rb_fence, 1)
            .context("signal readback fence")?;
    }
    wait_fence(&rb_fence, 1, rb_event.0, 5_000).context("wait texture readback")?;
    validate_buffer(&rb2, &igpu_layouts, "round-tripped NV12 texture")?;

    println!("PASS: cross-adapter NV12 round trip validated");
    unsafe {
        let _ = CloseHandle(heap_handle);
    }
    Ok(())
}

fn enumerate_adapters() -> Result<Vec<AdapterEntry>> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().context("CreateDXGIFactory1")?;
        let mut result = Vec::new();
        for index in 0u32.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(_) => break,
            };
            let desc = adapter.GetDesc1()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            result.push(AdapterEntry {
                adapter,
                name: String::from_utf16_lossy(&desc.Description[..end]),
                luid_low: desc.AdapterLuid.LowPart,
                memory: desc.DedicatedVideoMemory as u64,
                index,
            });
        }
        if result.len() < 2 {
            bail!("need at least two hardware adapters");
        }
        Ok(result)
    }
}

fn choose_dgpu(entries: &[AdapterEntry], luid_low: Option<u32>) -> Result<&AdapterEntry> {
    if let Some(luid) = luid_low {
        return entries
            .iter()
            .find(|entry| entry.luid_low == luid)
            .ok_or_else(|| anyhow!("no adapter with dGPU LUID low 0x{luid:08x}"));
    }
    entries
        .iter()
        .find(|entry| entry.memory > 1024 * 1024 * 1024)
        .ok_or_else(|| anyhow!("no discrete adapter found"))
}

fn choose_igpu(entries: &[AdapterEntry], luid_low: Option<u32>) -> Result<&AdapterEntry> {
    if let Some(luid) = luid_low {
        return entries
            .iter()
            .find(|entry| entry.luid_low == luid)
            .ok_or_else(|| anyhow!("no adapter with iGPU LUID low 0x{luid:08x}"));
    }
    entries
        .iter()
        .min_by_key(|entry| entry.memory)
        .ok_or_else(|| anyhow!("no integrated adapter found"))
}

fn enable_debug_and_dred() {
    unsafe {
        match debug_interface::<ID3D12Debug>() {
            Ok(debug) => {
                debug.EnableDebugLayer();
                println!("debug layer: enabled");
            }
            Err(error) => println!("debug layer unavailable: {error}"),
        }
        if let Ok(debug1) = debug_interface::<ID3D12Debug1>() {
            debug1.SetEnableSynchronizedCommandQueueValidation(true);
            println!("synchronized command queue validation: enabled");
        }
        if let Ok(settings) = debug_interface::<ID3D12DeviceRemovedExtendedDataSettings>() {
            settings.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
            settings.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
            println!("DRED breadcrumbs/page faults: forced on");
        } else {
            println!("DRED settings unavailable");
        }
    }
}

fn create_d3d11_device(entry: &AdapterEntry) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    unsafe {
        let adapter: IDXGIAdapter = entry.adapter.cast().context("cast DXGI adapter")?;
        let mut device = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .context("D3D11CreateDevice")?;
        let device: ID3D11Device = device.ok_or_else(|| anyhow!("D3D11 device was null"))?;
        let context = device
            .GetImmediateContext()
            .context("no D3D11 immediate context")?;
        Ok((device, context))
    }
}

fn create_d3d11_shared_nv12(
    entry: &AdapterEntry,
    width: u32,
    height: u32,
) -> Result<D3d11SharedTexture> {
    let (device, context) = create_d3d11_device(entry)?;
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
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
    };
    unsafe {
        let mut texture = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create D3D11 shared NV12")?;
        let texture: ID3D11Texture2D = texture.ok_or_else(|| anyhow!("D3D11 texture was null"))?;
        let resource: IDXGIResource1 = texture.cast().context("cast D3D11 shared resource")?;
        let handle = resource
            .CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())
            .context("CreateSharedHandle(D3D11 NV12)")?;
        Ok(D3d11SharedTexture {
            _device: device,
            context,
            texture,
            handle,
        })
    }
}

fn fill_d3d11_shared_nv12(shared: &D3d11SharedTexture, width: u32, height: u32) -> Result<()> {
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
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
    };
    unsafe {
        let mut staging = None;
        shared
            ._device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .context("create D3D11 staging NV12")?;
        let staging: ID3D11Texture2D =
            staging.ok_or_else(|| anyhow!("staging texture was null"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        shared
            .context
            .Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
            .context("map D3D11 staging NV12")?;
        for row in 0..height {
            let row_ptr = (mapped.pData as *mut u8).add(row as usize * mapped.RowPitch as usize);
            for x in 0..width {
                *row_ptr.add(x as usize) = expected_byte(0, x, row, 0);
            }
        }
        for row in 0..height / 2 {
            let row_ptr =
                (mapped.pData as *mut u8).add((height + row) as usize * mapped.RowPitch as usize);
            for x in 0..width / 2 {
                for channel in 0..2 {
                    *row_ptr.add(x as usize * 2 + channel) = expected_byte(1, x, row, channel);
                }
            }
        }
        shared.context.Unmap(&staging, 0);
        shared
            .context
            .CopySubresourceRegion(&shared.texture, 0, 0, 0, 0, &staging, 0, None);
        let mut query = None;
        shared
            ._device
            .CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut query),
            )
            .context("create D3D11 fill event query")?;
        let query: ID3D11Query1 = query
            .ok_or_else(|| anyhow!("D3D11 query was null"))?
            .cast()
            .context("cast D3D11 query")?;
        shared.context.End(&query);
        shared.context.Flush();
        loop {
            let mut ready = windows::core::BOOL(0);
            match shared
                .context
                .GetData(&query, Some(&mut ready as *mut _ as *mut c_void), 4, 0)
            {
                Ok(()) if ready.0 != 0 => break,
                Ok(()) => std::thread::sleep(std::time::Duration::from_millis(1)),
                Err(error) => return Err(error).context("wait D3D11 source fill"),
            }
        }
    }
    Ok(())
}

fn debug_interface<T: Interface>() -> Result<T> {
    unsafe {
        let mut object = None;
        D3D12GetDebugInterface(&mut object).context("D3D12GetDebugInterface")?;
        object.ok_or_else(|| anyhow!("debug interface returned null"))
    }
}

fn create_device(adapter: &IDXGIAdapter1) -> Result<ID3D12Device> {
    unsafe {
        let mut device = None;
        D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device)
            .context("D3D12CreateDevice")?;
        device.ok_or_else(|| anyhow!("D3D12CreateDevice returned null"))
    }
}

fn create_queue(
    device: &ID3D12Device,
    kind: D3D12_COMMAND_LIST_TYPE,
    name: &str,
) -> Result<ID3D12CommandQueue> {
    unsafe {
        let desc = D3D12_COMMAND_QUEUE_DESC {
            Type: kind,
            ..Default::default()
        };
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&desc)
            .context("CreateCommandQueue")?;
        set_object_name(&queue, name)?;
        Ok(queue)
    }
}

fn set_object_name<T: Interface>(object: &T, name: &str) -> Result<()> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // ID3D12Object::SetName is available on every object used here, but the
        // windows crate exposes it per concrete type. Going through ID3D12Object
        // keeps this helper small.
        let object: ID3D12Object = object.cast().context("cast object for SetName")?;
        object.SetName(PCWSTR(wide.as_ptr()))?;
    }
    Ok(())
}

fn create_fence(device: &ID3D12Device, flags: D3D12_FENCE_FLAGS) -> Result<ID3D12Fence> {
    unsafe { device.CreateFence(0, flags).context("CreateFence") }
}

fn create_cmd(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE, name: &str) -> Result<Cmd> {
    unsafe {
        let allocator = device
            .CreateCommandAllocator(kind)
            .context("CreateCommandAllocator")?;
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, kind, &allocator, None)
            .context("CreateCommandList")?;
        set_object_name(&list, name)?;
        Ok(Cmd {
            _allocator: allocator,
            list,
        })
    }
}

fn close_execute(cmd: &mut Cmd, queue: &ID3D12CommandQueue) -> Result<()> {
    unsafe {
        cmd.list.Close().context("close command list")?;
        let list: ID3D12CommandList = cmd.list.cast().context("cast command list")?;
        queue.ExecuteCommandLists(&[Some(list)]);
    }
    Ok(())
}

fn wait_fence(fence: &ID3D12Fence, value: u64, event: HANDLE, timeout_ms: u32) -> Result<()> {
    unsafe {
        fence
            .SetEventOnCompletion(value, event)
            .context("SetEventOnCompletion")?;
        if WaitForSingleObject(event, timeout_ms) != WAIT_OBJECT_0 {
            bail!("timeout after {timeout_ms} ms");
        }
    }
    Ok(())
}

fn create_texture(
    device: &ID3D12Device,
    width: u32,
    height: u32,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
    name: &str,
) -> Result<ID3D12Resource> {
    let mut desc = nv12_desc(width, height);
    desc.Flags = flags;
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    unsafe {
        let mut texture = None;
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut texture,
            )
            .context("create NV12 texture")?;
        let texture: ID3D12Resource = texture.ok_or_else(|| anyhow!("NV12 texture was null"))?;
        set_object_name(&texture, name)?;
        Ok(texture)
    }
}

fn create_buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    bytes: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
    name: &str,
) -> Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: heap_type,
        ..Default::default()
    };
    let desc = buffer_desc(bytes, flags);
    unsafe {
        let mut buffer = None;
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut buffer)
            .context("create buffer")?;
        let buffer: ID3D12Resource = buffer.ok_or_else(|| anyhow!("buffer was null"))?;
        set_object_name(&buffer, name)?;
        Ok(buffer)
    }
}

fn buffer_desc(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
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
        Flags: flags,
        ..Default::default()
    }
}

fn create_cross_heap(
    dgpu: &ID3D12Device,
    igpu: &ID3D12Device,
    bytes: u64,
) -> Result<(ID3D12Heap, ID3D12Heap, HANDLE)> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_SHARED | D3D12_HEAP_FLAG_SHARED_CROSS_ADAPTER,
    };
    unsafe {
        let mut heap_dgpu = None;
        dgpu.CreateHeap(&desc, &mut heap_dgpu)
            .context("create cross-adapter heap")?;
        let heap_dgpu: ID3D12Heap = heap_dgpu.ok_or_else(|| anyhow!("cross heap was null"))?;
        let handle = share_object(dgpu, &heap_dgpu)?;
        let heap_igpu: ID3D12Heap = open_shared(igpu, handle).context("open cross heap on iGPU")?;
        Ok((heap_dgpu, heap_igpu, handle))
    }
}

fn create_cross_buffers(
    dgpu: &ID3D12Device,
    igpu: &ID3D12Device,
    heap_dgpu: &ID3D12Heap,
    heap_igpu: &ID3D12Heap,
    bytes: u64,
) -> Result<(ID3D12Resource, ID3D12Resource)> {
    let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER);
    unsafe {
        let mut a = None;
        dgpu.CreatePlacedResource(
            heap_dgpu,
            0,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut a,
        )
        .context("create dGPU cross buffer")?;
        let cross_dgpu: ID3D12Resource = a.ok_or_else(|| anyhow!("dGPU cross buffer was null"))?;
        set_object_name(&cross_dgpu, "crossprobe-cross-dgpu")?;
        let mut b = None;
        igpu.CreatePlacedResource(
            heap_igpu,
            0,
            &desc,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            None,
            &mut b,
        )
        .context("create iGPU cross buffer")?;
        let cross_igpu: ID3D12Resource = b.ok_or_else(|| anyhow!("iGPU cross buffer was null"))?;
        set_object_name(&cross_igpu, "crossprobe-cross-igpu")?;
        Ok((cross_dgpu, cross_igpu))
    }
}

fn share_object<P0>(device: &ID3D12Device, object: P0) -> Result<HANDLE>
where
    P0: windows::core::Param<ID3D12DeviceChild>,
{
    unsafe {
        device
            .CreateSharedHandle(object, None, GENERIC_ALL.0, PCWSTR::null())
            .context("CreateSharedHandle")
    }
}

fn open_shared<T: Interface>(device: &ID3D12Device, handle: HANDLE) -> Result<T> {
    unsafe {
        let mut object = None;
        device
            .OpenSharedHandle(handle, &mut object)
            .context("OpenSharedHandle")?;
        object.ok_or_else(|| anyhow!("OpenSharedHandle returned null"))
    }
}

fn nv12_desc(width: u32, height: u32) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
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
        ..Default::default()
    }
}

fn copy_layouts(
    device: &ID3D12Device,
    desc: &D3D12_RESOURCE_DESC,
) -> ([D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2], u64) {
    let mut layouts = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
    let mut total = 0u64;
    unsafe {
        device.GetCopyableFootprints(
            desc,
            0,
            2,
            0,
            Some(layouts.as_mut_ptr()),
            None,
            None,
            Some(&mut total),
        );
    }
    (layouts, total)
}

fn print_layouts(label: &str, layouts: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2], total: u64) {
    for (plane, layout) in layouts.iter().enumerate() {
        println!(
            "{label} plane{plane}: offset={} rowPitch={} format={:?} {}x{} depth={}",
            layout.Offset,
            layout.Footprint.RowPitch,
            layout.Footprint.Format,
            layout.Footprint.Width,
            layout.Footprint.Height,
            layout.Footprint.Depth
        );
    }
    println!("{label} total footprint bytes={total}");
}

fn bytes_per_texel(plane: u32) -> usize {
    if plane == 0 { 1 } else { 2 }
}

fn expected_byte(plane: u32, x: u32, row: u32, channel: usize) -> u8 {
    if plane == 0 {
        (x.wrapping_add(row.wrapping_mul(3)) & 0xff) as u8
    } else if channel == 0 {
        (x.wrapping_mul(5).wrapping_add(row) & 0xff) as u8
    } else {
        255u8.wrapping_sub((x.wrapping_mul(5).wrapping_add(row) & 0xff) as u8)
    }
}

fn fill_upload(
    buffer: &ID3D12Resource,
    layouts: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
) -> Result<()> {
    unsafe {
        let mut ptr = null_mut::<c_void>();
        buffer.Map(0, None, Some(&mut ptr)).context("map upload")?;
        let base = ptr as *mut u8;
        for (plane_index, layout) in layouts.iter().enumerate() {
            let plane = plane_index as u32;
            let bpp = bytes_per_texel(plane);
            for row in 0..layout.Footprint.Height {
                let row_ptr = base.add(
                    layout.Offset as usize + row as usize * layout.Footprint.RowPitch as usize,
                );
                for x in 0..layout.Footprint.Width {
                    for channel in 0..bpp {
                        *row_ptr.add(x as usize * bpp + channel) =
                            expected_byte(plane, x, row, channel);
                    }
                }
            }
        }
        buffer.Unmap(0, None);
    }
    Ok(())
}

fn validate_buffer(
    buffer: &ID3D12Resource,
    layouts: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
    label: &str,
) -> Result<()> {
    let mut mismatches = 0usize;
    let mut first = None;
    unsafe {
        let mut ptr = null_mut::<c_void>();
        buffer
            .Map(0, None, Some(&mut ptr))
            .context("map validation buffer")?;
        let base = ptr as *const u8;
        for (plane_index, layout) in layouts.iter().enumerate() {
            let plane = plane_index as u32;
            let bpp = bytes_per_texel(plane);
            for row in 0..layout.Footprint.Height {
                let row_ptr = base.add(
                    layout.Offset as usize + row as usize * layout.Footprint.RowPitch as usize,
                );
                for x in 0..layout.Footprint.Width {
                    for channel in 0..bpp {
                        let actual = *row_ptr.add(x as usize * bpp + channel);
                        let expected = expected_byte(plane, x, row, channel);
                        if actual != expected {
                            if first.is_none() {
                                first = Some(format!(
                                    "plane{plane} x{x} row{row} channel{channel}: actual=0x{actual:02x} expected=0x{expected:02x}"
                                ));
                            }
                            mismatches += 1;
                        }
                    }
                }
            }
        }
        buffer.Unmap(0, None);
    }
    if mismatches != 0 {
        bail!(
            "{label}: {mismatches} byte mismatches; first {}",
            first.unwrap_or_default()
        );
    }
    println!("{label}: byte validation passed");
    Ok(())
}

fn texture_location(resource: &ID3D12Resource, subresource: u32) -> D3D12_TEXTURE_COPY_LOCATION {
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

fn transition(
    list: &ID3D12GraphicsCommandList,
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    unsafe {
        list.ResourceBarrier(&[barrier]);
    }
}

fn dump_removed(label: &str, device: &ID3D12Device) {
    unsafe {
        match device.GetDeviceRemovedReason() {
            Ok(()) => println!("{label}: device is not removed"),
            Err(error) => println!("{label}: removed reason: {error}"),
        }
        if let Ok(dred) = device.cast::<ID3D12DeviceRemovedExtendedData1>() {
            if let Ok(output) = dred.GetAutoBreadcrumbsOutput1() {
                let mut node = output.pHeadAutoBreadcrumbNode;
                while !node.is_null() {
                    let current = &*node;
                    let last = if current.pLastBreadcrumbValue.is_null() {
                        None
                    } else {
                        Some(*current.pLastBreadcrumbValue)
                    };
                    println!(
                        "{label} DRED node: count={} last_completed={last:?}",
                        current.BreadcrumbCount
                    );
                    if !current.pCommandHistory.is_null() {
                        let count = current.BreadcrumbCount.min(64);
                        for index in 0..count {
                            let op = *current.pCommandHistory.add(index as usize);
                            let marker = if Some(index) == last {
                                " completed-last"
                            } else {
                                ""
                            };
                            println!("  op[{index}]={}{marker}", op.0);
                        }
                    }
                    node = current.pNext;
                }
            }
            if let Ok(page) = dred.GetPageFaultAllocationOutput1() {
                println!("{label} DRED page fault VA=0x{:x}", page.PageFaultVA);
            }
        }
    }
}
