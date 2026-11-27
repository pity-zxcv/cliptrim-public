use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE3D;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::gpu::Gpu;

/// Parsed Adobe `.cube` 3D LUT. Data order follows the file format: red is
/// the fastest axis, then green, then blue.
#[derive(Clone, Debug, PartialEq)]
pub struct CubeLut {
    pub size: usize,
    pub colors: Vec<[f32; 3]>,
}

impl CubeLut {
    pub fn parse(text: &str) -> Result<Self> {
        let mut size = None;
        let mut colors = Vec::new();
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        for (line_index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(first) = parts.next() else {
                continue;
            };
            match first {
                "TITLE" => {}
                "LUT_3D_SIZE" => {
                    let value = parts
                        .next()
                        .and_then(|v| v.parse::<usize>().ok())
                        .ok_or_else(|| anyhow!("invalid LUT_3D_SIZE at line {}", line_index + 1))?;
                    if !matches!(value, 17 | 33 | 65) {
                        bail!("unsupported .cube LUT size {value}; supported sizes are 17, 33, 65");
                    }
                    size = Some(value);
                }
                "DOMAIN_MIN" => {
                    domain_min = parse_triplet(&mut parts, line_index)?;
                }
                "DOMAIN_MAX" => {
                    domain_max = parse_triplet(&mut parts, line_index)?;
                }
                "LUT_1D_SIZE" => {
                    bail!("1D .cube LUTs are not supported; use a 3D LUT");
                }
                _ => {
                    let r = first.parse::<f32>().with_context(|| {
                        format!("unknown .cube token '{first}' at line {}", line_index + 1)
                    })?;
                    let g = parts
                        .next()
                        .and_then(|v| v.parse::<f32>().ok())
                        .ok_or_else(|| anyhow!("missing green value at line {}", line_index + 1))?;
                    let b = parts
                        .next()
                        .and_then(|v| v.parse::<f32>().ok())
                        .ok_or_else(|| anyhow!("missing blue value at line {}", line_index + 1))?;
                    colors.push([r, g, b]);
                }
            }
        }
        let size = size.ok_or_else(|| anyhow!(".cube file has no LUT_3D_SIZE"))?;
        if domain_min != [0.0, 0.0, 0.0] || domain_max != [1.0, 1.0, 1.0] {
            bail!("only identity .cube domains 0..1 are supported");
        }
        let expected = size * size * size;
        if colors.len() != expected {
            bail!(
                ".cube LUT has {} colors, expected {} for size {}",
                colors.len(),
                expected,
                size
            );
        }
        if colors.iter().flatten().any(|v| !v.is_finite()) {
            bail!(".cube LUT contains a non-finite color");
        }
        Ok(Self { size, colors })
    }

    pub fn identity(size: usize) -> Result<Self> {
        if !matches!(size, 17 | 33 | 65) {
            bail!("unsupported identity LUT size {size}");
        }
        let mut colors = Vec::with_capacity(size * size * size);
        let max = (size - 1) as f32;
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    colors.push([r as f32 / max, g as f32 / max, b as f32 / max]);
                }
            }
        }
        Ok(Self { size, colors })
    }

    pub fn to_cube_text(&self) -> String {
        let mut text = format!("LUT_3D_SIZE {}\n", self.size);
        for color in &self.colors {
            text.push_str(&format!(
                "{:.8} {:.8} {:.8}\n",
                color[0], color[1], color[2]
            ));
        }
        text
    }

    /// CPU trilinear sample used by tests and validation. GPU rendering uses
    /// the same red-fastest layout in a Texture3D with hardware trilinear filtering.
    pub fn sample(&self, color: [f32; 3]) -> [f32; 3] {
        let max_index = self.size - 1;
        let mut coords = [[0.0f32; 2]; 3];
        let mut fracs = [0.0f32; 3];
        for axis in 0..3 {
            let scaled = color[axis].clamp(0.0, 1.0) * max_index as f32;
            let lo = scaled.floor().min((max_index - 1) as f32).max(0.0) as usize;
            let hi = (lo + 1).min(max_index);
            coords[axis] = [lo as f32, hi as f32];
            fracs[axis] = if hi == lo { 0.0 } else { scaled - lo as f32 };
        }
        let lo = [
            coords[0][0] as usize,
            coords[1][0] as usize,
            coords[2][0] as usize,
        ];
        let hi = [
            coords[0][1] as usize,
            coords[1][1] as usize,
            coords[2][1] as usize,
        ];
        let mut out = [0.0f32; 3];
        for (channel, output) in out.iter_mut().enumerate() {
            let mut value = 0.0;
            for z in 0..2 {
                for y in 0..2 {
                    for x in 0..2 {
                        let index = [x, y, z];
                        let r = if index[0] == 0 { lo[0] } else { hi[0] };
                        let g = if index[1] == 0 { lo[1] } else { hi[1] };
                        let b = if index[2] == 0 { lo[2] } else { hi[2] };
                        let weight = [x, y, z]
                            .iter()
                            .enumerate()
                            .map(|(axis, side)| {
                                if *side == 0 {
                                    1.0 - fracs[axis]
                                } else {
                                    fracs[axis]
                                }
                            })
                            .product::<f32>();
                        value += weight * self.colors[r + self.size * (g + self.size * b)][channel];
                    }
                }
            }
            *output = value;
        }
        out
    }
}

fn parse_triplet<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    line_index: usize,
) -> Result<[f32; 3]> {
    let mut out = [0.0; 3];
    for value in &mut out {
        *value = parts
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .ok_or_else(|| anyhow!("invalid domain triplet at line {}", line_index + 1))?;
    }
    Ok(out)
}

pub fn load_cube_lut(path: &Path) -> Result<CubeLut> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("read LUT {}", path.display()))?;
    CubeLut::parse(&text).with_context(|| format!("parse LUT {}", path.display()))
}

pub fn apply_intensity(input: [f32; 3], mapped: [f32; 3], intensity: f32) -> [f32; 3] {
    let t = intensity.clamp(0.0, 1.0);
    if t == 0.0 {
        return input;
    }
    if t == 1.0 {
        return mapped;
    }
    [
        input[0] + (mapped[0] - input[0]) * t,
        input[1] + (mapped[1] - input[1]) * t,
        input[2] + (mapped[2] - input[2]) * t,
    ]
}

/// GPU Texture3D and SRV for one LUT. `Clone` clones COM references, not data.
#[derive(Clone)]
pub struct GpuLut {
    _texture: ID3D11Texture3D,
    srv: ID3D11ShaderResourceView,
    pub size: u32,
}

impl GpuLut {
    pub fn new(gpu: &Gpu, lut: &CubeLut) -> Result<Self> {
        let mut rgba = Vec::with_capacity(lut.colors.len() * 4);
        for color in &lut.colors {
            rgba.extend_from_slice(&[color[0], color[1], color[2], 1.0]);
        }
        unsafe {
            let desc = D3D11_TEXTURE3D_DESC {
                Width: lut.size as u32,
                Height: lut.size as u32,
                Depth: lut.size as u32,
                MipLevels: 1,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let initial = D3D11_SUBRESOURCE_DATA {
                pSysMem: rgba.as_ptr().cast(),
                SysMemPitch: lut.size as u32 * 16,
                SysMemSlicePitch: lut.size as u32 * lut.size as u32 * 16,
            };
            let mut texture = None;
            gpu.device()
                .CreateTexture3D(&desc, Some(&initial), Some(&mut texture))
                .context("create LUT Texture3D")?;
            let texture = texture.ok_or_else(|| anyhow!("CreateTexture3D returned none"))?;
            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE3D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture3D: D3D11_TEX3D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut srv = None;
            gpu.device()
                .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
                .context("create LUT SRV")?;
            Ok(Self {
                _texture: texture,
                srv: srv.ok_or_else(|| anyhow!("CreateShaderResourceView LUT returned none"))?,
                size: lut.size as u32,
            })
        }
    }

    pub fn identity(gpu: &Gpu) -> Result<Self> {
        Self::new(gpu, &CubeLut::identity(17)?)
    }

    pub fn srv(&self) -> ID3D11ShaderResourceView {
        self.srv.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_lut_roundtrips_colors() {
        let lut = CubeLut::identity(17).unwrap();
        assert_eq!(lut.sample([0.0, 0.0, 0.0]), [0.0, 0.0, 0.0]);
        assert_eq!(lut.sample([1.0, 1.0, 1.0]), [1.0, 1.0, 1.0]);
        let mid = lut.sample([0.5, 0.25, 0.75]);
        assert!((mid[0] - 0.5).abs() < 1e-6);
        assert!((mid[1] - 0.25).abs() < 1e-6);
        assert!((mid[2] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn identity_text_parses_to_same_lut() {
        let lut = CubeLut::identity(17).unwrap();
        let parsed = CubeLut::parse(&lut.to_cube_text()).unwrap();
        assert_eq!(parsed, lut);
    }

    #[test]
    fn intensity_zero_and_one_are_exact() {
        let input = [0.2, 0.4, 0.6];
        let mapped = [0.8, 0.1, 0.3];
        assert_eq!(apply_intensity(input, mapped, 0.0), input);
        assert_eq!(apply_intensity(input, mapped, 1.0), mapped);
    }

    #[test]
    fn unsupported_sizes_and_wrong_color_count_are_rejected() {
        assert!(CubeLut::parse("LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(CubeLut::parse("LUT_3D_SIZE 17\n0 0 0\n").is_err());
    }
}
