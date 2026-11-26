use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, MF_VERSION, MFCreateDXGIDeviceManager, MFStartup,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

pub struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    pub adapter_name: String,
    pub adapter_luid: LUID,
    pub _dedicated_video_memory: u64,
}

impl Gpu {
    pub fn create() -> Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, 0).context("MFStartup failed")?;
            let mut device = None;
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
