use hl_render::gpu::Gpu;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2DARRAY;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

fn main() {
    let gpu = Gpu::create().unwrap();
    for array in [2u32, 8, 64] {
        for bind in [
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_DECODER.0) as u32,
        ] {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 320,
                Height: 192,
                MipLevels: 1,
                ArraySize: array,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            let created = unsafe {
                gpu.device()
                    .CreateTexture2D(&desc, None, Some(&mut texture))
            };
            if created.is_err() {
                println!("array={array} bind={bind:x}: create {:?}", created);
                continue;
            }
            let texture = texture.unwrap();
            for view_array in [1u32, array] {
                let mut vd = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8_UNORM,
                    ViewDimension: D3D_SRV_DIMENSION_TEXTURE2DARRAY,
                    ..Default::default()
                };
                vd.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    FirstArraySlice: 0,
                    ArraySize: view_array,
                };
                let mut view = None;
                let vr = unsafe {
                    gpu.device()
                        .CreateShaderResourceView(&texture, Some(&vd), Some(&mut view))
                };
                println!(
                    "array={array} bind={bind:x} view_array={view_array}: {:?}",
                    vr.map(|_| view.is_some())
                );
            }
        }
    }
}
