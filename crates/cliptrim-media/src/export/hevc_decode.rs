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
            let nal_length =
                u16::from_be_bytes([config[offset], config[offset + 1]]) as usize;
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

/// 復号に使うスレッド数。検証の全復号は wall-clock を縮めたいので
/// 4 固定（rust_h265 のベンチで 2.5〜3.8 倍の帯。出力はスレッド数に依らない）。
fn decode_threads() -> usize {
    4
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
