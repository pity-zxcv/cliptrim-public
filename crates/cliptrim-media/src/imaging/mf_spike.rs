//! Media Foundation によるキーフレーム復号の実測スパイク（N4）。
//! IMFSourceReader でシーク+1フレーム読み出しのコストを測り、
//! ffmpeg + d3d11va と比較できるかを判断する。

#![cfg(all(test, windows))]

use std::time::Instant;

use windows::Win32::Media::MediaFoundation::{
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFStartup, MFShutdown, MFMediaType_Video,
    MFVideoFormat_RGB32, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
};
use windows::Win32::System::Com::CoInitializeEx;
use windows::Win32::System::Com::COINIT_MULTITHREADED;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_I8;
use windows::core::HSTRING;

/// 実素材をシーク復号し、キーフレーム 1 枚あたりのコストを測る。
#[test]
fn measure_mf_keyframe_decode_cost() {
    if std::env::var("CLIPTRIM_MEDIA_TESTS").is_err() {
        return;
    }
    let source = std::env::var("CLIPTRIM_REAL_SOURCE")
        .unwrap_or_else(|_| "D:/obs/Replay 2026-11-07 15-13-25.mp4".to_string());
    if !std::path::Path::new(&source).is_file() {
        return;
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, 0).expect("MFStartup");
        let path = HSTRING::from(&source);
        // video processing を強制し、フォーマット変換をソースリーダーに担わせる
        let mut attrs_raw = None;
        windows::Win32::Media::MediaFoundation::MFCreateAttributes(&mut attrs_raw, 4)
            .expect("attrs");
        let attrs = attrs_raw.expect("attrs value");
        attrs
            .SetUINT32(
                &windows::Win32::Media::MediaFoundation::MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
                1,
            )
            .expect("vp attr");
        let reader =
            MFCreateSourceReaderFromURL(&path, &attrs).expect("source reader");

        // 出力形式を RGB32 に（コンバータが自動で挿入される）
        // ネイティブ形式を調査する
        for i in 0..4 {
            match reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, i) {
                Ok(native) => {
                    let subtype = native.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
                    let packed = native
                        .GetUINT64(&windows::Win32::Media::MediaFoundation::MF_MT_FRAME_SIZE)
                        .unwrap_or(0);
                    eprintln!(
                        "native[{i}]: subtype {:?} frame {}x{}",
                        subtype,
                        (packed >> 32) as u32,
                        packed as u32
                    );
                }
                Err(_) => break,
            }
        }
        let mt = MFCreateMediaType().expect("create media type");
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).expect("major");
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).expect("subtype");
        if let Err(e) = reader
            .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &mt)
        {
            eprintln!("RGB32 設定失敗: {e} — ネイティブのまま読む");
        }

        // 10/20/30/40/50 秒地点にシークして 1 フレームずつ読む
        let positions = [10.0f64, 20.0, 30.0, 40.0, 50.0, 60.0, 90.0, 120.0];
        let mut times = Vec::new();
        for &pos in &positions {
            let ticks = (pos * 10_000_000.0) as i64;
            // PROPVARIANT を VT_I8 で作る
            let mut prop = PROPVARIANT::default();
            {
                let inner = &mut *prop.Anonymous.Anonymous;
                inner.vt = VT_I8;
                inner.Anonymous.hVal = ticks;
            }
            let started = Instant::now();
            let seek_result = reader.SetCurrentPosition(
                &windows::core::GUID::zeroed() as *const _,
                &prop as *const _,
            );
            if let Err(e) = seek_result {
                eprintln!("seek {pos}s failed: {e}");
                continue;
            }
            let mut stream_index: u32 = 0;
            let mut flags: u32 = 0;
            let mut timestamp: i64 = 0;
            let mut sample = None;
            let read = reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                Some(&mut stream_index),
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            );
            let elapsed = started.elapsed();
            match (read, sample) {
                (Ok(()), Some(sample)) => {
                    let buffer = sample.ConvertToContiguousBuffer().expect("buffer");
                    let mut ptr = std::ptr::null_mut();
                    let mut max_len = 0u32;
                    let mut cur_len = 0u32;
                    buffer
                        .Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len))
                        .expect("lock");
                    let len = cur_len;
                    buffer.Unlock().expect("unlock");
                    eprintln!(
                        "{pos}s: {:?} timestamp={} bytes={len}（先頭4: {:02x?}）",
                        elapsed,
                        timestamp,
                        std::slice::from_raw_parts(ptr, 4)
                    );
                    times.push(elapsed);
                }
                (Ok(()), None) => eprintln!("{pos}s: sample 無し flags={flags}"),
                (Err(e), _) => eprintln!("{pos}s: read error {e}"),
            }
        }
        if !times.is_empty() {
            let total: std::time::Duration = times.iter().sum();
            eprintln!(
                "シーク+1フレーム: 平均 {:.1}ms（{} 枚）→ 7200枚なら {:.1}s",
                total.as_secs_f64() * 1000.0 / times.len() as f64,
                times.len(),
                total.as_secs_f64() / times.len() as f64 * 7200.0
            );
        }
        let _ = MFShutdown();
    }
}
