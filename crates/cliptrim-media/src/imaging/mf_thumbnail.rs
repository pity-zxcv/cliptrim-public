//! Media Foundation によるサムネイル復号（N4。ffmpeg + d3d11va 経路の代替）。
//!
//! sample_table でキーフレームを引き、Annex B に変換して HEVC デコーダ MFT に
//! 連続投入する。出力の NV12 をサムネイルサイズへスケールしつつ BGRA に変換する。
//! 前提が合わない入力では None を返し、呼び出し側は ffmpeg 経路へ戻る
//! （docs/implementation-notes.md N4）。

#![cfg(windows)]

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use cliptrim_core::abstractions::ThumbnailResult;

use crate::cancel::CancelToken;
use crate::export::{codec_config, sample_table};

macro_rules! mf_dbg {
    ($($arg:tt)*) => {
        if std::env::var("CLIPTRIM_MF_DEBUG").is_ok() {
            eprintln!($($arg)*);
        }
    };
}

/// 入力タイプに使う HEVC subtype（FourCC "HEVC"）。
fn hevc_guid() -> windows::core::GUID {
    windows::core::GUID::from_u128(0x43564548_0000_0010_8000_00aa00389b71)
}

/// length-prefixed のサンプルを Annex B に変換する。
fn to_annex_b(data: &[u8], length_size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 64);
    let mut offset = 0usize;
    while offset + length_size <= data.len() {
        let mut length = 0usize;
        for i in 0..length_size {
            length = (length << 8) | data[offset + i] as usize;
        }
        offset += length_size;
        if offset + length > data.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[offset..offset + length]);
        offset += length;
    }
    out
}

/// hvcC から VPS/SPS/PPS を Annex B 連結で取り出す。
fn extract_parameter_sets(config: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if config.len() < 23 {
        return out;
    }
    let num_arrays = config[22] as usize;
    let mut offset = 23usize;
    for _ in 0..num_arrays {
        if offset + 3 > config.len() {
            break;
        }
        let nal_count = u16::from_be_bytes([config[offset + 1], config[offset + 2]]) as usize;
        offset += 3;
        for _ in 0..nal_count {
            if offset + 2 > config.len() {
                break;
            }
            let nal_length = u16::from_be_bytes([config[offset], config[offset + 1]]) as usize;
            offset += 2;
            if offset + nal_length > config.len() {
                break;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&config[offset..offset + nal_length]);
            offset += nal_length;
        }
    }
    out
}

/// hvcC から SPS（nal_unit_type 33）を見つけて寸法を読む。
fn sps_dimensions(config: &[u8]) -> Option<(u32, u32)> {
    if config.len() < 23 {
        return None;
    }
    let num_arrays = config[22] as usize;
    let mut offset = 23usize;
    for _ in 0..num_arrays {
        if offset + 3 > config.len() {
            return None;
        }
        let nal_type = config[offset] & 0x3f;
        let nal_count = u16::from_be_bytes([config[offset + 1], config[offset + 2]]) as usize;
        offset += 3;
        for _ in 0..nal_count {
            if offset + 2 > config.len() {
                return None;
            }
            let nal_length = u16::from_be_bytes([config[offset], config[offset + 1]]) as usize;
            offset += 2;
            if offset + nal_length > config.len() {
                return None;
            }
            if nal_type == 33 {
                let sps =
                    shiguredo_mp4::bitstream::h265::parse_sps(&config[offset..offset + nal_length])
                        .ok()?;
                return Some((u32::from(sps.width), u32::from(sps.height)));
            }
            offset += nal_length;
        }
    }
    None
}

struct DecoderGuard {
    activate_ptr: *mut Option<IMFActivate>,
}

impl Drop for DecoderGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.activate_ptr.is_null() {
                CoTaskMemFree(Some(self.activate_ptr as *const _));
            }
        }
    }
}

/// `MFStartup` が成功した時点で作る対応解放ガード。
/// デコーダ MFT の活性化に失敗した経路でも、スコープを抜けるとき必ず
/// `MFShutdown` を呼ぶ（Media Foundation の利用回数を漏らさない）。
struct MfRuntimeGuard;

impl Drop for MfRuntimeGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

/// HEVC デコーダ MFT を活性化する。登録が無ければ None。
unsafe fn activate_decoder() -> Option<(IMFTransform, DecoderGuard)> {
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: hevc_guid(),
        };
        let mut count = 0u32;
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0),
            Some(&input),
            None,
            &mut activates,
            &mut count,
        )
        .ok()?;
        if count == 0 || activates.is_null() {
            if !activates.is_null() {
                CoTaskMemFree(Some(activates as *const _));
            }
            return None;
        }
        // 列の解放は活性化の成否と切り離す。最初の activate が無効・
        // ActivateObject に失敗した早期 return でも CoTaskMemFree を逃がさない。
        let guard = DecoderGuard {
            activate_ptr: activates,
        };
        let activates_slice = std::slice::from_raw_parts(activates, count as usize);
        let mft = activates_slice[0]
            .as_ref()?
            .ActivateObject::<IMFTransform>()
            .ok()?;
        Some((mft, guard))
    }
}

/// 出力フレームの画素フォーマット。8-bit 入力は NV12、10-bit 入力は P010。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameFormat {
    Nv12,
    P010,
}

impl FrameFormat {
    /// 1 フレームのバイト数。
    fn buffer_size(&self, width: u64, height: u64) -> u32 {
        match self {
            // NV12: Y 1 バイト + UV 合わせて 0.5 バイト/画素
            FrameFormat::Nv12 => (width * height * 3 / 2) as u32,
            // P010: 16bit なので NV12 の 2 倍
            FrameFormat::P010 => (width * height * 3) as u32,
        }
    }
}

/// 出力フレーム。フォーマットとバイト列。フォーマットはストリーム変更で
/// 途中に変わりうる（10bit 入力は最初 NV12 に見えて drain 時に P010 へ
/// 切り替わる）のでフレームごとに持つ。
/// 縮小・変換済みの結果だけをためる受け口。原寸のフレームは復号出力から
/// 取り出したそばで変換し、すぐ捨てる（1440p では原寸 1 枚が NV12 で 5.3 MiB、
/// P010 で 10.5 MiB あり、範囲内の全キーをためると数百 MiB〜1 GiB に達した）。
struct FrameSink {
    results: Vec<(i64, ThumbnailResult)>,
    failed: bool,
    width: u64,
    height: u64,
    max_width: i32,
    inner_parallel: bool,
}

impl FrameSink {
    /// 原寸フレーム（NV12 か P010）をその場で縮小・変換して小さい結果だけ残す。
    /// 変換に失敗したら batch 全体を諦める（呼び出し側は ffmpeg 経路へ退避する）。
    fn push(&mut self, data: &[u8], format: FrameFormat, time100ns: i64) {
        if self.failed {
            return;
        }
        // P010（10-bit）は上位バイトが 10bit 値の上位 8bit に相当するので、
        // 丸めつきで 8bit 化すればレイアウトは NV12 と同じ。色行列は
        // HDR 収録の一般系である BT.2020 を使う（BT.709 の 10bit は稀）。
        let (nv12, bt2020) = match format {
            FrameFormat::Nv12 => (std::borrow::Cow::Borrowed(data), false),
            FrameFormat::P010 => match p010_to_nv12(data) {
                Some(v) => (std::borrow::Cow::Owned(v), true),
                None => {
                    self.failed = true;
                    return;
                }
            },
        };
        match nv12_to_bgra_scaled(
            &nv12,
            self.width as usize,
            self.height as usize,
            self.max_width,
            self.inner_parallel,
            bt2020,
        ) {
            Some((bgra, w, h)) => self.results.push((
                time100ns,
                ThumbnailResult {
                    bgra_pixels: bgra,
                    width: w,
                    height: h,
                },
            )),
            None => self.failed = true,
        }
    }
}

/// 出力を引けるだけ引く。ストリーム変更では出力タイプを再設定し、
/// フォーマットを更新する（バッファサイズはフォーマットからその都度計算）。
unsafe fn drain_output(
    mft: &IMFTransform,
    sink: &mut FrameSink,
    format: &mut FrameFormat,
    width: u64,
    height: u64,
) {
    unsafe {
        loop {
            let buffer_size = format.buffer_size(width, height);
            let sample = match MFCreateSample() {
                Ok(s) => s,
                Err(_) => break,
            };
            if let Ok(buf) = MFCreateMemoryBuffer(buffer_size)
                && sample.AddBuffer(&buf).is_err()
            {
                break;
            }
            let mut output = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(Some(sample)),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            let result = mft.ProcessOutput(0, std::slice::from_mut(&mut output), &mut status);
            // 所有権は常にこちらにある: 成功・入力待ち・形式変更・失敗のどの分岐でも
            // 両フィールドを一度だけ回収する。pEvents は使わないが、そのままでは
            // 参照が漏れる（alhazen mf/win/mft.rs と同じ型付け）。
            let sample = std::mem::ManuallyDrop::take(&mut output.pSample);
            drop(std::mem::ManuallyDrop::take(&mut output.pEvents));
            match result {
                Ok(()) => {
                    if let Some(sample) = sample
                        && let Ok(buffer) = sample.ConvertToContiguousBuffer()
                    {
                        // 入力で載せた PTS を MF が引き継ぐ — 復号順ではなく
                        // 時刻でキーと対応付ける（perf#8。疎に投入すると出力順が
                        // 入れ替わり得るため位置での対応付けは危険）。
                        let time100ns = sample.GetSampleTime().unwrap_or(-1);
                        let mut ptr = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                            // コピーせずロックした画素列から直接縮小・変換する。
                            // 原寸の Vec を作らないのでピークメモリは変換中の
                            // 1 枚分だけになる。
                            let data = std::slice::from_raw_parts(ptr, cur_len as usize);
                            sink.push(data, *format, time100ns);
                            let _ = buffer.Unlock();
                        }
                    }
                }
                Err(e) => {
                    // ストリーム変更: 出力タイプを選び直す
                    if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                        if let Ok(out_type) = mft.GetOutputAvailableType(0, 0) {
                            if let Ok(sub) = out_type.GetGUID(&MF_MT_SUBTYPE) {
                                mf_dbg!("mf: stream change -> subtype {sub:?}");
                                *format = if sub == MFVideoFormat_P010 {
                                    FrameFormat::P010
                                } else {
                                    FrameFormat::Nv12
                                };
                            }
                            let _ = mft.SetOutputType(0, &out_type, 0);
                        }
                        continue;
                    }
                    mf_dbg!("mf: ProcessOutput 終了 code={:?}", e.code());
                    break;
                }
            }
        }
    }
}

/// P010（16bit 容器に 10bit が上位詰め）を NV12 レイアウトの 8bit に落とす。
/// インタリーブ構造は同じなので画素ごとの位落としだけでよい。
/// sample8 = (raw + 128) >> 8（raw = value10 << 6 なので (value10+2) >> 2 に相当）。
fn p010_to_nv12(p010: &[u8]) -> Option<Vec<u8>> {
    if !p010.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(p010.len() / 2);
    for pair in p010.as_chunks::<2>().0 {
        let raw = u16::from_le_bytes(*pair) as u32;
        out.push(((raw + 128) >> 8).min(255) as u8);
    }
    Some(out)
}

/// NV12 を BT.709 limited として BGRA に変換しつつスケールする。
/// 出力幅は max_width を超えない範囲で入力幅（ffmpeg の scale=w:h=-2 と同じ）。
///
/// 縮小は面積平均（box filter）。バイリニアの点采样は 1440p→320 のような
/// 大きな縮小率でエイリアシングが出るため、正しい反撃ちとして各出力画素の
/// フットプリントに重なるソース画素を重み付きで積分する。
fn nv12_to_bgra_scaled(
    nv12: &[u8],
    width: usize,
    height: usize,
    max_width: i32,
    inner_parallel: bool,
    bt2020: bool,
) -> Option<(Vec<u8>, i32, i32)> {
    if width == 0 || height == 0 || nv12.len() < width * height * 3 / 2 {
        return None;
    }
    let out_width = if width as i32 > max_width {
        max_width as usize
    } else {
        width
    };
    // h=-2: 縦横比を保ち偶数に丸める
    let mut out_height = (height * out_width / width) & !1;
    if out_width == width {
        out_height = height;
    }
    if out_height == 0 {
        out_height = 2;
    }

    let y_plane = &nv12[..width * height];
    let uv_plane = &nv12[width * height..];
    let uv_width = width / 2;
    let uv_height = height / 2;

    // 輝度を出力解像度に面積平均する
    let luma = box_downscale(
        y_plane,
        width,
        height,
        width,
        out_width,
        out_height,
        inner_parallel,
    )?;
    // 色差は半解像度の平面を、出力の半解像度に面積平均する（U/V インタリーブ）
    let uv_out_width = out_width / 2;
    let uv_out_height = out_height / 2;
    let (chroma_u, chroma_v) = if uv_out_width > 0 && uv_out_height > 0 {
        // U と V を分離して面積平均し直す（インタリーブのままだと重み計算が煩雑）
        let mut u_plane = vec![0u8; uv_width * uv_height];
        let mut v_plane = vec![0u8; uv_width * uv_height];
        for cy in 0..uv_height {
            for cx in 0..uv_width {
                u_plane[cy * uv_width + cx] = uv_plane[cy * width + cx * 2];
                v_plane[cy * uv_width + cx] = uv_plane[cy * width + cx * 2 + 1];
            }
        }
        let u = box_downscale(
            &u_plane,
            uv_width,
            uv_height,
            uv_width,
            uv_out_width,
            uv_out_height,
            inner_parallel,
        )?;
        let v = box_downscale(
            &v_plane,
            uv_width,
            uv_height,
            uv_width,
            uv_out_width,
            uv_out_height,
            inner_parallel,
        )?;
        (u, v)
    } else {
        (Vec::new(), Vec::new())
    };

    let mut out = vec![0u8; out_width * out_height * 4];
    for oy in 0..out_height {
        for ox in 0..out_width {
            let luma = luma[oy * out_width + ox] as f64;
            // 色差は出力の半解像度グリッドから最寄りで取る
            // （面積平均済みで帯域が落ちているので補間の差は見えない）
            let (u, v) = if !chroma_u.is_empty() {
                let cx = (ox / 2).min(uv_out_width - 1);
                let cy = (oy / 2).min(uv_out_height - 1);
                (
                    chroma_u[cy * uv_out_width + cx] as f64 - 128.0,
                    chroma_v[cy * uv_out_width + cx] as f64 - 128.0,
                )
            } else {
                (0.0, 0.0)
            };

            // limited range の係数。BT.709 は Kr=0.2126 Kb=0.0722、
            // BT.2020 は Kr=0.2627 Kb=0.0593（10-bit HDR 入力で使う）。
            // フルレンジ用の 1.5748/1.8556 とは違う — 色差も 255/224 で
            // 伸長される。四捨五入して丸め誤差の偏りを避ける。
            // 注意: HDR の伝達関数（PQ/HLG）のトーンマッピングはしていない。
            // 10-bit HDR は構造的には正しいがやや暗く出る（implementation-notes）。
            let (cr_r, cb_b, cb_g, cr_g) = if bt2020 {
                (1.6785, 2.1418, 0.1874, 0.6504)
            } else {
                (1.7927, 2.1124, 0.2132, 0.5329)
            };
            let y = (luma - 16.0) * (255.0 / 219.0);
            let r = y + cr_r * v + 0.5;
            let g = y - cb_g * u - cr_g * v + 0.5;
            let b = y + cb_b * u + 0.5;

            let base = (oy * out_width + ox) * 4;
            out[base] = b.clamp(0.0, 255.0) as u8;
            out[base + 1] = g.clamp(0.0, 255.0) as u8;
            out[base + 2] = r.clamp(0.0, 255.0) as u8;
            out[base + 3] = 255;
        }
    }
    Some((out, out_width as i32, out_height as i32))
}

/// 1 平面を面積平均で縮小する。各出力画素のフットプリント（src 座標での
/// 矩形）に重なるソース画素を、重なり面積で重み付けして平均する。
/// `stride` はソースの行ピッチ（幅と違う場合に備える）。
fn box_downscale(
    plane: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    out_width: usize,
    out_height: usize,
    parallel: bool,
) -> Option<Vec<u8>> {
    if out_width == 0 || out_height == 0 || width == 0 || height == 0 {
        return None;
    }
    if plane.len() < stride * (height - 1) + width {
        return None;
    }
    let x_ratio = width as f64 / out_width as f64;
    let y_ratio = height as f64 / out_height as f64;
    let mut out = vec![0u8; out_width * out_height];

    // 出力行は互いに素なので、大きな平面では行バンドで並列化する。
    // 1440p 輝度の面積平均は画素あたりの読み出しが支配的で、コア数にほぼ比例して縮む。
    let big_enough = parallel && width * height >= 1_000_000 && out_height >= 16;
    if !big_enough {
        for oy in 0..out_height {
            box_downscale_row(
                plane,
                width,
                height,
                stride,
                out_width,
                x_ratio,
                y_ratio,
                oy,
                &mut out[oy * out_width..(oy + 1) * out_width],
            );
        }
        return Some(out);
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(out_height);
    let band_rows = out_height.div_ceil(workers);
    std::thread::scope(|scope| {
        for (band, chunk) in out.chunks_mut(band_rows * out_width).enumerate() {
            let row_start = band * band_rows;
            scope.spawn(move || {
                for (local_y, row) in chunk.chunks_exact_mut(out_width).enumerate() {
                    box_downscale_row(
                        plane,
                        width,
                        height,
                        stride,
                        out_width,
                        x_ratio,
                        y_ratio,
                        row_start + local_y,
                        row,
                    );
                }
            });
        }
    });
    Some(out)
}

/// 面積平均縮小の 1 行分。出力行は独立なので並列化の単位になる。
#[allow(clippy::too_many_arguments)]
fn box_downscale_row(
    plane: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    out_width: usize,
    x_ratio: f64,
    y_ratio: f64,
    oy: usize,
    row: &mut [u8],
) {
    let sy_start = oy as f64 * y_ratio;
    let sy_end = ((oy + 1) as f64 * y_ratio).min(height as f64);
    let y0 = sy_start.floor() as usize;
    let y1 = (sy_end.ceil() as usize).min(height);
    for (ox, cell) in row.iter_mut().enumerate().take(out_width) {
        let sx_start = ox as f64 * x_ratio;
        let sx_end = ((ox + 1) as f64 * x_ratio).min(width as f64);
        let x0 = sx_start.floor() as usize;
        let x1 = (sx_end.ceil() as usize).min(width);

        let mut acc = 0.0f64;
        let mut weight_sum = 0.0f64;
        for sy in y0..y1 {
            let wy = (sy_end.min(sy as f64 + 1.0) - sy_start.max(sy as f64)).max(0.0);
            if wy <= 0.0 {
                continue;
            }
            for sx in x0..x1 {
                let wx = (sx_end.min(sx as f64 + 1.0) - sx_start.max(sx as f64)).max(0.0);
                if wx <= 0.0 {
                    continue;
                }
                let w = wx * wy;
                acc += plane[sy * stride + sx] as f64 * w;
                weight_sum += w;
            }
        }
        let value = if weight_sum > 0.0 {
            acc / weight_sum + 0.5
        } else {
            0.0
        };
        *cell = value.clamp(0.0, 255.0) as u8;
    }
}

/// 範囲内のキーフレームを MF で復号し、PTS ごとの BGRA サムネイルを返す。
/// 前提が合わなければ None（呼び出し側は ffmpeg 経路へ）。
/// `start_seconds` / `span_seconds` は source の時間軸。
pub fn decode_keyframes_native(
    path: &str,
    max_width: i32,
    start_seconds: f64,
    span_seconds: f64,
    cancel: &CancelToken,
) -> Option<HashMap<i64, ThumbnailResult>> {
    let table = sample_table::try_read(path)?;
    let binding = table.video_tracks();
    let track = binding.first()?.clone();
    let timescale = track.time_scale as f64;
    if timescale <= 0.0 {
        return None;
    }
    let end_seconds = start_seconds + span_seconds;
    let keys: Vec<usize> = (0..track.sample_count())
        .filter(|&i| {
            let s = track.sample_at(i);
            if !s.is_key {
                return false;
            }
            let seconds = s.pts as f64 / timescale;
            seconds >= start_seconds - 0.001 && seconds < end_seconds
        })
        .collect();
    decode_selected_keys(path, &track, keys, max_width, cancel)
}

/// 疎な要求のキー集合だけを復号する（監査 perf#8）。`targets_seconds` の各々に
/// 最も近いキーフレームだけを選び、要求の間にあるキーは読まない。
/// 前提が合わない入力では None（呼び出し側は ffmpeg 経路へ戻る）。
pub fn decode_sparse_keys_native(
    path: &str,
    max_width: i32,
    targets_seconds: &[f64],
    cancel: &CancelToken,
) -> Option<HashMap<i64, ThumbnailResult>> {
    if targets_seconds.is_empty() {
        return None;
    }
    let table = sample_table::try_read(path)?;
    let binding = table.video_tracks();
    let track = binding.first()?.clone();
    let timescale = track.time_scale as f64;
    if timescale <= 0.0 {
        return None;
    }
    // キーフレームの pts 一覧を一度だけ舐める。
    let mut key_pts: Vec<(usize, i64)> = Vec::new();
    for i in 0..track.sample_count() {
        let s = track.sample_at(i);
        if s.is_key {
            key_pts.push((i, s.pts));
        }
    }
    decode_selected_keys(
        path,
        &track,
        select_sparse_keys(&key_pts, targets_seconds, timescale),
        max_width,
        cancel,
    )
}

/// 疎な要求のキー選択（監査 perf#8）。各要求時刻に最も近いキーフレームを
/// 1 つずつ選び、重複を外して昇順で返す。要求の間にあるキーは含まない。
fn select_sparse_keys(
    key_pts: &[(usize, i64)],
    targets_seconds: &[f64],
    timescale: f64,
) -> Vec<usize> {
    let mut picked: Vec<usize> = Vec::new();
    for &t in targets_seconds {
        let target = t * timescale;
        let Some(&(index, _)) = key_pts.iter().min_by(|&&(_, a), &&(_, b)| {
            (a as f64 - target)
                .abs()
                .total_cmp(&(b as f64 - target).abs())
        }) else {
            continue;
        };
        if !picked.contains(&index) {
            picked.push(index);
        }
    }
    picked.sort_unstable();
    picked
}

/// 選択済みのキー集合を復号する共通部品。キーはサンプル索引の昇順を期待する。
fn decode_selected_keys(
    path: &str,
    track: &std::sync::Arc<sample_table::Mp4SampleTrack>,
    keys: Vec<usize>,
    max_width: i32,
    cancel: &CancelToken,
) -> Option<HashMap<i64, ThumbnailResult>> {
    if keys.is_empty() {
        return None;
    }
    let snapshot = codec_config::try_read(path)?;
    let video = snapshot.videos.first()?;
    if !video.parsed || !(video.format == "hev1" || video.format == "hvc1") {
        mf_dbg!("mf: codec_config 不合 format={}", video.format);
        return None;
    }
    let parameter_sets = extract_parameter_sets(&video.config_bytes);
    if parameter_sets.is_empty() {
        return None;
    }
    let (w32, h32) = sps_dimensions(&video.config_bytes)?;

    // 複数デコーダによるキーフレーム分散は実測で無効と判明した（2026-11-25）:
    // MF の復号は GPU/デコーダエンジン律速で、4 キーのワーカー 8 並列が各々
    // 直列 30 キーと同じ時間かかった（エンジンが共有されインスタンス間で
    // 直列化する）。単一デコーダで直列に復号し、変換だけ並列化する。
    let results = decode_keys_worker(
        path,
        track,
        &parameter_sets,
        w32,
        h32,
        &keys,
        max_width,
        true,
        cancel,
    )?;
    Some(results.into_iter().collect())
}

/// 1 ワーカー分のキーフレーム列を復号・変換する。ワーカーごとに独立した
/// デコーダ MFT を立てる（キーフレームは IDR で独立なので正しい）。
/// `inner_parallel` は単一ワーカーのときだけ true（変換のフレーム内並列化を使う）。
#[allow(clippy::too_many_arguments)]
fn decode_keys_worker(
    path: &str,
    track: &std::sync::Arc<sample_table::Mp4SampleTrack>,
    parameter_sets: &[u8],
    w32: u32,
    h32: u32,
    keys: &[usize],
    max_width: i32,
    inner_parallel: bool,
    cancel: &CancelToken,
) -> Option<Vec<(i64, ThumbnailResult)>> {
    let timescale = track.time_scale as f64;
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
        if MFStartup(MF_VERSION, 0).is_err() {
            return None;
        }
        let _mf_runtime = MfRuntimeGuard;
        let width = w32 as u64;
        let height = h32 as u64;
        let decode_started = std::time::Instant::now();
        let mut sink = FrameSink {
            results: Vec::new(),
            failed: false,
            width,
            height,
            max_width,
            inner_parallel,
        };
        let mut file = std::fs::File::open(path).ok()?;
        let mut buffer = Vec::new();

        for &k in keys {
            if cancel.is_cancelled() {
                return None;
            }
            // キーごとに独立したデコーダーを立てる（perf#8）。疎な投入では 1 つの
            // デコーダーへの連続投入が出力の順序と時刻を混線させることを実測で
            // 確認した。キーフレームは IDR で独立なので分けても結果は同じ。
            let (mft, _guard) = activate_decoder()?;

            let input_type = MFCreateMediaType().ok()?;
            input_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .ok()?;
            input_type.SetGUID(&MF_MT_SUBTYPE, &hevc_guid()).ok()?;
            input_type
                .SetUINT64(&MF_MT_FRAME_SIZE, ((w32 as u64) << 32) | h32 as u64)
                .ok()?;
            mft.SetInputType(0, &input_type, 0).ok()?;
            let out_type = mft.GetOutputAvailableType(0, 0).ok()?;
            mft.SetOutputType(0, &out_type, 0).ok()?;
            // 出力フォーマットを subtype で判別する。NV12（8bit）と P010（10bit）
            // 以外が来たら前提外なので ffmpeg 経路へ戻す。なお初回は入力処理前の
            // 既定が返るだけで、10bit 入力は drain 時のストリーム変更で P010 に
            // 切り替わる（drain_output が追跡する）
            let subtype = out_type.GetGUID(&MF_MT_SUBTYPE).ok()?;
            let mut format = if subtype == MFVideoFormat_NV12 {
                FrameFormat::Nv12
            } else if subtype == MFVideoFormat_P010 {
                FrameFormat::P010
            } else {
                mf_dbg!("mf: 未対応の subtype");
                return None;
            };
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            let entry = track.sample_at(k);
            if entry.size <= 0 {
                return None;
            }
            buffer.resize(entry.size as usize, 0);
            file.seek(SeekFrom::Start(entry.position as u64)).ok()?;
            file.read_exact(&mut buffer).ok()?;
            let mut annex_b = parameter_sets.to_vec();
            annex_b.extend_from_slice(&to_annex_b(&buffer, 4));

            let mb = MFCreateMemoryBuffer(annex_b.len() as u32).ok()?;
            let mut ptr = std::ptr::null_mut();
            let mut max_len = 0u32;
            if mb.Lock(&mut ptr, Some(&mut max_len), None).is_err() {
                return None;
            }
            std::ptr::copy_nonoverlapping(annex_b.as_ptr(), ptr, annex_b.len());
            if mb.Unlock().is_err() {
                return None;
            }
            if mb.SetCurrentLength(annex_b.len() as u32).is_err() {
                return None;
            }
            let sample = MFCreateSample().ok()?;
            if sample.AddBuffer(&mb).is_err() {
                return None;
            }
            // PTS をサンプル時刻に載せて出力と対応付ける（100ns 単位）。
            let time100ns = (entry.pts as f64 / timescale * 10_000_000.0) as i64;
            let _ = sample.SetSampleTime(time100ns);

            loop {
                match mft.ProcessInput(0, &sample, 0) {
                    Ok(()) => break,
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        drain_output(&mft, &mut sink, &mut format, width, height);
                    }
                    Err(e) => {
                        mf_dbg!("mf: ProcessInput 失敗 key={k} code={:?}", e.code());
                        return None;
                    }
                }
            }
            drain_output(&mft, &mut sink, &mut format, width, height);
            let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            for _ in 0..64 {
                let before = sink.results.len();
                drain_output(&mft, &mut sink, &mut format, width, height);
                if sink.results.len() == before {
                    break;
                }
            }
        }

        if sink.failed {
            mf_dbg!("mf: フレームの変換に失敗");
            return None;
        }
        if sink.results.len() != keys.len() {
            // 数が合わないときは対応付けが危険なので ffmpeg 経路へ
            mf_dbg!(
                "mf: フレーム数不一致 {} vs keys {}",
                sink.results.len(),
                keys.len()
            );
            return None;
        }
        if std::env::var("CLIPTRIM_MF_DEBUG").is_ok() {
            eprintln!(
                "mf: worker keys={} decode-phase {:?}",
                keys.len(),
                decode_started.elapsed()
            );
        }

        // 変換は drain のたびに済ませてある。ここでは出力の時刻とキーの
        // 対応付け（pts）だけ行う。時刻は入力時と同じ式で引き直し、一致しない
        // 出力が 1 つでもあれば対応付けを諦めて ffmpeg 経路へ戻す。
        let mut by_time: HashMap<i64, ThumbnailResult> = sink.results.into_iter().collect();
        let mut results = Vec::with_capacity(keys.len());
        for &k in keys {
            let entry = track.sample_at(k);
            let time100ns = (entry.pts as f64 / timescale * 10_000_000.0) as i64;
            let Some(thumb) = by_time.remove(&time100ns) else {
                mf_dbg!(
                    "mf: 出力の時刻がキーと不一致 time={time100ns} outputs={:?}",
                    by_time.keys().collect::<Vec<_>>()
                );
                return None;
            };
            results.push((entry.pts, thumb));
        }
        Some(results)
    }
}

#[cfg(test)]
mod tests {
    use super::select_sparse_keys;

    // 監査 perf#8: 疎な要求には最も近いキーだけが選ばれ、間のキーは含まれない。
    #[test]
    fn sparse_selection_picks_only_nearest_keys() {
        // 0.5 秒ごとのキー（timescale 1000 → 500 刻み）が 20 個ある入力。
        let key_pts: Vec<(usize, i64)> = (0..20).map(|i| (i * 7, i as i64 * 500)).collect();
        let picked = select_sparse_keys(&key_pts, &[1.0, 5.0, 9.0], 1000.0);
        // 1.0s→idx2(pts1000)、5.0s→idx10、9.0s→idx18。サンプル索引は 7 倍。
        assert_eq!(picked, vec![14, 70, 126]);
    }

    #[test]
    fn sparse_selection_dedups_and_sorts() {
        let key_pts: Vec<(usize, i64)> = (0..10).map(|i| (i, i as i64 * 500)).collect();
        // 逆順の要求・同じキーに寄る要求が混ざっても昇順で一意。
        let picked = select_sparse_keys(&key_pts, &[4.9, 1.1, 1.0, 0.9], 1000.0);
        assert_eq!(picked, vec![2, 10 - 1]);
    }

    #[test]
    fn sparse_selection_empty_when_no_keys() {
        assert!(select_sparse_keys(&[], &[1.0], 1000.0).is_empty());
    }
}
