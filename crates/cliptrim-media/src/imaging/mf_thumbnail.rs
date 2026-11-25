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
        let activates_slice = std::slice::from_raw_parts(activates, count as usize);
        let mft = activates_slice[0]
            .as_ref()?
            .ActivateObject::<IMFTransform>()
            .ok()?;
        Some((
            mft,
            DecoderGuard {
                activate_ptr: activates,
            },
        ))
    }
}

/// 出力フレーム。サンプル時刻と NV12 バイト列。
struct Nv12Frame {
    data: Vec<u8>,
}

/// 出力を引けるだけ引く。ストリーム変更では出力タイプを再設定する。
unsafe fn drain_output(mft: &IMFTransform, frames: &mut Vec<Nv12Frame>, buffer_size: u32) {
    unsafe {
        loop {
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
            match result {
                Ok(()) => {
                    if let Some(sample) = std::mem::ManuallyDrop::into_inner(output.pSample)
                        && let Ok(buffer) = sample.ConvertToContiguousBuffer()
                    {
                        let mut ptr = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                            let data = std::slice::from_raw_parts(ptr, cur_len as usize).to_vec();
                            let _ = buffer.Unlock();
                            frames.push(Nv12Frame { data });
                        }
                    }
                }
                Err(e) => {
                    // ストリーム変更: 出力タイプを選び直す
                    if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                        if let Ok(out_type) = mft.GetOutputAvailableType(0, 0) {
                            let _ = mft.SetOutputType(0, &out_type, 0);
                        }
                        continue;
                    }
                    break;
                }
            }
        }
    }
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
    let luma = box_downscale(y_plane, width, height, width, out_width, out_height)?;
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
        )?;
        let v = box_downscale(
            &v_plane,
            uv_width,
            uv_height,
            uv_width,
            uv_out_width,
            uv_out_height,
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

            // BT.709 limited range（Kr=0.2126 Kb=0.0722 の正しい係数。
            // フルレンジ用の 1.5748/1.8556 とは違う — 色差も 255/224 で
            // 伸長される）。四捨五入して丸め誤差の偏りを避ける
            let y = (luma - 16.0) * (255.0 / 219.0);
            let r = y + 1.7927 * v + 0.5;
            let g = y - 0.2132 * u - 0.5329 * v + 0.5;
            let b = y + 2.1124 * u + 0.5;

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

    for oy in 0..out_height {
        let sy_start = oy as f64 * y_ratio;
        let sy_end = ((oy + 1) as f64 * y_ratio).min(height as f64);
        let y0 = sy_start.floor() as usize;
        let y1 = (sy_end.ceil() as usize).min(height);
        for ox in 0..out_width {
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
            out[oy * out_width + ox] = value.clamp(0.0, 255.0) as u8;
        }
    }
    Some(out)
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
    if keys.is_empty() {
        return None;
    }
    let snapshot = codec_config::try_read(path)?;
    let video = snapshot.videos.first()?;
    if !video.parsed || !(video.format == "hev1" || video.format == "hvc1") {
        return None;
    }
    let parameter_sets = extract_parameter_sets(&video.config_bytes);
    if parameter_sets.is_empty() {
        return None;
    }

    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
        if MFStartup(MF_VERSION, 0).is_err() {
            return None;
        }
        let (mft, _guard) = activate_decoder()?;

        // 寸法は hvcC の SPS から読む。デコーダは入力タイプのフレームサイズが
        // 無いと出力タイプを確定できない（MF_E_ATTRIBUTENOTFOUND）。
        let (w32, h32) = sps_dimensions(&video.config_bytes)?;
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
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        let width = w32 as u64;
        let height = h32 as u64;
        let nv12_size = (width * height * 3 / 2) as u32;
        let mut frames: Vec<Nv12Frame> = Vec::new();
        let mut file = std::fs::File::open(path).ok()?;
        let mut buffer = Vec::new();

        for &k in &keys {
            if cancel.is_cancelled() {
                return None;
            }
            let entry = track.sample_at(k);
            if entry.size <= 0 {
                return None;
            }
            buffer.resize(entry.size as usize, 0);
            file.seek(SeekFrom::Start(entry.position as u64)).ok()?;
            file.read_exact(&mut buffer).ok()?;
            let mut annex_b = parameter_sets.clone();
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
                        drain_output(&mft, &mut frames, nv12_size);
                    }
                    Err(_) => return None,
                }
            }
            drain_output(&mft, &mut frames, nv12_size);
        }
        let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        for _ in 0..64 {
            let before = frames.len();
            drain_output(&mft, &mut frames, nv12_size);
            if frames.len() == before {
                break;
            }
        }

        if frames.len() != keys.len() {
            // 数が合わないときは対応付けが危険なので ffmpeg 経路へ
            return None;
        }

        let mut results = HashMap::with_capacity(keys.len());
        for (frame, &k) in frames.iter().zip(keys.iter()) {
            let entry = track.sample_at(k);
            let (bgra, w, h) =
                nv12_to_bgra_scaled(&frame.data, width as usize, height as usize, max_width)?;
            results.insert(
                entry.pts,
                ThumbnailResult {
                    bgra_pixels: bgra,
                    width: w,
                    height: h,
                },
            );
        }
        Some(results)
    }
}
