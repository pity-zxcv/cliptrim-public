use hl_editlist::{ColorSpace, OutputTransfer};

pub use crate::input::InputColorimetry;

/// Scalar form of the conversion constants uploaded to the compositor shader.
/// Range values are normalized texture/code values, so P010 uses exact
/// MSB-aligned 10-bit code points rather than the 8-bit NV12 constants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YuvShaderParams {
    /// `(y offset, y scale, chroma center, chroma scale)`.
    pub range: [f32; 4],
    /// `(Cr contribution to R, Cb contribution to G, Cr contribution to G, Cb contribution to B)`.
    pub coefficients: [f32; 4],
    /// Linear-light matrix from the source RGB primaries into the output RGB primaries.
    pub gamut_rows: [[f32; 4]; 3],
    /// 0 = BT.709 SDR, 1 = PQ, 2 = HLG.
    pub input_transfer: f32,
    /// 0 = BT.709 SDR, 1 = PQ, 2 = HLG.
    pub output_transfer: f32,
    /// When zero the shader can pass the encoded transfer domain through unchanged.
    pub conversion_active: f32,
}

pub fn transfer_number(transfer: OutputTransfer) -> f32 {
    match transfer {
        OutputTransfer::Sdr => 0.0,
        OutputTransfer::Pq => 1.0,
        OutputTransfer::Hlg => 2.0,
    }
}

pub fn output_uses_bt2020(transfer: OutputTransfer) -> bool {
    matches!(transfer, OutputTransfer::Pq | OutputTransfer::Hlg)
}

pub fn input_yuv_shader_params(
    input: InputColorimetry,
    output_transfer: OutputTransfer,
) -> YuvShaderParams {
    let limited = matches!(
        input.space,
        ColorSpace::Bt709Limited | ColorSpace::Bt2020Limited
    );
    let range = yuv_range(input.bit_depth, limited);
    let coefficients = match input.space {
        ColorSpace::Bt709Limited | ColorSpace::Bt709Full => [1.5748, 0.1873, 0.4681, 1.8556],
        ColorSpace::Bt2020Limited | ColorSpace::Bt2020Full => [1.4746, 0.16455, 0.57135, 1.8814],
    };
    let gamut_rows = primaries_conversion_rows(input.space, output_transfer);
    let matrix_active = gamut_rows != IDENTITY_ROWS;
    let conversion_active = matrix_active || input.transfer != output_transfer;
    YuvShaderParams {
        range,
        coefficients,
        gamut_rows,
        input_transfer: transfer_number(input.transfer),
        output_transfer: transfer_number(output_transfer),
        conversion_active: if conversion_active { 1.0 } else { 0.0 },
    }
}

/// Back-compatible SDR BT.709-output parameter helper used by older tests and
/// diagnostic code.
pub fn yuv_shader_params(color_space: ColorSpace) -> YuvShaderParams {
    input_yuv_shader_params(InputColorimetry::sdr(color_space), OutputTransfer::Sdr)
}

/// Normalized quantization range for NV12 (`bit_depth=8`) or MSB-aligned P010
/// (`bit_depth=10`). The returned scale maps limited-range code values into
/// the 0..1 luma and ±0.5 chroma units used by the matrix coefficients.
pub fn yuv_range(bit_depth: u8, limited: bool) -> [f32; 4] {
    if !limited {
        let center = if bit_depth > 8 {
            32_768.0 / 65_535.0
        } else {
            128.0 / 255.0
        };
        return [0.0, 1.0, center, 1.0];
    }
    if bit_depth > 8 {
        // P010 stores the 10-bit code in the top bits of a 16-bit UNORM sample.
        // 色差の全幅は 896（64..=960、中心 512、±0.5 単位で ±448）。
        // 448 で割ると外部素材の色差が倍に見えてしまう（監査 hl#17）。
        [
            (64.0 * 64.0) / 65_535.0,
            65_535.0 / ((940.0 - 64.0) * 64.0),
            (512.0 * 64.0) / 65_535.0,
            65_535.0 / (896.0 * 64.0),
        ]
    } else {
        [16.0 / 255.0, 255.0 / 219.0, 128.0 / 255.0, 255.0 / 224.0]
    }
}

const IDENTITY_ROWS: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

const BT2020_TO_BT709_ROWS: [[f32; 4]; 3] = [
    [1.660_491, -0.587_641_1, -0.072_849_86, 0.0],
    [-0.124_550_48, 1.132_899_9, -0.008_349_423, 0.0],
    [-0.018_150_763, -0.100_578_9, 1.118_729_7, 0.0],
];

const BT709_TO_BT2020_ROWS: [[f32; 4]; 3] = [
    [0.627_403_9, 0.329_283_02, 0.043_313_06, 0.0],
    [0.069_097_29, 0.919_540_4, 0.011_362_32, 0.0],
    [0.016_391_44, 0.088_013_31, 0.895_595_2, 0.0],
];

fn primaries_conversion_rows(
    input_space: ColorSpace,
    output_transfer: OutputTransfer,
) -> [[f32; 4]; 3] {
    let input_bt2020 = matches!(
        input_space,
        ColorSpace::Bt2020Limited | ColorSpace::Bt2020Full
    );
    match (input_bt2020, output_uses_bt2020(output_transfer)) {
        (true, false) => BT2020_TO_BT709_ROWS,
        (false, true) => BT709_TO_BT2020_ROWS,
        _ => IDENTITY_ROWS,
    }
}

/// Decode one normalized NV12/P010 sample into the output transfer/primaries in
/// the same way as the compositor shader. This is used by tests and by CPU-side
/// diagnostics; the production path keeps the same arithmetic in HLSL.
pub fn yuv_to_output_rgb(
    input: InputColorimetry,
    output_transfer: OutputTransfer,
    y: f32,
    u: f32,
    v: f32,
) -> [f32; 3] {
    let params = input_yuv_shader_params(input, output_transfer);
    let yy = ((y - params.range[0]) * params.range[1]).clamp(0.0, 1.0);
    let cb = (u - params.range[2]) * params.range[3];
    let cr = (v - params.range[2]) * params.range[3];
    let rgb = [
        yy + params.coefficients[0] * cr,
        yy - params.coefficients[1] * cb - params.coefficients[2] * cr,
        yy + params.coefficients[3] * cb,
    ]
    .map(|c| c.clamp(0.0, 1.0));
    if params.conversion_active == 0.0 {
        return rgb;
    }
    let linear = rgb.map(|c| inverse_transfer_reference(c, input.transfer));
    let mut converted = [0.0f32; 3];
    for (row, out) in params.gamut_rows.iter().zip(converted.iter_mut()) {
        *out = row[0] * linear[0] + row[1] * linear[1] + row[2] * linear[2];
    }
    if output_transfer == OutputTransfer::Sdr {
        // The intentionally minimal HDR-to-SDR tone map: reproduce reference
        // white and clip highlight linear values above it. Render reports an
        // explicit warning whenever this path is used with PQ/HLG input.
        converted = converted.map(|c| c.min(1.0));
    }
    converted.map(|c| transfer_reference(c.max(0.0), output_transfer).clamp(0.0, 1.0))
}

/// Decode one normalized NV12 sample into nonlinear BT.709 RGB. This preserves
/// the original CPU-side diagnostic API for the SDR pipeline.
pub fn yuv_to_bt709_rgb(color_space: ColorSpace, y: f32, u: f32, v: f32) -> [f32; 3] {
    yuv_to_output_rgb(
        InputColorimetry::sdr(color_space),
        OutputTransfer::Sdr,
        y,
        u,
        v,
    )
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

/// RGB -> YUV coefficients and quantization constants for the output signal.
/// `(y offset code, y code scale, chroma center code, chroma code scale)` are
/// integer-code units (8-bit or 10-bit), while `coefficients` are
/// `(Yr, Yg, Yb, Cb divisor, Cr divisor)`.
pub fn output_yuv_encode_params(bit_depth: u8, transfer: OutputTransfer) -> ([f32; 4], [f32; 5]) {
    let range = if bit_depth > 8 {
        // 色差は ±0.5 単位を全幅 896（±448、64..=960）へ写す。
        // 448 だと出力が 288..=736 に縮む（監査 hl#17）。
        [64.0, 876.0, 512.0, 896.0]
    } else {
        [16.0, 219.0, 128.0, 224.0]
    };
    let coefficients = if output_uses_bt2020(transfer) {
        [0.2627, 0.6780, 0.0593, 1.8814, 1.4746]
    } else {
        [0.2126, 0.7152, 0.0722, 1.8556, 1.5748]
    };
    (range, coefficients)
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

/// Inverse transfer into reference-white-relative linear light. PQ 1.0 is
/// 10,000 cd/m² and 1.0 in this representation is 100 cd/m². HLG 1.0 is the
/// nominal signal peak; 1.0 here is the conventional 75% reference white.
pub fn inverse_transfer_reference(encoded: f32, transfer: OutputTransfer) -> f32 {
    match transfer {
        OutputTransfer::Sdr => bt709_inverse_transfer(encoded),
        OutputTransfer::Pq => pq_inverse_transfer(encoded) * 100.0,
        OutputTransfer::Hlg => hlg_inverse_transfer(encoded) / HLG_REFERENCE_WHITE_LINEAR,
    }
}

/// Encode reference-white-relative linear light into the output transfer.
pub fn transfer_reference(linear: f32, transfer: OutputTransfer) -> f32 {
    match transfer {
        OutputTransfer::Sdr => bt709_transfer(linear),
        OutputTransfer::Pq => pq_transfer(linear / 100.0),
        OutputTransfer::Hlg => hlg_transfer(linear * HLG_REFERENCE_WHITE_LINEAR),
    }
}

pub fn pq_transfer(linear: f32) -> f32 {
    let linear = linear.max(0.0);
    let y = linear.powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

pub fn pq_inverse_transfer(encoded: f32) -> f32 {
    let encoded = encoded.max(0.0);
    let x = encoded.powf(1.0 / PQ_M2);
    ((x - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * x)).powf(1.0 / PQ_M1)
}

const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;

// HLG reference white is conventionally placed at signal 0.75. Its inverse
// scene-linear value is approximately 0.265.
pub const HLG_REFERENCE_WHITE_LINEAR: f32 = 0.265;
const HLG_A: f32 = 0.178_832_77;
const HLG_B: f32 = 1.0 - 4.0 * HLG_A;
const HLG_C: f32 = 0.559_910_7;

pub fn hlg_transfer(linear: f32) -> f32 {
    let linear = linear.max(0.0);
    if linear <= 1.0 / 12.0 {
        (3.0 * linear).sqrt()
    } else {
        HLG_A * (12.0 * linear - HLG_B).ln() + HLG_C
    }
}

pub fn hlg_inverse_transfer(encoded: f32) -> f32 {
    let encoded = encoded.max(0.0);
    if encoded <= 0.5 {
        encoded * encoded / 3.0
    } else {
        (((encoded - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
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
    fn p010_decode_maps_full_chroma_swing_to_half_units() {
        // 設計: 10bit 限定レンジの色差は中心 512・範囲 64..=960（±448 が ±0.5 単位）。
        // 16bit MSB 正規化ではコード c は c*64/65535 に来る（監査 hl#17）。
        let range = yuv_range(10, true);
        let decode = |code10: f32| {
            let sample = code10 * 64.0 / 65_535.0;
            (sample - range[2]) * range[3]
        };
        close(decode(512.0), 0.0);
        close(decode(960.0), 0.5);
        close(decode(64.0), -0.5);
    }

    #[test]
    fn p010_encode_places_reference_chroma_at_design_codes() {
        // BT.709 の正規化除数で ±0.5 単位にした色差が、全幅 896 でコードに写ること:
        // 無彩色は 512、純粋な青の Cb・赤の Cr はフルスイングの端 960/64 に達する。
        let (range, coefficients) = output_yuv_encode_params(10, OutputTransfer::Sdr);
        let encode = |rgb: [f32; 3], chroma_blue: bool| {
            let y = rgb[0] * coefficients[0] + rgb[1] * coefficients[1] + rgb[2] * coefficients[2];
            if chroma_blue {
                range[2] + range[3] * ((rgb[2] - y) / coefficients[3])
            } else {
                range[2] + range[3] * ((rgb[0] - y) / coefficients[4])
            }
        };
        for rgb in [[0.5, 0.5, 0.5], [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]] {
            close(encode(rgb, true), 512.0);
            close(encode(rgb, false), 512.0);
        }
        close(encode([0.0, 0.0, 1.0], true), 960.0);
        close(encode([1.0, 0.0, 0.0], false), 960.0);
        // 反対側の端: 青の Cr / 赤の Cb は負のフルスイングにはならないが中央から離れる。
        assert!(encode([0.0, 0.0, 1.0], false) < 512.0);
        assert!(encode([1.0, 0.0, 0.0], true) < 512.0);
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
    fn p010_limited_endpoints_decode_to_black_and_white() {
        let input = InputColorimetry {
            space: ColorSpace::Bt709Limited,
            transfer: OutputTransfer::Sdr,
            bit_depth: 10,
        };
        let black = yuv_to_output_rgb(
            input,
            OutputTransfer::Sdr,
            (64.0 * 64.0) / 65_535.0,
            (512.0 * 64.0) / 65_535.0,
            (512.0 * 64.0) / 65_535.0,
        );
        let white = yuv_to_output_rgb(
            input,
            OutputTransfer::Sdr,
            (940.0 * 64.0) / 65_535.0,
            (512.0 * 64.0) / 65_535.0,
            (512.0 * 64.0) / 65_535.0,
        );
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
        for row in BT2020_TO_BT709_ROWS {
            close(row[0] + row[1] + row[2], 1.0);
        }
        for row in BT709_TO_BT2020_ROWS {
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
    fn hdr_transfers_roundtrip_reference_white_and_highlights() {
        for value in [0.01, 0.1, 1.0, 4.0, 100.0] {
            close(
                inverse_transfer_reference(
                    transfer_reference(value, OutputTransfer::Pq),
                    OutputTransfer::Pq,
                ),
                value,
            );
            close(
                inverse_transfer_reference(
                    transfer_reference(value, OutputTransfer::Hlg),
                    OutputTransfer::Hlg,
                ),
                value,
            );
        }
    }

    #[test]
    fn pq_hdr_to_sdr_clips_above_reference_white() {
        let input = InputColorimetry {
            space: ColorSpace::Bt2020Limited,
            transfer: OutputTransfer::Pq,
            bit_depth: 10,
        };
        // Neutral white at PQ signal 1.0 becomes reference-white-relative
        // linear 100 and must clip to SDR white. Neutral chroma keeps RGB equal.
        let rgb = yuv_to_output_rgb(
            input,
            OutputTransfer::Sdr,
            (940.0 * 64.0) / 65_535.0,
            (512.0 * 64.0) / 65_535.0,
            (512.0 * 64.0) / 65_535.0,
        );
        for c in rgb {
            close(c, 1.0);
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
