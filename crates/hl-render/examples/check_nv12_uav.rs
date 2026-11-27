use hl_render::gpu::Gpu;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

fn main() {
    let gpu = Gpu::create().unwrap();
    unsafe {
        for format in [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM] {
            println!(
                "format {:?}: support {:?}",
                format,
                gpu.device().CheckFormatSupport(format)
            );
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 320,
            Height: 192,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        let created = gpu
            .device()
            .CreateTexture2D(&desc, None, Some(&mut texture));
        println!("nv12 texture create: {created:?}");
        if created.is_err() {
            return;
        }
        let texture = texture.unwrap();
        for (format, wdiv, hdiv) in [
            (DXGI_FORMAT_R8_UNORM, 1u32, 1u32),
            (DXGI_FORMAT_R8G8_UNORM, 2u32, 2u32),
        ] {
            let mut vd = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            vd.Anonymous.Texture2D = D3D11_TEX2D_UAV { MipSlice: 0 };
            let mut view = None;
            let result =
                gpu.device()
                    .CreateUnorderedAccessView(&texture, Some(&vd), Some(&mut view));
            println!(
                "uav {:?} plane {}x{}: {:?} view {}",
                format,
                desc.Width / wdiv,
                desc.Height / hdiv,
                result,
                view.is_some()
            );
        }
    }
}
