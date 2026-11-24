//! wincap: Windows.Graphics.Capture で指定プロセスのメインウィンドウを 1 枚撮って PNG にする。
//! DWM の合成結果（GPUI の DirectComposition + mpv の子 HWND）をそのまま写す。
//! 他のウィンドウに隠れていても撮れ、フォーカスや Z 順を変えない。
//!
//! 使い方: wincap <pid> <out.png>

use std::time::{Duration, Instant};

use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, Interface};

fn find_window(pid: u32) -> Option<HWND> {
    struct Ctx {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(l.0 as *mut Ctx);
            let mut p = 0u32;
            GetWindowThreadProcessId(h, Some(&mut p));
            let owner = GetWindow(h, GW_OWNER).unwrap_or_default();
            if p == ctx.pid && IsWindowVisible(h).as_bool() && owner.is_invalid() {
                ctx.found = Some(h);
                return false.into();
            }
            true.into()
        }
    }
    let mut ctx = Ctx { pid, found: None };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

fn main() -> windows::core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("使い方: wincap <pid> <out.png>");
        std::process::exit(2);
    }
    let pid: u32 = args[1].parse().expect("pid");
    let out = &args[2];
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    let hwnd = find_window(pid).expect("ウィンドウが見つかりません");

    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device = device.unwrap();
    let context = context.unwrap();
    let dxgi: IDXGIDevice = device.cast()?;
    let d3d: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;

    let size = item.Size()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &d3d,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        size,
    )?;
    let session = pool.CreateCaptureSession(&item)?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);
    session.StartCapture()?;

    // 最初のフレームを待ち、その後 300ms の間に来た新しいフレームがあればそちらを使う
    // （WGC は内容が変わったときだけ次のフレームを送る）
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut latest = None;
    let mut settle_until = None;
    loop {
        if let Ok(f) = pool.TryGetNextFrame() {
            latest = Some(f);
            settle_until.get_or_insert(Instant::now() + Duration::from_millis(300));
        }
        if settle_until.is_some_and(|t| Instant::now() > t) {
            break;
        }
        if Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    let frame = latest.expect("フレームが来ません");
    let content = frame.ContentSize()?;
    let surface = frame.Surface()?;
    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
    let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { tex.GetDesc(&mut desc) };
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.MiscFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
    }
    let staging = staging.unwrap();
    let (w, h) = (
        (content.Width as u32).min(desc.Width),
        (content.Height as u32).min(desc.Height),
    );
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    unsafe {
        context.CopyResource(&staging, &tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let src = mapped.pData as *const u8;
        for y in 0..h as usize {
            let row = std::slice::from_raw_parts(src.add(y * mapped.RowPitch as usize), w as usize * 4);
            let dst = &mut rgba[y * w as usize * 4..(y + 1) * w as usize * 4];
            for x in 0..w as usize {
                dst[x * 4] = row[x * 4 + 2];
                dst[x * 4 + 1] = row[x * 4 + 1];
                dst[x * 4 + 2] = row[x * 4];
                dst[x * 4 + 3] = 255;
            }
        }
        context.Unmap(&staging, 0);
    }
    let _ = session.Close();
    let _ = pool.Close();

    let file = std::io::BufWriter::new(std::fs::File::create(out).expect("出力を作れません"));
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut wr| wr.write_image_data(&rgba))
        .expect("PNG を書けません");
    println!("{w}x{h} -> {out}");
    Ok(())
}
