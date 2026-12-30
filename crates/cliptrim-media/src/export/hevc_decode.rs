//! HEVC のネイティブ復号（rust_h265）による検証用デコード。
//! ffmpeg `-f null -`（全復号）と `-frames:v 1`（先頭単独復号）の代替
//! （docs/rust-migration-research.md §2 の段階 3）。
//!
//! 契約は ffmpeg 経路と同じ「フレーム数とエラー数」。画素の一致は rust_h265 が
//! FFmpeg と byte-exact であることに委ね、ここでは復号が完走することだけを見る。
//! 扱えないストリーム（4:2:2・screen content など rust_h265 が Unsupported を
//! 返すもの）では `None` を返し、呼び出し側は ffmpeg 経路へ戻る。

use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;

use crate::cancel::CancelToken;
use crate::export::codec_config;
use crate::export::sample_table::{self, Mp4SampleTrack};

/// 復号の結果。フレーム数とエラー数は ffmpeg 経路の判定にそのまま使える。
#[derive(Debug, Clone)]
pub struct HevcDecodeOutcome {
    /// 出力されたフレーム数（表示順の output process 通り）。
    pub frames: u64,
    /// 復号エラーの件数（NAL 単位の失敗 + 遅延エラー）。
    pub errors: u64,
    /// 復号にかかった時間。
    pub elapsed_ms: i64,
}

/// hvcC（HEVCDecoderConfigurationRecord）から NAL 長のバイト数と
/// VPS/SPS/PPS の連結（length-prefixed 形式）を取り出す。
/// 読めない構造なら None（ffmpeg 経路へ戻す）。
fn parse_hvcc_record(config: &[u8]) -> Option<(u8, Vec<u8>)> {
    // HEVCDecoderConfigurationRecord:
    //   [21] general_level_idc の後、[21+1] min_spatial_segmentation_idc 上位…
    //   正確には byte 21 = lengthSizeMinusOne（下位 2bit）を含む位置は固定部 22 バイトの末尾。
    //   byte 22 = numOfArrays。以降 array の繰り返し:
    //     1B array_completeness+reserved+NAL_unit_type, 2B numNalus,
    //     { 2B nalUnitLength, nalUnit }*
    if config.len() < 23 {
        return None;
    }
    let length_size = (config[21] & 0x03) + 1;
    let num_arrays = config[22] as usize;
    let mut offset = 23usize;
    let mut parameter_sets = Vec::new();
    for _ in 0..num_arrays {
        if offset + 3 > config.len() {
            return None;
        }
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
            // parse_hvcc に食わせるため 4 バイト長で連結し直す。
            parameter_sets.extend_from_slice(&(nal_length as u32).to_be_bytes());
            parameter_sets.extend_from_slice(&config[offset..offset + nal_length]);
            offset += nal_length;
        }
    }
    Some((length_size, parameter_sets))
}

/// 映像トラックと hvcC をファイルから引く。前提が合わなければ None。
fn open_video_track(
    path: &str,
    video_track_ordinal: usize,
) -> Option<(std::sync::Arc<Mp4SampleTrack>, u8, Vec<u8>)> {
    let table = sample_table::try_read(path)?;
    let videos = table.video_tracks();
    let track = videos.get(video_track_ordinal)?.clone();
    let snapshot = codec_config::try_read(path)?;
    let video = snapshot.videos.get(video_track_ordinal)?;
    if !video.parsed || !(video.format == "hev1" || video.format == "hvc1") {
        return None;
    }
    let (length_size, parameter_sets) = parse_hvcc_record(&video.config_bytes)?;
    Some((track, length_size, parameter_sets))
}

/// 復号器を組み立て、VPS/SPS/PPS を食わせる。
/// パラメータセットが通らないときは None（ffmpeg 経路へ戻す）。
fn build_decoder(parameter_sets: &[u8], threads: usize) -> Option<rust_h265::decoder::Decoder> {
    let mut decoder = rust_h265::decoder::Decoder::new()
        .with_display_order()
        .with_threads(threads);
    for nal in rust_h265::nal::parse_hvcc(parameter_sets, 4) {
        // パラメータセットの不正は復号以前の問題なので、ここで失敗したら
        // ffmpeg 経路へ戻す（壊れたファイルの判定はサンプル復号で行う）。
        decoder.decode_nal(&nal).ok()?;
    }
    Some(decoder)
}

/// サンプルを復号する。`sample_limit` は先頭何サンプルまで復号するか
/// （境界復号は 1。全復号は usize::MAX）。
///
/// 戻り値: 前提が合わない（rust_h265 が扱えない・I/O 失敗）とき None。
/// 復号エラーは失敗ではなく `errors` に数える（ffmpeg のエラー行カウントと同じ扱い）。
pub fn decode_video_samples(
    path: &str,
    video_track_ordinal: usize,
    sample_limit: usize,
    cancel: &CancelToken,
) -> Option<HevcDecodeOutcome> {
    let started = Instant::now();
    let (track, length_size, parameter_sets) = open_video_track(path, video_track_ordinal)?;
    let mut decoder = build_decoder(&parameter_sets, decode_threads())?;

    let mut file = std::fs::File::open(path).ok()?;
    let count = track.sample_count().min(sample_limit);
    let mut frames = 0u64;
    let mut errors = 0u64;
    let mut buffer = Vec::new();

    for ordinal in 0..count {
        if ordinal % 32 == 0 && cancel.is_cancelled() {
            return None;
        }
        let sample = track.sample_at(ordinal);
        if sample.size <= 0 {
            return None;
        }
        buffer.resize(sample.size as usize, 0);
        file.seek(SeekFrom::Start(sample.position as u64)).ok()?;
        file.read_exact(&mut buffer).ok()?;

        for nal in rust_h265::nal::parse_hvcc(&buffer, length_size) {
            match decoder.decode_nal(&nal) {
                Ok(Some(_frame)) => frames += 1,
                Ok(None) => {}
                // 扱えないストリームは ffmpeg 経路へ。それ以外は ffmpeg の
                // エラー行と同じくエラーとして数えて復号を続ける。
                Err(rust_h265::error::DecodeError::Unsupported(_)) => return None,
                Err(_) => errors += 1,
            }
            while decoder.next_output().is_some() {
                frames += 1;
            }
            // 破損スライスの遅延エラーも数える。
            while decoder.next_error().is_some() {
                errors += 1;
            }
        }
    }
    while decoder.flush().is_some() {
        frames += 1;
    }
    while decoder.next_error().is_some() {
        errors += 1;
    }

    Some(HevcDecodeOutcome {
        frames,
        errors,
        elapsed_ms: started.elapsed().as_millis() as i64,
    })
}

/// 1 区間（先頭キーフレームから次のキーフレームの手前まで）を独立した
/// デコーダで復号する。キーフレーム（IDR）では参照が切れるので区間は独立。
fn decode_segment(
    path: &str,
    track: &Mp4SampleTrack,
    length_size: u8,
    parameter_sets: &[u8],
    start: usize,
    end: usize,
    threads: usize,
) -> Option<(u64, u64)> {
    let mut decoder = build_decoder(parameter_sets, threads)?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut frames = 0u64;
    let mut errors = 0u64;
    let mut buffer = Vec::new();
    for ordinal in start..end {
        let sample = track.sample_at(ordinal);
        if sample.size <= 0 {
            return None;
        }
        buffer.resize(sample.size as usize, 0);
        file.seek(SeekFrom::Start(sample.position as u64)).ok()?;
        file.read_exact(&mut buffer).ok()?;
        for nal in rust_h265::nal::parse_hvcc(&buffer, length_size) {
            match decoder.decode_nal(&nal) {
                Ok(Some(_frame)) => frames += 1,
                Ok(None) => {}
                Err(rust_h265::error::DecodeError::Unsupported(_)) => return None,
                Err(_) => errors += 1,
            }
            while decoder.next_output().is_some() {
                frames += 1;
            }
            while decoder.next_error().is_some() {
                errors += 1;
            }
        }
    }
    while decoder.flush().is_some() {
        frames += 1;
    }
    while decoder.next_error().is_some() {
        errors += 1;
    }
    Some((frames, errors))
}

/// キーフレームの ordinal 列を返す。先頭サンプルがキーでなくても 0 を含める
/// （出力は構造上キーフレーム始まりだが、そうでない入力でも壊れないように）。
fn keyframe_ordinals(track: &Mp4SampleTrack, count: usize) -> Vec<usize> {
    let mut keys = vec![0usize];
    for ordinal in 1..count {
        if track.sample_at(ordinal).is_key {
            keys.push(ordinal);
        }
    }
    keys
}

/// 全コアを使う照合で、ゲームや再生の邪魔をしない。
fn lower_priority() {
    #[cfg(windows)]
    // SAFETY: 自分のスレッドの擬似ハンドルに優先度を設定するだけ。
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// 復号に使うスレッド数。検証の全復号は wall-clock を縮めたいので
/// 4 固定（rust_h265 のベンチで 2.5〜3.8 倍の帯。出力はスレッド数に依らない）。
fn decode_threads() -> usize {
    4
}

/// 並列化の可否とワーカー数を決める。区間が十分あるときだけ並列にする
/// （少ないときは直列のままの方が速い）。
fn parallel_segments(track: &Mp4SampleTrack, count: usize) -> Option<(Vec<usize>, usize, usize)> {
    let keys = keyframe_ordinals(track, count);
    if keys.len() < 4 {
        return None;
    }
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    // ワーカー数はコア数と区間数の小さい方。各区間内の rust_h265 スレッドは
    // 2 までに抑え、ワーカー数で並列度を取る（過剰スレッドで奪い合わない）。
    // 実測チューニング用の上書き（本番では未設定）。
    let workers = std::env::var("CLIPTRIM_DECODE_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_else(|| cores.min(keys.len()).max(1));
    let inner_threads = std::env::var("CLIPTRIM_DECODE_INNER")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(if workers >= cores / 2 { 1 } else { 2 });
    Some((keys, workers, inner_threads))
}

/// GOP 並列の全復号。キーフレーム境界で区間に分け、区間ごとに独立した
/// デコーダで並列に復号する。フレーム数とエラー数は直列と同じ集計
/// （IDR で参照が切れるので区間は独立。OBS・x265 の出力は IDR 区切り）。
/// 前提が合わなければ None（呼び出し側は直列あるいは ffmpeg 経路へ）。
pub fn decode_video_samples_parallel(
    path: &str,
    video_track_ordinal: usize,
    sample_limit: usize,
    cancel: &CancelToken,
) -> Option<HevcDecodeOutcome> {
    let started = Instant::now();
    let (track, length_size, parameter_sets) = open_video_track(path, video_track_ordinal)?;
    let count = track.sample_count().min(sample_limit);
    let (keys, workers, inner_threads) = parallel_segments(&track, count)?;

    // 区間の (start, end) 列を作る。end は count 打ち止め。
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(keys.len());
    for (i, &start) in keys.iter().enumerate() {
        let end = keys.get(i + 1).copied().unwrap_or(count).min(count);
        if start < end {
            spans.push((start, end));
        }
    }
    if spans.is_empty() {
        return None;
    }

    let next = std::sync::atomic::AtomicUsize::new(0);
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let results: Vec<std::sync::Mutex<Option<(u64, u64)>>> = (0..spans.len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                lower_priority();
                loop {
                    if cancel.is_cancelled() {
                        cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
                        return;
                    }
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if index >= spans.len() {
                        return;
                    }
                    let (start, end) = spans[index];
                    let outcome = decode_segment(
                        path,
                        &track,
                        length_size,
                        &parameter_sets,
                        start,
                        end,
                        inner_threads,
                    );
                    *results[index].lock().unwrap() = outcome;
                }
            });
        }
    });

    if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let mut frames = 0u64;
    let mut errors = 0u64;
    for slot in &results {
        // 1 つでも前提不合格（None）なら全体をやり直すため None
        let (f, e) = slot.lock().unwrap().or(None)?;
        frames += f;
        errors += e;
    }
    Some(HevcDecodeOutcome {
        frames,
        errors,
        elapsed_ms: started.elapsed().as_millis() as i64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// hvcC の分解: length_size と VPS/SPS/PPS の連結が取れること。
    #[test]
    fn parse_hvcc_record_extracts_length_size_and_parameters() {
        // 最小限の hvcC もどき: length_size=4（byte21 下位2bit=3）、1 array・1 NAL。
        let mut config = vec![0u8; 23];
        config[21] = 0x03; // lengthSizeMinusOne=3 → 4 バイト
        config[22] = 0x01; // 1 array
        // array: type=32（VPS）+ completeness bit、1 NAL、長さ 2、中身 0x40 0x01
        config.extend_from_slice(&[0xA0, 0x00, 0x01, 0x00, 0x02, 0x40, 0x01]);
        let (length_size, parameter_sets) = parse_hvcc_record(&config).expect("parse");
        assert_eq!(4, length_size);
        // 4 バイト長（2）+ 2 バイトの NAL。
        assert_eq!(vec![0, 0, 0, 2, 0x40, 0x01], parameter_sets);
    }

    /// 壊れた・短すぎる hvcC は None（ffmpeg 経路へ戻す）。
    #[test]
    fn parse_hvcc_record_rejects_truncated() {
        assert!(parse_hvcc_record(&[]).is_none());
        assert!(parse_hvcc_record(&[0u8; 10]).is_none());
    }
}
