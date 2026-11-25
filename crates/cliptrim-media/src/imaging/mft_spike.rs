//! HEVC デコーダ MFT にキーフレームだけを連続投入するスパイク（N4 決定性実験）。
//! sample_table でキーフレームを引き、length-prefixed を Annex B に変換して
//! 投入。復号スループットが ffmpeg + d3d11va 級かを測る。

#![cfg(all(test, windows))]

use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use crate::export::sample_table;

/// length-prefixed のサンプルを Annex B に変換する（4 バイト長を 00 00 00 01 に）。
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

#[test]
fn measure_mft_keyframe_throughput() {
    if std::env::var("CLIPTRIM_MEDIA_TESTS").is_err() {
        return;
    }
    let source = std::env::var("CLIPTRIM_REAL_SOURCE")
        .unwrap_or_else(|_| "D:/obs/Replay 2026-11-07 15-13-25.mp4".to_string());
    if !std::path::Path::new(&source).is_file() {
        return;
    }
    let table = sample_table::try_read(&source).expect("table");
    let binding = table.video_tracks();
    let track = binding[0].clone();
    let keys: Vec<usize> = (0..track.sample_count())
        .filter(|&i| track.sample_at(i).is_key)
        .take(30)
        .collect();
    let snapshot = crate::export::codec_config::try_read(&source).expect("config");
    let parameter_sets = extract_parameter_sets(&snapshot.videos[0].config_bytes);
    eprintln!("パラメータセット: {} bytes", parameter_sets.len());

    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
        MFStartup(MF_VERSION, 0).expect("MFStartup");

        // デコーダを列挙して活性化
        let hevc = windows::core::GUID::from_u128(0x43564548_0000_0010_8000_00aa00389b71);
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: hevc,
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
        .expect("enum");
        assert!(count > 0, "HEVC デコーダが無い");
        let activates = std::slice::from_raw_parts(activates, count as usize);
        let mft = activates[0]
            .as_ref()
            .expect("activate")
            .ActivateObject::<IMFTransform>()
            .expect("activate object");
        eprintln!("デコーダ活性化 ok（{count} 個中 0 番）");
        let activate_ptr = activates.as_ptr() as *mut Option<IMFActivate>;

        // 入力タイプ: video/HEVC + フレームサイズ
        let input_type = MFCreateMediaType().expect("in type");
        input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).expect("maj");
        input_type.SetGUID(&MF_MT_SUBTYPE, &hevc).expect("sub");
        input_type
            .SetUINT64(&MF_MT_FRAME_SIZE, (2560u64 << 32) | 1440u64)
            .expect("size");
        if let Err(e) = mft.SetInputType(0, &input_type, 0) {
            eprintln!("SetInputType 失敗: {e}");
            CoTaskMemFree(Some(activate_ptr as *const _));
            return;
        }
        // 出力タイプ: 利用可能なものの 0 番（通常 NV12）
        match mft.GetOutputAvailableType(0, 0) {
            Ok(out_type) => {
                let sub = out_type.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
                eprintln!("出力タイプ: {sub:?}");
                if let Err(e) = mft.SetOutputType(0, &out_type, 0) {
                    eprintln!("SetOutputType 失敗: {e}");
                    CoTaskMemFree(Some(activate_ptr as *const _));
                    return;
                }
            }
            Err(e) => {
                eprintln!("出力タイプ無し: {e}");
                CoTaskMemFree(Some(activate_ptr as *const _));
                return;
            }
        }
        match mft.GetOutputStreamInfo(0) {
            Ok(info) => eprintln!(
                "出力ストリーム情報: flags={:#x} size={} align={}",
                info.dwFlags, info.cbSize, info.cbAlignment
            ),
            Err(e) => eprintln!("GetOutputStreamInfo: {e}"),
        }
        let mut in_info: MFT_INPUT_STREAM_INFO = std::mem::zeroed();
        if mft.GetInputStreamInfo(0, &mut in_info).is_ok() {
            eprintln!(
                "入力ストリーム情報: flags={:#x} lookahead={} size={}",
                in_info.dwFlags, in_info.hnsMaxLatency, in_info.cbSize
            );
        }
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        // キーフレームを連続投入
        let mut file = std::fs::File::open(&source).unwrap();
        let mut buffer = Vec::new();
        let mut decoded = 0u64;
        let started = Instant::now();
        for &k in &keys {
            let entry = track.sample_at(k);
            buffer.resize(entry.size as usize, 0);
            file.seek(SeekFrom::Start(entry.position as u64)).unwrap();
            file.read_exact(&mut buffer).unwrap();
            let mut annex_b = parameter_sets.clone();
            annex_b.extend_from_slice(&to_annex_b(&buffer, 4));

            // サンプルを作って投入
            let mb = MFCreateMemoryBuffer(annex_b.len() as u32).expect("membuf");
            let mut ptr = std::ptr::null_mut();
            let mut max_len = 0u32;
            mb.Lock(&mut ptr, Some(&mut max_len), None).expect("lock");
            std::ptr::copy_nonoverlapping(annex_b.as_ptr(), ptr, annex_b.len());
            mb.Unlock().expect("unlock");
            mb.SetCurrentLength(annex_b.len() as u32).expect("set len");
            let sample = MFCreateSample().expect("sample");
            sample.AddBuffer(&mb).expect("add buffer");

            // 投入（詰まったら出力を引く）
            loop {
                match mft.ProcessInput(0, &sample, 0) {
                    Ok(()) => break,
                    Err(e) if e.code() == windows::Win32::Media::MediaFoundation::MF_E_NOTACCEPTING => {
                        decoded += drain_output(&mft);
                    }
                    Err(e) => {
                        eprintln!("ProcessInput 失敗: {e}");
                        break;
                    }
                }
            }
            decoded += drain_output(&mft);
        }
        // drain
        let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        for _ in 0..30 {
            let n = drain_output(&mft);
            decoded += n;
            if n == 0 {
                break;
            }
        }
        let elapsed = started.elapsed();
        eprintln!(
            "{} キーフレーム投入: {:?}（1枚 {:.2}ms）、出力 {} フレーム → 7200枚見積 {:.1}s",
            keys.len(),
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / keys.len() as f64,
            decoded,
            elapsed.as_secs_f64() / keys.len() as f64 * 7200.0
        );
        CoTaskMemFree(Some(activate_ptr as *const _));
        let _ = MFShutdown();
    }
}

/// 出力を引けるだけ引く。出力フレーム数を返す。
/// このデコーダは出力バッファを自分で用意しない（PROVIDES_SAMPLES 無し）ので、
/// NV12 サイズのバッファをこちらで確保して渡す。
unsafe fn drain_output(mft: &IMFTransform) -> u64 {
    let mut frames = 0u64;
    loop {
        // NV12 1440p = 5529600 bytes の出力バッファを用意
        let sample = match MFCreateSample() {
            Ok(s) => s,
            Err(_) => break,
        };
        if let Ok(buf) = MFCreateMemoryBuffer(5_529_600) {
            let _ = sample.AddBuffer(&buf);
        }
        let mut output = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(Some(sample)),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        };
        let mut status = 0u32;
        match unsafe { mft.ProcessOutput(0, std::slice::from_mut(&mut output), &mut status) } {
            Ok(()) => {
                frames += 1;
            }
            Err(e) => {
                if std::env::var("MF_DEBUG").is_ok() {
                    eprintln!("ProcessOutput: {:x}", e.code().0 as u32);
                }
                break;
            }
        }
    }
    frames
}
