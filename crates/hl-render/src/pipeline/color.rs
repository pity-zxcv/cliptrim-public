use hl_editlist::ColorSpace;

/// Scalar form of the conversion constants uploaded to the compositor shader.
/// All normalized texture/code values use the 8-bit convention `code / 255`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YuvShaderParams {
    /// `(y offset, y scale, chroma center, chroma scale)`.
    pub range: [f32; 4],
    /// `(Cr contribution to R, Cb contribution to G, Cr contribution to G, Cb contribution to B)`.
    pub coefficients: [f32; 4],
    /// Linear-light matrix from the source RGB primaries into BT.709 RGB primaries.
    /// The fourth component of each row is unused except that row 0 carries a
    /// BT.2020-enable flag in `gamut_rows[0][3]`.
    pub gamut_rows: [[f32; 4]; 3],
}

pub fn yuv_shader_params(color_space: ColorSpace) -> YuvShaderParams {
    let limited = matches!(
        color_space,
        ColorSpace::Bt709Limited | ColorSpace::Bt2020Limited
    );
    let range = if limited {
        [16.0 / 255.0, 255.0 / 219.0, 128.0 / 255.0, 255.0 / 224.0]
    } else {
        [0.0, 1.0, 128.0 / 255.0, 1.0]
    };
    let coefficients = match color_space {
        ColorSpace::Bt709Limited | ColorSpace::Bt709Full => [1.5748, 0.1873, 0.4681, 1.8556],
        ColorSpace::Bt2020Limited | ColorSpace::Bt2020Full => [1.4746, 0.16455, 0.57135, 1.8814],
    };
    let gamut_rows = match color_space {
        ColorSpace::Bt709Limited | ColorSpace::Bt709Full => [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        ColorSpace::Bt2020Limited | ColorSpace::Bt2020Full => [
            [1.660_491, -0.587_641_1, -0.072_849_86, 1.0],
            [-0.124_550_48, 1.132_899_9, -0.008_349_423, 0.0],
            [-0.018_150_763, -0.100_578_9, 1.118_729_7, 0.0],
        ],
    };
    YuvShaderParams {
        range,
        coefficients,
        gamut_rows,
    }
}

/// Decode one normalized NV12 sample into nonlinear BT.709 RGB in the same way
/// as the compositor shader. This is used by tests and by CPU-side diagnostics;
/// the production path keeps the same arithmetic in HLSL.
pub fn yuv_to_bt709_rgb(color_space: ColorSpace, y: f32, u: f32, v: f32) -> [f32; 3] {
    let params = yuv_shader_params(color_space);
    let yy = ((y - params.range[0]) * params.range[1]).clamp(0.0, 1.0);
    let cb = (u - params.range[2]) * params.range[3];
    let cr = (v - params.range[2]) * params.range[3];
    let rgb = [
        yy + params.coefficients[0] * cr,
        yy - params.coefficients[1] * cb - params.coefficients[2] * cr,
        yy + params.coefficients[3] * cb,
    ];
    if matches!(
        color_space,
        ColorSpace::Bt709Limited | ColorSpace::Bt709Full
    ) {
        return rgb.map(|c| c.clamp(0.0, 1.0));
    }
    let linear = rgb.map(bt709_inverse_transfer);
    let mut converted = [0.0f32; 3];
    for (row, out) in params.gamut_rows.iter().zip(converted.iter_mut()) {
        *out = row[0] * linear[0] + row[1] * linear[1] + row[2] * linear[2];
    }
    converted.map(|c| bt709_transfer(c.clamp(0.0, 1.0)))
}

/// Encode nonlinear BT.709 RGB as normalized BT.709 limited-range YUV.
pub fn bt709_rgb_to_limited_yuv(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|c| c.clamp(0.0, 1.0));
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let cb = (b - y) / 1.8556;
    let cr = (r - y) / 1.5748;
    [
        (16.0 + 219.0 * y) / 255.0,
        (128.0 + 224.0 * cb) / 255.0,
        (128.0 + 224.0 * cr) / 255.0,
    ]
}

pub fn bt709_transfer(linear: f32) -> f32 {
    if linear <= 0.018 {
        4.5 * linear.max(0.0)
    } else {
        1.099 * linear.powf(0.45) - 0.099
    }
}

pub fn bt709_inverse_transfer(encoded: f32) -> f32 {
    if encoded <= 0.081 {
        (encoded / 4.5).max(0.0)
    } else {
        ((encoded + 0.099) / 1.099).powf(1.0 / 0.45)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 2.0e-4, "{a} != {b}");
    }

    #[test]
    fn bt709_limited_endpoints_decode_to_black_and_white() {
        let black = yuv_to_bt709_rgb(
            ColorSpace::Bt709Limited,
            16.0 / 255.0,
            128.0 / 255.0,
            128.0 / 255.0,
        );
        let white = yuv_to_bt709_rgb(
            ColorSpace::Bt709Limited,
            235.0 / 255.0,
            128.0 / 255.0,
            128.0 / 255.0,
        );
        for c in black {
            close(c, 0.0);
        }
        for c in white {
            close(c, 1.0);
        }
    }

    #[test]
    fn bt709_full_endpoints_decode_to_black_and_white() {
        let black = yuv_to_bt709_rgb(ColorSpace::Bt709Full, 0.0, 128.0 / 255.0, 128.0 / 255.0);
        let white = yuv_to_bt709_rgb(ColorSpace::Bt709Full, 1.0, 128.0 / 255.0, 128.0 / 255.0);
        for c in black {
            close(c, 0.0);
        }
        for c in white {
            close(c, 1.0);
        }
    }

    #[test]
    fn bt2020_neutral_is_unchanged_except_for_range() {
        let limited = yuv_to_bt709_rgb(
            ColorSpace::Bt2020Limited,
            125.5 / 255.0,
            128.0 / 255.0,
            128.0 / 255.0,
        );
        let full = yuv_to_bt709_rgb(ColorSpace::Bt2020Full, 0.5, 128.0 / 255.0, 128.0 / 255.0);
        for c in limited {
            close(c, 0.5);
        }
        for c in full {
            close(c, 0.5);
        }
    }

    #[test]
    fn bt2020_to_bt709_gamut_rows_are_unit_sum() {
        let params = yuv_shader_params(ColorSpace::Bt2020Limited);
        for row in params.gamut_rows {
            close(row[0] + row[1] + row[2], 1.0);
        }
    }

    #[test]
    fn bt709_transfer_roundtrips_midtones() {
        for value in [0.01, 0.018, 0.1, 0.5, 0.9, 1.0] {
            close(bt709_transfer(bt709_inverse_transfer(value)), value);
        }
    }

    #[test]
    fn bt709_output_encoder_uses_limited_range() {
        let black = bt709_rgb_to_limited_yuv([0.0, 0.0, 0.0]);
        let white = bt709_rgb_to_limited_yuv([1.0, 1.0, 1.0]);
        close(black[0] * 255.0, 16.0);
        close(white[0] * 255.0, 235.0);
        close(black[1] * 255.0, 128.0);
        close(white[2] * 255.0, 128.0);
    }
}
