//! ネイティブ mux による無劣化書き出し（ffmpeg `-c copy` の代替。
//! docs/rust-migration-research.md §2 の段階 2、docs/rust-rewrite-plan.md §4 `rust-mux`）。
//!
//! ffmpeg CLI では拾えないサンプル制御をこちらで行う。保存計画が選んだ
//! 連続 ordinal 区間の圧縮パケットを、元動画から位置とサイズで読み出し、
//! 再符号化せずに新しい MP4 へ書く。AAC の先行パケットは物理保持し、
//! 提示は編集情報（elst の media_time）で除外する（technical-spec §7-2/§7-3）。
//!
//! 出力は ffmpeg が作る形に寄せる（mvhd timescale=1000、映像にも no-op な
//! elst、音声に sgpd/sbgp の roll グループ）。正しさの判定は既存の
//! `OutputVerifier`（全パケット照合・時刻・境界復号）に委ね、このモジュールは
//! 検証を通すことだけを目指す。前提が合わない入力では [`MuxWriteError::Precondition`]
//! を返し、呼び出し側は ffmpeg 経路へ戻る（保存を失敗させない）。

use std::io::{Read, Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use std::path::Path;

use shiguredo_mp4::boxes::{
    Brand, Co64Box, CttsBox, CttsEntry, DinfBox, EdtsBox, ElstBox, ElstEntry, FtypBox, HdlrBox,
    MdhdBox, MdiaBox, MediaHeader, MinfBox, MoovBox, MvhdBox, SmhdBox, StblBox, StcoBox, StscBox,
    StscEntry, StsdBox, StssBox, StszBox, SttsBox, TkhdBox, TrakBox, UnknownBox, VmhdBox,
};
use shiguredo_mp4::{BoxSize, BoxType, Either, Encode, FixedPointNumber, Mp4FileTime};

use cliptrim_core::export_plan::{ExportClip, ExportPlan};
use cliptrim_core::time::{TimeBase, rescale};

use crate::cancel::CancelToken;
use crate::export::sample_table::{self, Mp4SampleTable};
use crate::native::mp4;
use crate::probe::document::FfprobeDocument;

/// ネイティブ mux の失敗。
#[derive(Debug)]
pub enum MuxWriteError {
    /// 前提が合わない（読み取り・対応付け・時刻の表現可能性）。
    /// ffmpeg 経路へのフォールバックで保存を成立させられる種類。
    Precondition(String),
    /// 書き出し中の I/O 失敗。出力は不完全。
    Io(std::io::Error),
    /// 中止。
    Cancelled,
}

impl std::fmt::Display for MuxWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Precondition(m) => write!(f, "ネイティブ mux の前提が合いません: {m}"),
            Self::Io(e) => write!(f, "ネイティブ mux の書き出しに失敗しました: {e}"),
            Self::Cancelled => write!(f, "操作が中止されました"),
        }
    }
}

impl From<std::io::Error> for MuxWriteError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

fn precondition(message: impl Into<String>) -> MuxWriteError {
    MuxWriteError::Precondition(message.into())
}

/// 書き出しの進捗（0.0〜1.0。payload のコピー量）。
pub type MuxProgress<'a> = dyn Fn(f64) + Send + 'a;

/// 1 クリップ分をネイティブ mux で書き出す。
///
/// 成功すると `output_path` に完成した MP4 がある（検証は呼び出し側が行う）。
/// 失敗した場合のファイルは不完全で、呼び出し側のトランザクションが片づける。
pub fn write_clip(
    plan: &ExportPlan,
    clip: &ExportClip,
    source_probe: &FfprobeDocument,
    output_path: &str,
    progress: Option<&MuxProgress>,
    cancel: &CancelToken,
) -> Result<(), MuxWriteError> {
    if cancel.is_cancelled() {
        return Err(MuxWriteError::Cancelled);
    }
    let source_path = plan.source.canonical_path.clone();
    let header = mp4::read_header(Path::new(&source_path))
        .map_err(|e| precondition(format!("moov を読めません: {e}")))?;
    let table = sample_table::try_read_with_delay(&source_path)
        .ok_or_else(|| precondition("サンプル表を読めません"))?;

    let video_time_base = source_probe
        .primary_video()
        .ok_or_else(|| precondition("元動画に映像ストリームがありません"))?
        .time_base;

    // ストリーム対応付け: ffprobe の stream 順と moov の trak 順を、種別ごとの並びで対にする
    // （verifier の map_tracks と同じ規則）。
    let mut tracks = Vec::new();
    let video_plan = build_video_track(plan, clip, source_probe, &header, &table)?;
    tracks.push(video_plan);
    for selection in &clip.audio {
        tracks.push(build_audio_track(
            plan,
            clip,
            selection.stream_index,
            selection.priming_ordinal,
            selection.first_ordinal,
            selection.count,
            video_time_base,
            source_probe,
            &header,
            &table,
        )?);
    }

    write_file(
        &source_path,
        output_path,
        &header,
        &mut tracks,
        progress,
        cancel,
    )
}

/// 出力側の 1 サンプル。
#[derive(Debug, Clone, Copy)]
struct OutSample {
    source_position: i64,
    size: i32,
    /// stts の尺（timescale 単位）。
    duration: i32,
    /// 映像の合成オフセット（pts - dts）。音声は 0。
    composition_offset: i64,
    keyframe: bool,
    /// 出力でのデコード時刻（累積。先頭は 0）。
    out_dts: i64,
}

/// 出力側の 1 トラック分の計画。
struct TrackOut {
    /// moov.trak_boxes 内の添字（stsd・tkhd・hdlr の写し元）。
    trak_index: usize,
    timescale: u32,
    is_video: bool,
    /// elst の media_time（そのトラックの timescale 単位）。音声の priming 隠し。
    media_time: i64,
    samples: Vec<OutSample>,
}

impl TrackOut {
    fn total_ticks(&self) -> i64 {
        self.samples.iter().map(|s| i64::from(s.duration)).sum()
    }
}

/// moov の trak 順と ffprobe の stream 順を種別ごとの並びで対応付ける。
/// 戻り値は (stream_index, table.tracks の添字)。
fn map_track(
    stream_index: i32,
    is_video: bool,
    source_probe: &FfprobeDocument,
    table: &Mp4SampleTable,
) -> Result<(usize, usize), MuxWriteError> {
    let streams = if is_video {
        source_probe.video_streams()
    } else {
        source_probe.audio_streams()
    };
    let Some(ordinal_in_kind) = streams.iter().position(|s| s.index == stream_index) else {
        return Err(precondition(format!(
            "stream {stream_index} が probe にありません"
        )));
    };
    let wanted = if is_video { "vide" } else { "soun" };
    let mut position_in_kind = 0usize;
    for (trak_index, track) in table.tracks.iter().enumerate() {
        if track.handler_type != wanted {
            continue;
        }
        if position_in_kind == ordinal_in_kind {
            return Ok((trak_index, position_in_kind));
        }
        position_in_kind += 1;
    }
    Err(precondition(format!(
        "stream {stream_index} に対応する trak がありません"
    )))
}

/// 対応付けた trak の前提を確かめる（fail-closed。合わなければ ffmpeg 経路へ）。
fn check_track_common(
    stream_index: i32,
    trak_index: usize,
    source_probe: &FfprobeDocument,
    table: &Mp4SampleTable,
) -> Result<(), MuxWriteError> {
    let track = &table.tracks[trak_index];
    let Some(stream) = source_probe
        .streams
        .iter()
        .find(|s| s.index == stream_index)
    else {
        return Err(precondition(format!(
            "stream {stream_index} が probe にありません"
        )));
    };
    if stream.time_base.numerator() != 1 || stream.time_base.denominator() != track.time_scale {
        return Err(precondition(format!(
            "stream {stream_index} の time_base と timescale が合いません（{} / {}）",
            stream.time_base.denominator(),
            track.time_scale
        )));
    }
    if !table.has_no_op_edit_list(track) {
        return Err(precondition(format!(
            "stream {stream_index} の元動画に提示を変える編集情報があります"
        )));
    }
    Ok(())
}

/// 映像トラックの出力計画を作る。
fn build_video_track(
    plan: &ExportPlan,
    clip: &ExportClip,
    source_probe: &FfprobeDocument,
    header: &mp4::Mp4Header,
    table: &Mp4SampleTable,
) -> Result<TrackOut, MuxWriteError> {
    let _ = plan;
    let (trak_index, _) = map_track(clip.video.stream_index, true, source_probe, table)?;
    check_track_common(clip.video.stream_index, trak_index, source_probe, table)?;
    let track = &table.tracks[trak_index];
    validate_sample_entry(header, trak_index, clip.video.stream_index)?;

    let count = clip.video.count;
    if count <= 0 {
        return Err(precondition("映像の選択が空です"));
    }
    let mut samples = Vec::with_capacity(count as usize);
    let mut out_dts = 0i64;
    for i in 0..count {
        let ordinal = clip.video.first_ordinal + i;
        if ordinal < 0 || ordinal as usize >= track.sample_count() {
            return Err(precondition(format!(
                "映像 ordinal {ordinal} が元動画の範囲外です"
            )));
        }
        let sample = track.sample_at(ordinal as usize);
        if sample.duration <= 0 {
            return Err(precondition(format!(
                "映像 ordinal {ordinal} の尺が不正です（{}）",
                sample.duration
            )));
        }
        // 提示 PTS の契約: 出力 PTS = 元 PTS - video_in_pts（verifier の映像時刻照合）。
        let required_pts = sample.pts - clip.video_in_pts;
        let composition_offset = required_pts - out_dts;
        samples.push(OutSample {
            source_position: sample.position,
            size: sample.size,
            duration: sample.duration,
            composition_offset,
            keyframe: sample.is_key,
            out_dts,
        });
        out_dts += i64::from(sample.duration);
    }
    if samples.first().is_some_and(|s| !s.keyframe) {
        return Err(precondition("映像の先頭がキーフレームではありません"));
    }
    check_ctts_representable(&samples)?;

    let timescale = u32::try_from(table.tracks[trak_index].time_scale)
        .map_err(|_| precondition("映像 timescale が u32 に収まりません"))?;
    Ok(TrackOut {
        trak_index,
        timescale,
        is_video: true,
        media_time: 0,
        samples,
    })
}

/// ctts に書ける範囲か確かめる（v1 は i32、v0 は非負の u32）。
fn check_ctts_representable(samples: &[OutSample]) -> Result<(), MuxWriteError> {
    let any_negative = samples.iter().any(|s| s.composition_offset < 0);
    for sample in samples {
        let offset = sample.composition_offset;
        if any_negative {
            if offset < i64::from(i32::MIN) || offset > i64::from(i32::MAX) {
                return Err(precondition(format!(
                    "合成オフセット {offset} が ctts v1 の範囲外です"
                )));
            }
        } else if offset < 0 || offset > i64::from(u32::MAX) {
            return Err(precondition(format!(
                "合成オフセット {offset} が ctts v0 の範囲外です"
            )));
        }
    }
    Ok(())
}

/// 音声トラックの出力計画を作る。先行パケット（priming_ordinal >= 0）を物理保持し、
/// 提示は elst の media_time で除く。
#[allow(clippy::too_many_arguments)]
fn build_audio_track(
    plan: &ExportPlan,
    clip: &ExportClip,
    stream_index: i32,
    priming_ordinal: i32,
    first_ordinal: i32,
    count: i32,
    video_time_base: TimeBase,
    source_probe: &FfprobeDocument,
    header: &mp4::Mp4Header,
    table: &Mp4SampleTable,
) -> Result<TrackOut, MuxWriteError> {
    let _ = plan;
    let (trak_index, _) = map_track(stream_index, false, source_probe, table)?;
    check_track_common(stream_index, trak_index, source_probe, table)?;
    let track = &table.tracks[trak_index];
    validate_sample_entry(header, trak_index, stream_index)?;

    let Some(stream) = source_probe
        .streams
        .iter()
        .find(|s| s.index == stream_index)
    else {
        return Err(precondition(format!(
            "音声 stream {stream_index} が probe にありません"
        )));
    };
    let audio_time_base = stream.time_base;

    let mut ordinals = Vec::with_capacity(count as usize + 1);
    if priming_ordinal >= 0 {
        ordinals.push(priming_ordinal);
    }
    for i in 0..count {
        ordinals.push(first_ordinal + i);
    }
    if ordinals.is_empty() {
        return Err(precondition(format!(
            "音声 stream {stream_index} の選択が空です"
        )));
    }

    let mut samples = Vec::with_capacity(ordinals.len());
    let mut out_dts = 0i64;
    let mut previous_pts: Option<i64> = None;
    let mut previous_duration: i64 = 0;
    for &ordinal in &ordinals {
        if ordinal < 0 || ordinal as usize >= track.sample_count() {
            return Err(precondition(format!(
                "音声 stream {stream_index} ordinal {ordinal} が元動画の範囲外です"
            )));
        }
        let sample = track.sample_at(ordinal as usize);
        if sample.duration <= 0 {
            return Err(precondition(format!(
                "音声 stream {stream_index} ordinal {ordinal} の尺が不正です"
            )));
        }
        // stts は尺の累積しか表せないため、元の提示 PTS の間隔が尺と一致することを
        // 前提にする（AAC は pts == dts で連続。ずれていれば ffmpeg 経路へ戻す）。
        if let Some(previous) = previous_pts
            && sample.pts - previous != previous_duration
        {
            return Err(precondition(format!(
                "音声 stream {stream_index} の提示 PTS が尺と連続していません（ordinal {ordinal}）"
            )));
        }
        samples.push(OutSample {
            source_position: sample.position,
            size: sample.size,
            duration: sample.duration,
            composition_offset: 0,
            keyframe: true,
            out_dts,
        });
        previous_pts = Some(sample.pts);
        previous_duration = i64::from(sample.duration);
        out_dts += i64::from(sample.duration);
    }

    // 提示原点の契約: 先頭の物理サンプルの提示 PTS = 元 PTS - 共通原点。
    // 出力の物理 PTS は 0 始まりなので、elst の media_time = 共通原点 - 先頭の元 PTS。
    let first_source_pts = track.sample_at(ordinals[0] as usize).pts;
    let origin = rescale(clip.video_in_pts, video_time_base, audio_time_base)
        .map_err(|e| precondition(format!("共通原点を計算できません: {e}")))?;
    let media_time = origin - first_source_pts;
    let timescale = u32::try_from(track.time_scale)
        .map_err(|_| precondition("音声 timescale が u32 に収まりません"))?;
    if media_time < 0 && rounded_delay_movie_ticks(media_time, timescale).is_none() {
        return Err(precondition("音声の遅延を正確に表現できません"));
    }

    Ok(TrackOut {
        trak_index,
        timescale,
        is_video: false,
        media_time,
        samples,
    })
}

/// stsd が単一の記述で写し取れることを確かめる。
fn validate_sample_entry(
    header: &mp4::Mp4Header,
    trak_index: usize,
    stream_index: i32,
) -> Result<(), MuxWriteError> {
    let Some(trak) = header.moov.trak_boxes.get(trak_index) else {
        return Err(precondition(format!(
            "stream {stream_index} の trak がありません"
        )));
    };
    if trak.mdia_box.minf_box.stbl_box.stsd_box.entries.len() != 1 {
        return Err(precondition(format!(
            "stream {stream_index} のサンプル記述が 1 種類ではありません"
        )));
    }
    Ok(())
}

/// 書き出す順番の 1 件（トラック番号とサンプル番号）。
#[derive(Debug, Clone, Copy)]
struct ScheduleItem {
    track: usize,
    sample: usize,
}

/// トラックを出力 DTS でインタリーブした書き出し順を作る。
/// タイムスケールの違うトラック間は i128 の交差乗算で比較し、同時刻はトラック順。
fn build_schedule(tracks: &[TrackOut]) -> Vec<ScheduleItem> {
    let total: usize = tracks.iter().map(|t| t.samples.len()).sum();
    let mut schedule = Vec::with_capacity(total);
    let mut cursors = vec![0usize; tracks.len()];
    loop {
        let mut best: Option<usize> = None;
        for (index, track) in tracks.iter().enumerate() {
            let cursor = cursors[index];
            if cursor >= track.samples.len() {
                continue;
            }
            best = Some(match best {
                None => index,
                Some(current) => {
                    let a = &tracks[index].samples[cursor];
                    let b = &tracks[current].samples[cursors[current]];
                    // a.dts/a.ts ? b.dts/b.ts の比較を交差乗算で行う。
                    let left = a.out_dts as i128 * i128::from(tracks[current].timescale);
                    let right = b.out_dts as i128 * i128::from(track.timescale);
                    if (left, index) < (right, current) {
                        index
                    } else {
                        current
                    }
                }
            });
        }
        let Some(next) = best else { break };
        schedule.push(ScheduleItem {
            track: next,
            sample: cursors[next],
        });
        cursors[next] += 1;
    }
    schedule
}

/// ファイルへ書き出す。payload をインタリーブ順にコピーし、moov を末尾に置く。
fn write_file(
    source_path: &str,
    output_path: &str,
    header: &mp4::Mp4Header,
    tracks: &mut [TrackOut],
    progress: Option<&MuxProgress>,
    cancel: &CancelToken,
) -> Result<(), MuxWriteError> {
    let total_payload: i64 = tracks
        .iter()
        .flat_map(|t| t.samples.iter())
        .map(|s| i64::from(s.size))
        .sum();
    if total_payload <= 0 {
        return Err(precondition("書き出す payload がありません"));
    }

    let schedule = build_schedule(tracks);

    let mut source = std::fs::File::open(source_path)?;
    // partial はトランザクションが排他的に作ってある。上書きなし rename は
    // commit 側の責務なので、ここでは中身を空にして書き込むだけにする。
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)?;

    // ftyp（ffmpeg の出力に寄せる: major=isom minor=512）。
    let has_hev1 = tracks.iter().any(|t| {
        header.moov.trak_boxes[t.trak_index]
            .mdia_box
            .minf_box
            .stbl_box
            .stsd_box
            .entries
            .first()
            .is_some_and(|e| matches!(e, shiguredo_mp4::boxes::SampleEntry::Hev1(_)))
    });
    let has_hvc1 = tracks.iter().any(|t| {
        header.moov.trak_boxes[t.trak_index]
            .mdia_box
            .minf_box
            .stbl_box
            .stsd_box
            .entries
            .first()
            .is_some_and(|e| matches!(e, shiguredo_mp4::boxes::SampleEntry::Hvc1(_)))
    });
    let mut compatible_brands = vec![Brand::ISOM, Brand::ISO2, Brand::MP41];
    if has_hev1 {
        compatible_brands.push(Brand::HEV1);
    }
    if has_hvc1 {
        compatible_brands.push(Brand::HVC1);
    }
    let ftyp = FtypBox {
        major_brand: Brand::ISOM,
        minor_version: 512,
        compatible_brands,
    };
    let ftyp_bytes = ftyp
        .encode_to_vec()
        .map_err(|e| precondition(format!("ftyp を作れません: {e}")))?;
    output.write_all(&ftyp_bytes)?;

    // mdat ヘッダー（payload 総量は分かっているので正確なサイズで書く）。
    let payload_u64 = total_payload as u64;
    let mut mdat_header = Vec::with_capacity(16);
    let header_len: u64 = if payload_u64 + 8 <= u64::from(u32::MAX) {
        mdat_header.extend_from_slice(&((payload_u64 + 8) as u32).to_be_bytes());
        mdat_header.extend_from_slice(b"mdat");
        8
    } else {
        mdat_header.extend_from_slice(&1u32.to_be_bytes());
        mdat_header.extend_from_slice(b"mdat");
        mdat_header.extend_from_slice(&(payload_u64 + 16).to_be_bytes());
        16
    };
    output.write_all(&mdat_header)?;

    // payload のコピー。連続する同じトラックのサンプルをチャンクとして記録する。
    let mut position = ftyp_bytes.len() as u64 + header_len;
    let mut copied: i64 = 0;
    let mut buffer = vec![0u8; 256 * 1024];
    // track ごとのチャンク列（offset とサンプル数）。
    let mut chunk_list: Vec<Vec<(u64, u32)>> = tracks.iter().map(|_| Vec::new()).collect();
    let mut last_track: Option<usize> = None;
    let mut samples_since_cancel_check = 0u32;

    for item in &schedule {
        let track_index = item.track;
        let sample = tracks[track_index].samples[item.sample];
        if sample.size <= 0 {
            return Err(precondition("サイズ 0 のサンプルがあります"));
        }

        // チャンクの区切り: トラックが変わったところ。
        if last_track != Some(track_index) {
            chunk_list[track_index].push((position, 0));
            last_track = Some(track_index);
        }

        // ソースから読んで出力へ書く。
        source.seek(SeekFrom::Start(sample.source_position as u64))?;
        let mut remaining = sample.size as usize;
        let mut written = 0usize;
        while remaining > 0 {
            let piece = remaining.min(buffer.len());
            source.read_exact(&mut buffer[..piece])?;
            output.write_all(&buffer[..piece])?;
            remaining -= piece;
            written += piece;
        }
        if written != sample.size as usize {
            return Err(MuxWriteError::Io(std::io::Error::other(
                "サンプルのコピーが不足しています",
            )));
        }

        if let Some(chunk) = chunk_list[track_index].last_mut() {
            chunk.1 += 1;
        }
        position += u64::from(sample.size as u32);
        copied += i64::from(sample.size);

        samples_since_cancel_check += 1;
        if samples_since_cancel_check >= 32 {
            samples_since_cancel_check = 0;
            if cancel.is_cancelled() {
                return Err(MuxWriteError::Cancelled);
            }
            if let Some(progress) = progress {
                progress(copied as f64 / total_payload as f64);
            }
        }
    }

    // moov を組み立てて末尾に書く。
    let moov = build_moov(header, tracks, &chunk_list)?;
    let moov_bytes = moov
        .encode_to_vec()
        .map_err(|e| precondition(format!("moov を作れません: {e}")))?;
    output.write_all(&moov_bytes)?;
    output.flush()?;
    output.sync_all()?;

    if cancel.is_cancelled() {
        return Err(MuxWriteError::Cancelled);
    }
    if let Some(progress) = progress {
        progress(1.0);
    }
    Ok(())
}

/// movie timescale（mvhd）は ffmpeg に合わせて 1000 固定。
const MOVIE_TIMESCALE: u32 = 1000;

/// 負の `media_time`（先頭の空編集による遅延）を `MOVIE_TIMESCALE` へ丸め、
/// 元のトラック timescale へ戻したときに元値と一致するならその値を返す。
fn rounded_delay_movie_ticks(media_time: i64, timescale: u32) -> Option<u64> {
    if media_time >= 0 || timescale == 0 {
        return None;
    }
    let abs = i128::from(media_time).unsigned_abs();
    let ts = u128::from(timescale);
    let movie = u128::from(MOVIE_TIMESCALE);
    let gap = (abs * movie + ts / 2) / ts;
    let roundtrip = (gap * ts + movie / 2) / movie;
    if roundtrip == abs {
        u64::try_from(gap).ok()
    } else {
        None
    }
}

/// moov ボックスを組み立てる。
fn build_moov(
    header: &mp4::Mp4Header,
    tracks: &[TrackOut],
    chunk_list: &[Vec<(u64, u32)>],
) -> Result<MoovBox, MuxWriteError> {
    let now = Mp4FileTime::from_unix_time(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default(),
    );

    let mut trak_boxes = Vec::with_capacity(tracks.len());
    let mut movie_duration = 0u64;
    for (index, track) in tracks.iter().enumerate() {
        let track_id = index as u32 + 1;
        let trak = build_trak(
            &header.moov.trak_boxes[track.trak_index],
            track,
            &chunk_list[index],
            track_id,
            now,
        )?;
        // tkhd/elst の尺（提示長）の最大が mvhd の尺。
        let presented = presented_movie_duration(track);
        movie_duration = movie_duration.max(presented);
        trak_boxes.push(trak);
    }

    let mvhd_box = MvhdBox {
        creation_time: now,
        modification_time: now,
        timescale: NonZeroU32::new(MOVIE_TIMESCALE).expect("nonzero"),
        duration: movie_duration,
        rate: MvhdBox::DEFAULT_RATE,
        volume: MvhdBox::DEFAULT_VOLUME,
        matrix: MvhdBox::DEFAULT_MATRIX,
        next_track_id: tracks.len() as u32 + 1,
    };

    Ok(MoovBox {
        mvhd_box,
        trak_boxes,
        mvex_box: None,
        unknown_boxes: Vec::new(),
    })
}

/// 提示長（物理長 - media_time）を movie timescale に換算する。端数は切り上げ
/// （ffmpeg の出力に合わせる。15626.67ms → 15627）。
/// no-op の edit list はトラック末尾までを覆う必要があるため、最寄りに丸めて
/// 1ms 短くなると自分の出力を再入力したとき non-trivial と判定される。
fn presented_movie_duration(track: &TrackOut) -> u64 {
    let physical = track.total_ticks() - track.media_time;
    if physical <= 0 {
        return 0;
    }
    let numerator =
        physical as i128 * i128::from(MOVIE_TIMESCALE) + i128::from(track.timescale) - 1;
    (numerator / i128::from(track.timescale)) as u64
}

/// 1 トラック分の trak ボックスを組み立てる。
fn build_trak(
    source_trak: &TrakBox,
    track: &TrackOut,
    chunks: &[(u64, u32)],
    track_id: u32,
    now: Mp4FileTime,
) -> Result<TrakBox, MuxWriteError> {
    let source_tkhd = &source_trak.tkhd_box;
    let presented = presented_movie_duration(track);
    let tkhd_box = TkhdBox {
        flag_track_enabled: true,
        flag_track_in_movie: true,
        flag_track_in_preview: false,
        flag_track_size_is_aspect_ratio: source_tkhd.flag_track_size_is_aspect_ratio,
        creation_time: now,
        modification_time: now,
        track_id,
        duration: presented,
        layer: source_tkhd.layer,
        alternate_group: source_tkhd.alternate_group,
        volume: source_tkhd.volume,
        matrix: source_tkhd.matrix,
        width: source_tkhd.width,
        height: source_tkhd.height,
    };

    // 編集情報: 映像は media_time=0 の no-op（ffmpeg の出力に合わせる）、
    // 音声は priming 隠しの media_time。
    let mut entries = Vec::new();
    let mut duration = presented;
    if track.media_time < 0 {
        let gap = rounded_delay_movie_ticks(track.media_time, track.timescale)
            .ok_or_else(|| precondition("音声遅延が大きすぎます"))?;
        duration = duration
            .checked_sub(gap)
            .ok_or_else(|| precondition("音声遅延が提示長を超えます"))?;
        entries.push(ElstEntry {
            edit_duration: gap,
            media_time: -1,
            media_rate: FixedPointNumber::new(1i16, 0i16),
        });
    }
    entries.push(ElstEntry {
        edit_duration: duration,
        media_time: track.media_time.max(0),
        media_rate: FixedPointNumber::new(1i16, 0i16),
    });
    let edts_box = Some(EdtsBox {
        elst_box: Some(ElstBox { entries }),
        unknown_boxes: Vec::new(),
    });

    let mdhd_box = MdhdBox {
        creation_time: now,
        modification_time: now,
        timescale: NonZeroU32::new(track.timescale)
            .ok_or_else(|| precondition("timescale が 0 です"))?,
        duration: track.total_ticks().max(0) as u64,
        language: source_trak.mdia_box.mdhd_box.language,
    };

    let hdlr_box: HdlrBox = source_trak.mdia_box.hdlr_box.clone();

    let media_header = if track.is_video {
        MediaHeader::Vmhd(VmhdBox::default())
    } else {
        MediaHeader::Smhd(SmhdBox::default())
    };

    let stbl_box = build_stbl(source_trak, track, chunks)?;

    let minf_box = MinfBox {
        media_header: Some(media_header),
        dinf_box: DinfBox::LOCAL_FILE,
        stbl_box,
        unknown_boxes: Vec::new(),
    };

    Ok(TrakBox {
        tkhd_box,
        edts_box,
        mdia_box: MdiaBox {
            mdhd_box,
            hdlr_box,
            minf_box,
            unknown_boxes: Vec::new(),
        },
        unknown_boxes: Vec::new(),
    })
}

/// stbl ボックスを組み立てる。stsd は元の記述をそのまま写す。
fn build_stbl(
    source_trak: &TrakBox,
    track: &TrackOut,
    chunks: &[(u64, u32)],
) -> Result<StblBox, MuxWriteError> {
    let sample_entry = source_trak.mdia_box.minf_box.stbl_box.stsd_box.entries[0].clone();
    let stsd_box = StsdBox {
        entries: vec![sample_entry],
    };

    let mut deltas = Vec::with_capacity(track.samples.len());
    for sample in &track.samples {
        deltas.push(
            u32::try_from(sample.duration).map_err(|_| precondition("尺が u32 に収まりません"))?,
        );
    }
    let stts_box =
        SttsBox::from_sample_deltas(deltas).map_err(|e| precondition(format!("stts: {e}")))?;

    let ctts_box = if track.is_video && track.samples.iter().any(|s| s.composition_offset != 0) {
        let any_negative = track.samples.iter().any(|s| s.composition_offset < 0);
        let mut entries: Vec<CttsEntry> = Vec::new();
        for sample in &track.samples {
            let offset = sample.composition_offset;
            if let Some(last) = entries.last_mut()
                && last.sample_offset == offset
            {
                last.sample_count += 1;
                continue;
            }
            entries.push(CttsEntry {
                sample_count: 1,
                sample_offset: offset,
            });
        }
        Some(CttsBox {
            version: if any_negative { 1 } else { 0 },
            entries,
        })
    } else {
        None
    };

    // stsc: 連続する同じ個数のチャンクをまとめる。
    let mut stsc_entries: Vec<StscEntry> = Vec::new();
    for (index, &(_, per_chunk)) in chunks.iter().enumerate() {
        let first_chunk = u32::try_from(index + 1)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| precondition("チャンク数が多すぎます"))?;
        let entry = StscEntry {
            first_chunk,
            sample_per_chunk: per_chunk,
            sample_description_index: NonZeroU32::MIN,
        };
        // 直前と同じサンプル数なら stsc エントリーを増やさない。
        if let Some(last) = stsc_entries.last()
            && last.sample_per_chunk == per_chunk
        {
            continue;
        }
        stsc_entries.push(entry);
    }
    let stsc_box = StscBox {
        entries: stsc_entries,
    };

    let stsz_box = StszBox::Variable {
        entry_sizes: track
            .samples
            .iter()
            .map(|s| u32::try_from(s.size).expect("sample size positive"))
            .collect(),
    };

    let max_offset = chunks.iter().map(|(offset, _)| *offset).max().unwrap_or(0);
    let stco_or_co64_box = if max_offset > u64::from(u32::MAX) {
        Either::B(Co64Box {
            chunk_offsets: chunks.iter().map(|(o, _)| *o).collect(),
        })
    } else {
        Either::A(StcoBox {
            chunk_offsets: chunks.iter().map(|(o, _)| *o as u32).collect(),
        })
    };

    // stss は映像だけ。全サンプルが同期なら書かない。
    let stss_box = if track.is_video && track.samples.iter().any(|s| !s.keyframe) {
        let numbers: Vec<NonZeroU32> = track
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.keyframe)
            .filter_map(|(i, _)| NonZeroU32::new(i as u32 + 1))
            .collect();
        if numbers.is_empty() {
            return Err(precondition("映像に同期サンプルがありません"));
        }
        Some(StssBox {
            sample_numbers: numbers,
        })
    } else {
        None
    };

    // 音声には ffmpeg と同じ roll グループ（sgpd/sbgp）を付ける。
    let mut unknown_boxes = Vec::new();
    if !track.is_video {
        unknown_boxes.push(roll_sgpd_box());
        unknown_boxes.push(roll_sbgp_box(track.samples.len() as u32));
    }

    Ok(StblBox {
        stsd_box,
        stts_box,
        ctts_box,
        cslg_box: None,
        stsc_box,
        stsz_box,
        stco_or_co64_box,
        stss_box,
        sdtp_box: None,
        unknown_boxes,
    })
}

/// ffmpeg が AAC に書く sgpd（roll grouping、distance -1）を再現する。
fn roll_sgpd_box() -> UnknownBox {
    // version=1 flags=0, grouping_type='roll', default_length=2, entry_count=1, distance=-1
    let mut payload = Vec::with_capacity(18);
    payload.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
    payload.extend_from_slice(b"roll");
    payload.extend_from_slice(&2u32.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&(-1i16).to_be_bytes());
    UnknownBox {
        box_type: BoxType::Normal(*b"sgpd"),
        box_size: BoxSize::U32(8 + payload.len() as u32),
        payload,
    }
}

/// ffmpeg が AAC に書く sbgp（全サンプルが roll グループ 1）を再現する。
fn roll_sbgp_box(sample_count: u32) -> UnknownBox {
    // version=0 flags=0, grouping_type='roll', entry_count=1, (sample_count, group=1)
    let mut payload = Vec::with_capacity(20);
    payload.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    payload.extend_from_slice(b"roll");
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&sample_count.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    UnknownBox {
        box_type: BoxType::Normal(*b"sbgp"),
        box_size: BoxSize::U32(8 + payload.len() as u32),
        payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// インタリーブの順序が DTS 昇順で、全サンプルを 1 回ずつ含むこと。
    #[test]
    fn schedule_interleaves_by_dts() {
        let make = |dts: &[i64], timescale: u32| TrackOut {
            trak_index: 0,
            timescale,
            is_video: false,
            media_time: 0,
            samples: dts
                .iter()
                .map(|&dts| OutSample {
                    source_position: 0,
                    size: 1,
                    duration: 1,
                    composition_offset: 0,
                    keyframe: true,
                    out_dts: dts,
                })
                .collect(),
        };
        // 映像 15360 分の 1、音声 48000 分の 1。同時刻の比較が交差乗算で効くこと。
        let tracks = vec![
            make(&[0, 64, 128, 192], 15360),
            make(&[0, 1024, 2048], 48000),
        ];
        let schedule = build_schedule(&tracks);
        assert_eq!(schedule.len(), 7);
        // 先頭は映像（同時刻はトラック順）。
        assert_eq!(schedule[0].track, 0);
        // 単調に並んでいることを実時間で確認する。
        let mut previous = -1f64;
        for item in &schedule {
            let track = &tracks[item.track];
            let seconds = track.samples[item.sample].out_dts as f64 / f64::from(track.timescale);
            assert!(seconds >= previous);
            previous = seconds;
        }
    }

    fn uniform_track(
        timescale: u32,
        media_time: i64,
        sample_duration: i32,
        count: usize,
        is_video: bool,
    ) -> TrackOut {
        TrackOut {
            trak_index: 0,
            timescale,
            is_video,
            media_time,
            samples: vec![
                OutSample {
                    source_position: 0,
                    size: 1,
                    duration: sample_duration,
                    composition_offset: 0,
                    keyframe: true,
                    out_dts: 0,
                };
                count
            ],
        }
    }

    /// 提示長の換算が ffmpeg と同じ切り上げであること。
    #[test]
    fn presented_duration_rounds_up_like_ffmpeg() {
        let track = uniform_track(48000, 1536, 1024, 734, false);
        // 751616 - 1536 = 750080 ticks → 15626.67ms → 15627（実素材の ffmpeg 出力と同じ）。
        assert_eq!(presented_movie_duration(&track), 15627);
    }

    /// 最寄りに丸めると 1ms 短くなる境界でも、edit list がトラック末尾までを覆うこと。
    #[test]
    fn presented_duration_ceiling_covers_edit_list_end() {
        let cases = [
            // 240fps / 15360: 97・98 フレームは .166/.333ms 端数、96 フレームは整数。
            (15360, 0, 64, 97, 405, true),
            (15360, 0, 64, 98, 409, true),
            (15360, 0, 64, 96, 400, true),
            // 同じ 240fps でも timescale 90000 では 375 tick/フレーム。
            (90000, 0, 375, 97, 405, true),
            // 60fps / 15360: 95 フレームは 1583.333ms。
            (15360, 0, 256, 95, 1584, true),
            // AAC priming を除いた提示長 94432/48000s = 1967.333ms（実素材と同じ）。
            (48000, 1824, 1024, 94, 1968, false),
        ];
        for (timescale, media_time, sample_duration, count, expected, is_video) in cases {
            let track = uniform_track(timescale, media_time, sample_duration, count, is_video);
            assert_eq!(
                presented_movie_duration(&track),
                expected,
                "timescale={timescale} media_time={media_time} sample_duration={sample_duration} count={count}"
            );
        }
    }

    /// 音声の sgpd/sbgp が ffmpeg と同じバイト列であること（実素材の出力と照合済み）。
    #[test]
    fn roll_group_boxes_match_ffmpeg_layout() {
        let sgpd = roll_sgpd_box();
        assert_eq!(sgpd.payload.hex(), "01000000726f6c6c0000000200000001ffff");
        let sbgp = roll_sbgp_box(734);
        assert_eq!(
            sbgp.payload.hex(),
            "00000000726f6c6c00000001000002de00000001"
        );
    }

    trait Hex {
        fn hex(&self) -> String;
    }
    impl Hex for [u8] {
        fn hex(&self) -> String {
            self.iter().map(|b| format!("{b:02x}")).collect()
        }
    }
}
