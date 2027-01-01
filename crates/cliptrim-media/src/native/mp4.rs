//! MP4 のトップレベル走査とサンプルテーブル展開（ネイティブ経路の共通部）。
//!
//! ファイル全体をメモリーに載せず、`moov` ボックスと必要なサンプルだけを読む。

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use shiguredo_mp4::boxes::{FtypBox, MoovBox, SampleEntry, StblBox, TrakBox};
use shiguredo_mp4::{BoxHeader, BoxSize, BoxType, Decode, Either};

use crate::error::{MediaError, MediaResult};
use crate::native::fail_closed;

/// ftyp / moov として読み込む上限。壊れたサイズ指定で巨大な配列を作らない。
const MAX_HEADER_BOX_BYTES: u64 = 256 * 1024 * 1024;

/// MP4 のヘッダー部分（ftyp + moov）。
pub struct Mp4Header {
    pub ftyp: Option<FtypBox>,
    pub moov: MoovBox,
    /// moov ボックスの終了位置（ファイル先頭からのバイト）。
    pub moov_end: u64,
    pub file_size: u64,
}

/// moov ボックスだけを読んで解析する。見つからない・壊れている場合は
/// 「書き込み中・MP4 以外・壊れ」の可能性として fail-closed で失敗させる。
pub fn read_header(path: &Path) -> MediaResult<Mp4Header> {
    let mut file = std::fs::File::open(path).map_err(|error| {
        MediaError::input(format!(
            "ファイルを開けませんでした: {}（{error}）",
            path.display()
        ))
    })?;
    let file_size = file.metadata().map_err(MediaError::Io)?.len();

    let mut ftyp = None;
    let mut offset = 0u64;
    loop {
        let remaining = file_size
            .checked_sub(offset)
            .ok_or_else(|| fail_closed("トップレベルボックスの位置がファイル末尾を超えています"))?;
        if remaining < 16 {
            return Err(fail_closed(
                "moov ボックスが見つかりません（書き込み中か MP4 以外の可能性）",
            ));
        }
        file.seek(SeekFrom::Start(offset)).map_err(MediaError::Io)?;
        let mut head = [0u8; 32];
        let read = file.read(&mut head).map_err(MediaError::Io)?;
        if read < 8 {
            return Err(fail_closed(
                "トップレベルボックスを読めません（書き込み中か切り詰め）",
            ));
        }
        let (header, header_size) = match BoxHeader::decode(&head[..read]) {
            Ok(result) => result,
            Err(_) => return Err(fail_closed("トップレベルボックスが壊れています")),
        };
        let box_size = match header.box_size {
            BoxSize::U32(0) => file_size - offset,
            size => size.get(),
        };
        if box_size < header_size as u64 {
            return Err(fail_closed("トップレベルボックスのサイズが不正です"));
        }
        if box_size > remaining {
            return Err(fail_closed(
                "トップレベルボックスのサイズがファイル末尾を超えています（書き込み中か切り詰め）",
            ));
        }

        if header.box_type == BoxType::Normal(*b"ftyp") {
            if box_size > MAX_HEADER_BOX_BYTES {
                return Err(fail_closed("ftyp ボックスのサイズが大きすぎます"));
            }
            let mut payload = vec![0u8; box_size as usize];
            file.seek(SeekFrom::Start(offset)).map_err(MediaError::Io)?;
            file.read_exact(&mut payload).map_err(MediaError::Io)?;
            if let Ok((box_, _)) = FtypBox::decode(&payload) {
                ftyp = Some(box_);
            }
        } else if header.box_type == BoxType::Normal(*b"moov") {
            if box_size > MAX_HEADER_BOX_BYTES {
                return Err(fail_closed("moov ボックスのサイズが大きすぎます"));
            }
            let mut payload = vec![0u8; box_size as usize];
            file.seek(SeekFrom::Start(offset)).map_err(MediaError::Io)?;
            file.read_exact(&mut payload).map_err(MediaError::Io)?;
            let (moov, _) = MoovBox::decode(&payload).map_err(|error| {
                fail_closed(format!("moov ボックスを解析できません（{error}）"))
            })?;
            return Ok(Mp4Header {
                ftyp,
                moov,
                moov_end: offset + box_size,
                file_size,
            });
        }

        offset += box_size;
    }
}

/// サンプル表の割り当て上限（C# `Mp4SampleTableReader` と同じ値）。
/// 壊れた stsz で巨大な配列を作らないための fail-closed ガード。
const MAX_SAMPLES_PER_TRACK: usize = 50_000_000;
const MAX_TABLE_ALLOCATION_BYTES: u64 = 768 * 1024 * 1024;
const ESTIMATED_BYTES_PER_SAMPLE: u64 = 80;

/// 1 サンプルの情報（パケット索引のもとになる）。
#[derive(Debug, Clone, Copy)]
pub struct SampleInfo {
    /// デコード時刻（mdhd の timescale 単位）。
    pub dts: i64,
    /// 提示時刻（dts + composition offset）。
    pub pts: i64,
    /// 尺（timescale 単位）。
    pub duration: i64,
    /// ファイル先頭からのバイト位置。
    pub offset: i64,
    /// サンプルのバイト数。
    pub size: i64,
    /// stss 由来のキーフレーム印（stss 不在 = 全サンプル sync）。
    pub is_key: bool,
    /// elst の priming 領域に完全に入るサンプル（ffprobe の D 旗）。
    pub discard: bool,
    /// サンプル記述の 1-based インデックス（stsc 経由）。
    pub description_index: u32,
}

/// trak のサンプルテーブルを展開する。fail-closed 条件:
/// - stsz / stsc / stco の件数が合わない
/// - ctts v1 の負オフセット
/// - 複数のサンプル記述（stsc の description index が 1 以外・2 種以上）
/// - サンプル位置がファイルサイズを超える（書き込み中・切り詰め）
/// - 受理できない形の elst（[`elst_shift`] 参照）
///
/// `movie_timescale` は mvhd の timescale（elst の編集範囲をトラック長と照合するため）。
pub fn expand_samples(
    trak: &TrakBox,
    file_size: u64,
    movie_timescale: u64,
) -> MediaResult<Vec<SampleInfo>> {
    let stbl = &trak.mdia_box.minf_box.stbl_box;
    let count = sample_count(&stbl.stsz_box);
    if count == 0 {
        return Ok(Vec::new());
    }
    // 壊れた stsz（サンプル数だけ大きい入力）で巨大な配列を作らない。
    // C# `Mp4SampleTableReader` と同じ 3 条件で fail-closed。
    if count > MAX_SAMPLES_PER_TRACK
        || count as u64 > file_size
        || count as u64 * ESTIMATED_BYTES_PER_SAMPLE > MAX_TABLE_ALLOCATION_BYTES
    {
        return Err(fail_closed(format!(
            "サンプル数が異常です（stsz={count}, file={file_size}）"
        )));
    }

    // 時間軸（stts → dts と duration）
    let mut dts = Vec::with_capacity(count);
    let mut durations = Vec::with_capacity(count);
    let mut cursor = 0i64;
    for entry in &stbl.stts_box.entries {
        let entry_count = entry.sample_count as usize;
        if dts
            .len()
            .checked_add(entry_count)
            .is_none_or(|total| total > count)
        {
            return Err(fail_closed(format!(
                "stts のサンプル数が stsz を超えています（stsz={count}）"
            )));
        }
        for _ in 0..entry_count {
            dts.push(cursor);
            durations.push(i64::from(entry.sample_delta));
            cursor = cursor
                .checked_add(i64::from(entry.sample_delta))
                .ok_or_else(|| fail_closed("DTS が時刻の上限を超えます"))?;
        }
    }
    if dts.len() != count {
        return Err(fail_closed(format!(
            "stts のサンプル数が一致しません（stsz={count}, stts={}）",
            dts.len()
        )));
    }

    // 合成オフセット（ctts）。v1 で負のオフセットがあれば fail-closed。
    let mut pts: Vec<i64> = dts.clone();
    if let Some(ctts) = &stbl.ctts_box {
        let mut offsets = Vec::with_capacity(count);
        for entry in &ctts.entries {
            if ctts.version == 1 && entry.sample_offset < 0 {
                return Err(fail_closed("ctts v1 の負の合成オフセットは未検証です"));
            }
            let entry_count = entry.sample_count as usize;
            if offsets
                .len()
                .checked_add(entry_count)
                .is_none_or(|total| total > count)
            {
                return Err(fail_closed(format!(
                    "ctts のサンプル数が stsz を超えています（stsz={count}）"
                )));
            }
            for _ in 0..entry_count {
                offsets.push(entry.sample_offset);
            }
        }
        if offsets.len() != count {
            return Err(fail_closed(format!(
                "ctts のサンプル数が一致しません（stsz={count}, ctts={}）",
                offsets.len()
            )));
        }
        for (pts, offset) in pts.iter_mut().zip(offsets.iter()) {
            *pts = pts
                .checked_add(*offset)
                .ok_or_else(|| fail_closed("PTS が時刻の上限を超えます"))?;
        }
    }

    // キーフレーム集合（stss は 1-based サンプル番号）。stss 不在は
    // 「全サンプルが sync sample」（音声など。ffprobe は全パケットに K を付ける）。
    let key_samples: Option<std::collections::HashSet<u32>> = stbl.stss_box.as_ref().map(|stss| {
        stss.sample_numbers
            .iter()
            .map(|number| number.get())
            .collect()
    });

    // 位置・サイズ（stsc × stco/co64 × stsz）。
    let entries = &stbl.stsc_box.entries;
    if entries
        .first()
        .is_none_or(|entry| entry.first_chunk.get() != 1)
        || entries
            .windows(2)
            .any(|pair| pair[0].first_chunk >= pair[1].first_chunk)
    {
        return Err(fail_closed(
            "stsc は先頭チャンク 1 から昇順でなければなりません",
        ));
    }
    let chunk_offsets = chunk_offsets(stbl);
    if chunk_offsets.is_empty() {
        return Err(fail_closed("chunk offset（stco/co64）がありません"));
    }
    let mut samples = Vec::with_capacity(count);
    let mut sample_index = 0usize;
    let mut stsc_index = 0usize;
    for (chunk_index, &chunk_offset) in chunk_offsets.iter().enumerate() {
        // このチャンクに適用される stsc エントリを進める。
        while stsc_index + 1 < stbl.stsc_box.entries.len()
            && (chunk_index as u32 + 1) >= stbl.stsc_box.entries[stsc_index + 1].first_chunk.get()
        {
            stsc_index += 1;
        }
        let stsc = &stbl.stsc_box.entries[stsc_index];
        let per_chunk = stsc.sample_per_chunk as usize;
        let description_index = stsc.sample_description_index.get();

        let mut offset = chunk_offset as i64;
        for _ in 0..per_chunk {
            if sample_index >= count {
                break;
            }
            let size = sample_size(&stbl.stsz_box, sample_index);
            let end = offset.saturating_add(size);
            if end as u64 > file_size {
                return Err(fail_closed(
                    "サンプル位置がファイル末尾を超えています（書き込み中か切り詰め）",
                ));
            }
            samples.push(SampleInfo {
                dts: dts[sample_index],
                pts: pts[sample_index],
                duration: durations[sample_index],
                offset,
                size,
                is_key: key_samples
                    .as_ref()
                    .map(|keys| keys.contains(&(sample_index as u32 + 1)))
                    .unwrap_or(true),
                discard: false,
                description_index,
            });
            offset += size;
            sample_index += 1;
        }
    }
    if samples.len() != count {
        return Err(fail_closed(format!(
            "stsc/stco の展開でサンプル数が一致しません（stsz={count}, 展開={}）",
            samples.len()
        )));
    }

    // stsc が複数のサンプル記述を指す入力は未検証とする（初版は単一記述のみ）。
    if samples.iter().any(|s| s.description_index != 1) {
        return Err(fail_closed("複数のサンプル記述を使う入力は未検証です"));
    }

    // elst（edit list）を ffprobe と同じく時刻シフトとして適用する。
    // シフト後に区間全体が 0 より前に終わるサンプル（priming）は ffprobe の
    // D（discard）旗と同じ扱いにする。
    let last_dts = samples.last().map(|s| s.dts).unwrap_or(0);
    let shift = elst_shift(trak, movie_timescale, last_dts)?;
    if shift != 0 {
        for sample in &mut samples {
            sample.dts = sample
                .dts
                .checked_sub(shift)
                .ok_or_else(|| fail_closed("DTS overflow"))?;
            sample.pts = sample
                .pts
                .checked_sub(shift)
                .ok_or_else(|| fail_closed("PTS overflow"))?;
            sample.discard = sample.dts.saturating_add(sample.duration) <= 0;
        }
    }

    Ok(samples)
}

/// stsz の総サンプル数。
pub fn sample_count(stsz: &shiguredo_mp4::boxes::StszBox) -> usize {
    match stsz {
        shiguredo_mp4::boxes::StszBox::Fixed { sample_count, .. } => *sample_count as usize,
        shiguredo_mp4::boxes::StszBox::Variable { entry_sizes } => entry_sizes.len(),
    }
}

fn sample_size(stsz: &shiguredo_mp4::boxes::StszBox, index: usize) -> i64 {
    match stsz {
        shiguredo_mp4::boxes::StszBox::Fixed { sample_size, .. } => i64::from(sample_size.get()),
        shiguredo_mp4::boxes::StszBox::Variable { entry_sizes } => {
            i64::from(entry_sizes.get(index).copied().unwrap_or(0))
        }
    }
}

fn chunk_offsets(stbl: &StblBox) -> Vec<u64> {
    match &stbl.stco_or_co64_box {
        Either::A(stco) => stco.chunk_offsets.iter().map(|&o| u64::from(o)).collect(),
        Either::B(co64) => co64.chunk_offsets.clone(),
    }
}

/// elst（edit list）を読み、ffprobe と同じ提示シフト量を返す
/// （戻り値は pts/dts から引く値。trak の timescale 単位）。
///
/// 受理できるのは「1 件・media_rate=1.0・media_time>=0・編集範囲が全パケットの
/// 開始位置をカバーする」形だけ（OBS 録画の media_time=0 や、AAC priming スキップの
/// media_time=1024 を含む。最終パケットの末尾が編集範囲を跨ぐのは ffprobe と同じく許容）。
/// ReLive の音声先頭の空編集は、続く編集が全サンプルを保持するときだけ遅延として扱う。
pub fn elst_shift(trak: &TrakBox, movie_timescale: u64, last_sample_dts: i64) -> MediaResult<i64> {
    let Some(elst) = trak
        .edts_box
        .as_ref()
        .and_then(|edts| edts.elst_box.as_ref())
    else {
        return Ok(0);
    };
    if elst.entries.is_empty() {
        return Ok(0);
    }
    let (entry, delay) = match elst.entries.as_slice() {
        [entry] => (entry, 0),
        [gap, entry]
            if handler_type(trak) == *b"soun"
                && gap.media_time == -1
                && gap.media_rate.integer == 1
                && gap.media_rate.fraction == 0
                && entry.media_time == 0
                && entry.edit_duration > 0
                && movie_timescale > 0 =>
        {
            let scale = u128::from(movie_timescale);
            let ticks =
                u128::from(gap.edit_duration) * u128::from(trak.mdia_box.mdhd_box.timescale.get());
            (
                entry,
                i64::try_from((ticks + scale / 2) / scale)
                    .map_err(|_| fail_closed("audio delay overflow"))?,
            )
        }
        _ => return Err(fail_closed("未対応の複数編集です")),
    };
    if entry.media_time < 0 {
        return Err(fail_closed(
            "edit list（elst）の空編集を含む入力は未検証です",
        ));
    }
    // media_rate は 16.16 固定小数。1.0 以外（逆再生・倍速）は未検証。
    if entry.media_rate.integer != 1 || entry.media_rate.fraction != 0 {
        return Err(fail_closed(
            "edit list（elst）の再生レート変換を含む入力は未検証です",
        ));
    }
    // シフト後の開始位置が編集範囲を超えるパケットは ffmpeg が出力しないため、
    // 索引が一致しなくなる → fail-closed。dts は単調増加なので最終サンプルの
    // シフト後開始を movie タイムスケールに換算して比較すれば十分
    // （負になる先頭の priming 領域は ffprobe も discard 付きで出力するので許容）。
    if entry.edit_duration != 0 {
        let track_timescale = u64::from(trak.mdia_box.mdhd_box.timescale.get());
        let shifted_last = last_sample_dts - entry.media_time;
        if movie_timescale > 0 && track_timescale > 0 && shifted_last > 0 {
            let covered = (shifted_last as u128 * movie_timescale as u128)
                < (entry.edit_duration as u128 * track_timescale as u128);
            if !covered {
                return Err(fail_closed(
                    "edit list（elst）の編集範囲が全パケットをカバーしていません",
                ));
            }
        }
    }
    if last_sample_dts.checked_add(delay).is_none() {
        return Err(fail_closed("音声の開始遅延が時刻の上限を超えます"));
    }
    Ok(entry.media_time - delay)
}

/// stsd の最初のサンプル記述を返す。空なら None。
pub fn first_sample_entry(trak: &TrakBox) -> Option<&SampleEntry> {
    trak.mdia_box.minf_box.stbl_box.stsd_box.entries.first()
}

/// hdlr のハンドラー種別（"vide" / "soun" など）。
pub fn handler_type(trak: &TrakBox) -> [u8; 4] {
    trak.mdia_box.hdlr_box.handler_type
}

/// `colr` ボックス（nclx）をサンプル記述の子ボックスから探して読む。
/// 見つからなければ None。
pub fn read_colr(trak: &TrakBox) -> Option<ColrInfo> {
    let entry = first_sample_entry(trak)?;
    let unknowns: &[shiguredo_mp4::boxes::UnknownBox] = match entry {
        SampleEntry::Hev1(b) => &b.unknown_boxes,
        SampleEntry::Hvc1(b) => &b.unknown_boxes,
        SampleEntry::Avc1(b) => &b.unknown_boxes,
        SampleEntry::Mp4a(_) => return None,
        _ => return None,
    };
    for unknown in unknowns {
        if unknown.box_type == BoxType::Normal(*b"colr") && unknown.payload.len() >= 10 {
            let p = &unknown.payload;
            let colour_type = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
            if colour_type != u32::from_be_bytes(*b"nclx") {
                return None;
            }
            let primaries = u16::from_be_bytes([p[4], p[5]]);
            let transfer = u16::from_be_bytes([p[6], p[7]]);
            let matrix = u16::from_be_bytes([p[8], p[9]]);
            let full_range = p.get(10).map(|b| b & 0x80 != 0).unwrap_or(false);
            return Some(ColrInfo {
                primaries,
                transfer,
                matrix,
                full_range,
            });
        }
    }
    None
}

/// nclx の4フィールド。
#[derive(Debug, Clone, Copy)]
pub struct ColrInfo {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
}

/// fourcc を表示用文字列にする（"hev1" など）。
pub fn fourcc(bytes: [u8; 4]) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}
