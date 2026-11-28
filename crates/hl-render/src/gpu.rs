use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice,
    IDXGIFactory1,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, MF_VERSION, MFCreateDXGIDeviceManager, MFStartup,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AdapterSelection {
    #[default]
    Auto,
    Integrated,
    Discrete,
    Luid(LUID),
}

#[derive(Clone, Debug)]
pub struct AdapterInfo {
    pub index: u32,
    pub name: String,
    pub luid: LUID,
    pub dedicated_video_memory: u64,
    pub shared_system_memory: u64,
}

pub struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    pub adapter_name: String,
    pub adapter_luid: LUID,
    pub _dedicated_video_memory: u64,
}

pub fn enumerate_adapters() -> Result<Vec<AdapterInfo>> {
    Ok(adapter_objects()?
        .into_iter()
        .map(|(_, info)| info)
        .collect())
}

fn adapter_objects() -> Result<Vec<(IDXGIAdapter1, AdapterInfo)>> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().context("CreateDXGIFactory1 failed")?;
        let mut adapters = Vec::new();
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(_) => break,
            };
            let desc = adapter.GetDesc1().context("adapter GetDesc1 failed")?;
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            adapters.push((
                adapter,
                AdapterInfo {
                    index,
                    name: String::from_utf16_lossy(&desc.Description[..end]),
                    luid: desc.AdapterLuid,
                    dedicated_video_memory: desc.DedicatedVideoMemory as u64,
                    shared_system_memory: desc.SharedSystemMemory as u64,
                },
            ));
        }
        if adapters.is_empty() {
            bail!("DXGI enumerated no hardware adapters");
        }
        Ok(adapters)
    }
}

pub(crate) fn select_adapter(selection: AdapterSelection) -> Result<Option<IDXGIAdapter1>> {
    let adapters = adapter_objects()?;
    match selection {
        AdapterSelection::Auto => Ok(None),
        AdapterSelection::Integrated => Ok(adapters
            .into_iter()
            .min_by_key(|(_, info)| info.dedicated_video_memory)
            .map(|(adapter, _)| adapter)),
        AdapterSelection::Discrete => Ok(adapters
            .into_iter()
            .max_by_key(|(_, info)| info.dedicated_video_memory)
            .map(|(adapter, _)| adapter)),
        AdapterSelection::Luid(luid) => adapters
            .into_iter()
            .find(|(_, info)| {
                info.luid.HighPart == luid.HighPart && info.luid.LowPart == luid.LowPart
            })
            .map(|(adapter, _)| adapter)
            .map(Some)
            .ok_or_else(|| {
                anyhow!(
                    "no DXGI hardware adapter with LUID 0x{:08x}/0x{:08x}",
                    luid.HighPart as u32,
                    luid.LowPart
                )
            }),
    }
}

impl Gpu {
    pub fn create() -> Result<Self> {
        Self::create_with_adapter(AdapterSelection::Auto)
    }

    pub fn create_with_adapter(selection: AdapterSelection) -> Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, 0).context("MFStartup failed")?;
            let adapter1 = select_adapter(selection)?;
            let adapter = adapter1
                .as_ref()
                .map(|adapter| adapter.cast::<IDXGIAdapter>())
                .transpose()
                .context("cast selected adapter to IDXGIAdapter")?;
            let mut device = None;
            if let Some(adapter) = &adapter {
                D3D11CreateDevice(
                    adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
                .context("D3D11CreateDevice(selected adapter) failed")?;
            } else {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
                .context("D3D11CreateDevice failed")?;
            }
            let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice returned no device"))?;
            let _ = device
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            let context = device
                .GetImmediateContext()
                .context("no immediate context")?;
            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)
                .context("MFCreateDXGIDeviceManager failed")?;
            let manager =
                manager.ok_or_else(|| anyhow!("MFCreateDXGIDeviceManager returned none"))?;
            manager
                .ResetDevice(&device, token)
                .context("DXGI manager ResetDevice failed")?;

            let dxgi: IDXGIDevice = device.cast().context("device is not DXGI")?;
            let adapter = dxgi.GetAdapter().context("GetAdapter failed")?;
            let desc = adapter.GetDesc().context("adapter GetDesc failed")?;
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let adapter_name = String::from_utf16_lossy(&desc.Description[..end]);
            Ok(Self {
                device,
                context,
                manager,
                adapter_name,
                adapter_luid: desc.AdapterLuid,
                _dedicated_video_memory: desc.DedicatedVideoMemory as u64,
            })
        }
    }

    pub fn device(&self) -> ID3D11Device {
        self.device.clone()
    }

    pub fn context(&self) -> ID3D11DeviceContext {
        self.context.clone()
    }

    pub fn manager(&self) -> IMFDXGIDeviceManager {
        self.manager.clone()
    }

    pub fn luid_counter_fragment(&self) -> String {
        format!(
            "luid_0x{:08x}_0x{:08x}",
            self.adapter_luid.HighPart as u32, self.adapter_luid.LowPart
        )
    }
}
