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

    /// CPU tetrahedral sample used by tests and validation. GPU rendering uses
    /// the same red-fastest Texture3D layout and evaluates the same simplex in
    /// the blend shader rather than hardware trilinear interpolation.
    pub fn sample(&self, color: [f32; 3]) -> [f32; 3] {
        let max_index = self.size - 1;
        let mut base = [0usize; 3];
        let mut frac = [0.0f32; 3];
        for axis in 0..3 {
            let scaled = color[axis].clamp(0.0, 1.0) * max_index as f32;
            let lo = scaled.floor().clamp(0.0, (max_index - 1) as f32) as usize;
            base[axis] = lo;
            frac[axis] = scaled - lo as f32;
        }
        let at = |r: usize, g: usize, b: usize, channel: usize| {
            self.colors[(base[0] + r) + self.size * ((base[1] + g) + self.size * (base[2] + b))]
                [channel]
        };
        let mut out = [0.0f32; 3];
        for (channel, output) in out.iter_mut().enumerate() {
            let c000 = at(0, 0, 0, channel);
            let c111 = at(1, 1, 1, channel);
            let [fr, fg, fb] = frac;
            *output = if fr >= fg {
                if fg >= fb {
                    c000 * (1.0 - fr)
                        + at(1, 0, 0, channel) * (fr - fg)
                        + at(1, 1, 0, channel) * (fg - fb)
                        + c111 * fb
                } else if fr >= fb {
                    c000 * (1.0 - fr)
                        + at(1, 0, 0, channel) * (fr - fb)
                        + at(1, 0, 1, channel) * (fb - fg)
                        + c111 * fg
                } else {
                    c000 * (1.0 - fb)
                        + at(0, 0, 1, channel) * (fb - fr)
                        + at(1, 0, 1, channel) * (fr - fg)
                        + c111 * fg
                }
            } else if fb >= fg {
                c000 * (1.0 - fb)
                    + at(0, 0, 1, channel) * (fb - fg)
                    + at(0, 1, 1, channel) * (fg - fr)
                    + c111 * fr
            } else if fr >= fb {
                c000 * (1.0 - fg)
                    + at(0, 1, 0, channel) * (fg - fr)
                    + at(1, 1, 0, channel) * (fr - fb)
                    + c111 * fb
            } else {
                c000 * (1.0 - fg)
                    + at(0, 1, 0, channel) * (fg - fb)
                    + at(0, 1, 1, channel) * (fb - fr)
                    + c111 * fr
            };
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
    fn tetrahedral_sampling_uses_only_the_containing_simplex() {
        let mut colors = vec![[0.0; 3]; 8];
        // r + size * (g + size * b), so this is c001. A point in the
        // x >= y >= z simplex must not be contaminated by that opposite corner;
        // hardware trilinear sampling would give it a positive weight.
        colors[4] = [1.0, 1.0, 1.0];
        let lut = CubeLut { size: 2, colors };
        assert_eq!(lut.sample([0.8, 0.5, 0.2]), [0.0, 0.0, 0.0]);
        // In the z >= y >= x simplex c001 has weight z-y = 0.4.
        let sample = lut.sample([0.2, 0.4, 0.8]);
        assert!((sample[0] - 0.4).abs() < 1e-6, "{sample:?}");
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
