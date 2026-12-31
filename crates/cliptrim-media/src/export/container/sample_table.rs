//! MP4 の moov にあるサンプル表（stts / ctts / stsz / stsc / stco・co64 / stss）を
//! 直接読み、圧縮パケット列を組み立てる（C# `Mp4SampleTableReader.cs` の移植）。
//!
//! 検証で元動画のパケット列が要るのは「payload の格納位置・サイズ・PTS」だけで、
//! `ffprobe -show_packets` はそのために全 payload（実素材で 2.38GB）を read してしまう。
//! サンプル表は moov（数 MiB）だけなので、ここを直接読むと桁が変わる。
//!
//! 読めない・想定外の構造（編集情報あり・fragmented・sample description が複数・
//! 表の整合が取れない）では `None` を返し、呼び出し側は ffprobe 経路へ戻す。
//! 間違った表を黙って使わないための安全側の設計。
//!
//! 読み取りは R3 の native（shiguredo_mp4）でデコードした moov を使い、
//! C# と同じ fail-closed 条件を stsd/stsc/stsz/位置の整合へ適用する。
//! C# と違い、ここでは elst の提示シフトをサンプルへ適用しない
//! （編集情報は [`Mp4SampleTrack::edit_list`] に残し、`has_no_op_edit_list` で判定する）。

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use shiguredo_mp4::boxes::{MoovBox, StszBox, TrakBox};
use shiguredo_mp4::{BoxHeader, BoxSize, BoxType, Decode, Either};

use crate::native::mp4::{fourcc, handler_type};

/// moov として読み込む上限。これを超えるファイルは ffprobe 経路へ回す。
const MAX_MOOV_BYTES: u64 = 256 * 1024 * 1024;

/// サンプル数の上限（壊れた表で巨大な配列を作らないため）。
const MAX_SAMPLES_PER_TRACK: u64 = 50_000_000;

/// サンプル表の展開に割り当てる上限。これを超える表は ffprobe 経路へ回す。
const MAX_TABLE_ALLOCATION_BYTES: u64 = 768 * 1024 * 1024;

/// サンプル1件あたりの展開サイズ（配列4本とエントリ列の概算）。
const ESTIMATED_BYTES_PER_SAMPLE: u64 = 80;

/// MP4 のサンプル1件（圧縮 payload の格納位置と時刻。C# `Mp4SampleEntry`）。
#[derive(Debug, Clone, Copy)]
pub struct Mp4SampleEntry {
    pub pts: i64,
    pub dts: i64,
    pub duration: i32,
    pub position: i64,
    pub size: i32,
    pub is_key: bool,
}

/// MP4 の編集情報（edts/elst）1件。提示範囲を決める（C# `Mp4EditListEntry`）。
/// `media_rate` は 16.16 固定小数を int32 で保持する（1.0 は 65536）。
#[derive(Debug, Clone, Copy)]
pub struct Mp4EditListEntry {
    pub segment_duration: i64,
    pub media_time: i64,
    pub media_rate: i32,
}

/// MP4 のトラック1本分のサンプル表（C# `Mp4SampleTrack`）。
///
/// サンプルは構造体配列で持つ。レコードのリストにすると、長尺録画で
/// 「サンプル表」と「照合用のパケット列」が同時に実体化されメモリが二重になる。
#[derive(Debug)]
pub struct Mp4SampleTrack {
    pts: Vec<i64>,
    dts: Vec<i64>,
    durations: Vec<i32>,
    positions: Vec<i64>,
    sizes: Option<Vec<i32>>,
    uniform_size: i32,
    sync: Option<Vec<bool>>,
    pub handler_type: String,
    pub time_scale: i64,
    pub edit_list: Vec<Mp4EditListEntry>,
}

impl Mp4SampleTrack {
    pub fn has_edit_list(&self) -> bool {
        !self.edit_list.is_empty()
    }

    /// サンプルの数。
    pub fn sample_count(&self) -> usize {
        self.pts.len()
    }

    /// 指定した番目（0 始まり）のサンプル。
    pub fn sample_at(&self, ordinal: usize) -> Mp4SampleEntry {
        Mp4SampleEntry {
            pts: self.pts[ordinal],
            dts: self.dts[ordinal],
            duration: self.durations[ordinal],
            position: self.positions[ordinal],
            size: self.size_at(ordinal),
            is_key: self.is_key_at(ordinal),
        }
    }

    /// 最後のサンプル。
    pub fn last_sample(&self) -> Mp4SampleEntry {
        self.sample_at(self.sample_count() - 1)
    }

    /// payload の大きさ。固定サイズのときは配列を持たない。
    pub fn size_at(&self, ordinal: usize) -> i32 {
        match &self.sizes {
            None => self.uniform_size,
            Some(sizes) => sizes[ordinal],
        }
    }

    /// キーフレームか。stss が無いときは全部キーフレーム。
    pub fn is_key_at(&self, ordinal: usize) -> bool {
        match &self.sync {
            None => true,
            Some(sync) => sync[ordinal],
        }
    }
}

/// MP4 のサンプル表（moov から読んだもの。C# `Mp4SampleTable`）。
#[derive(Debug)]
pub struct Mp4SampleTable {
    pub tracks: Vec<Arc<Mp4SampleTrack>>,
    /// mvhd の timescale。編集情報の segment_duration の単位。
    pub movie_time_scale: i64,
}

impl Mp4SampleTable {
    pub fn video_tracks(&self) -> Vec<Arc<Mp4SampleTrack>> {
        self.tracks
            .iter()
            .filter(|track| track.handler_type == "vide")
            .cloned()
            .collect()
    }

    pub fn audio_tracks(&self) -> Vec<Arc<Mp4SampleTrack>> {
        self.tracks
            .iter()
            .filter(|track| track.handler_type == "soun")
            .cloned()
            .collect()
    }

    /// 編集情報が提示範囲を変えないか
    /// （1 件で media_time=0・rate=1・長さがトラック全体以上）。
    /// これを満たすときだけサンプル表のパケット列を ffprobe の既定のパケット列と
    /// 同じものとして扱う。
    pub fn has_no_op_edit_list(&self, track: &Mp4SampleTrack) -> bool {
        if track.edit_list.is_empty() {
            return true;
        }
        if track.edit_list.len() != 1 {
            return false;
        }
        let entry = track.edit_list[0];
        if entry.media_time != 0 || entry.media_rate != 65_536 {
            return false;
        }
        if entry.segment_duration == 0 {
            return true;
        }
        if self.movie_time_scale <= 0 || track.time_scale <= 0 || track.sample_count() == 0 {
            return false;
        }
        let last = track.last_sample();
        let track_ticks = last.dts + i64::from(last.duration);
        let in_movie_scale =
            (track_ticks as i128 * self.movie_time_scale as i128 + track.time_scale as i128 - 1)
                / track.time_scale as i128;
        i128::from(entry.segment_duration) >= in_movie_scale
    }
}

/// MP4 のサンプル表を読む。読めない場合は `None`。
pub fn try_read(path: &str) -> Option<Mp4SampleTable> {
    try_read_inner(path, false).ok().flatten()
}

/// 音声の先頭だけに空編集がある場合、索引と同じ提示時刻で照合する。
pub(crate) fn try_read_with_delay(path: &str) -> Option<Mp4SampleTable> {
    try_read_inner(path, true).ok().flatten()
}

fn try_read_inner(path: &str, apply_delay: bool) -> std::io::Result<Option<Mp4SampleTable>> {
    let mut file = std::fs::File::open(path)?;
    let file_length = file.metadata()?.len() as i64;
    if file_length < 8 {
        return Ok(None);
    }

    // C# `ReadMoov`: トップレベルを辿って moov の中身を読む。moof があれば None。
    let Some(moov) = read_moov(&mut file, file_length)? else {
        return Ok(None);
    };

    let movie_time_scale = i64::from(moov.mvhd_box.timescale.get());
    let mut tracks = Vec::new();
    for trak in &moov.trak_boxes {
        let Some(mut track) = build_track(trak, file_length) else {
            return Ok(None);
        };
        if apply_delay && track.edit_list.len() == 2 {
            let Ok(shift) = crate::native::mp4::elst_shift(
                trak,
                movie_time_scale as u64,
                track.last_sample().dts,
            ) else {
                return Ok(None);
            };
            for tick in track.pts.iter_mut().chain(&mut track.dts) {
                let Some(value) = tick.checked_sub(shift) else {
                    return Ok(None);
                };
                *tick = value;
            }
            track.edit_list.clear();
        }
        tracks.push(Arc::new(track));
    }

    if tracks.is_empty() {
        return Ok(None);
    }
    Ok(Some(Mp4SampleTable {
        tracks,
        movie_time_scale,
    }))
}

/// トップレベルのボックスを辿って moov をデコードする。moof があれば fragmented
/// として扱わず `None`。
fn read_moov(file: &mut std::fs::File, file_length: i64) -> std::io::Result<Option<MoovBox>> {
    let mut position = 0i64;
    let mut guard = 0;
    let mut head = [0u8; 32];
    while position + 8 <= file_length && {
        guard += 1;
        guard < 100_000
    } {
        file.seek(SeekFrom::Start(position as u64))?;
        let read = file.read(&mut head)?;
        if read < 8 {
            return Ok(None);
        }
        let Ok((header, mut header_size)) = BoxHeader::decode(&head[..read]) else {
            return Ok(None);
        };
        let mut box_size: u64 = match header.box_size {
            BoxSize::U32(size) => u64::from(size),
            BoxSize::U64(large) => {
                header_size = 16;
                if large > u64::from(u32::MAX) {
                    // 64bit size の大きなボックス（mdat）はヘッダーだけ読んで飛ばす。
                    let big_end = position.saturating_add(large as i64);
                    if big_end <= position || big_end > file_length {
                        return Ok(None);
                    }
                    position = big_end;
                    continue;
                }
                large
            }
        };
        if box_size == 0 {
            box_size = (file_length - position).max(0) as u64;
        }
        if box_size < header_size as u64 {
            return Ok(None);
        }
        let box_end = (position as u64 + box_size).min(file_length as u64);
        if header.box_type == BoxType::Normal(*b"moof") {
            return Ok(None);
        }
        if header.box_type == BoxType::Normal(*b"moov") {
            let box_length = box_end - position as u64;
            if box_length <= header_size as u64 || box_length > MAX_MOOV_BYTES {
                return Ok(None);
            }
            // `MoovBox::decode` はヘッダー込みのボックス全体を受け取る。
            let mut data = vec![0u8; box_length as usize];
            file.seek(SeekFrom::Start(position as u64))?;
            file.read_exact(&mut data)?;
            let (moov, _) = MoovBox::decode(&data)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
            return Ok(Some(moov));
        }
        if box_end <= position as u64 {
            return Ok(None);
        }
        position = box_end as i64;
    }
    Ok(None)
}

/// C# `TryParseTrack`: 1 トラック分のサンプル表を組み立てる。
/// 整合が取れない・想定外なら `None`（fail-closed）。
fn build_track(trak: &TrakBox, file_length: i64) -> Option<Mp4SampleTrack> {
    let time_scale = i64::from(trak.mdia_box.mdhd_box.timescale.get());
    let handler = fourcc(handler_type(trak));

    let mut edit_list = Vec::new();
    if let Some(elst) = trak
        .edts_box
        .as_ref()
        .and_then(|edts| edts.elst_box.as_ref())
    {
        for entry in &elst.entries {
            // 16.16 固定小数を C# と同じ int32 に戻す。
            let media_rate =
                (i32::from(entry.media_rate.integer) << 16) | i32::from(entry.media_rate.fraction);
            edit_list.push(Mp4EditListEntry {
                segment_duration: entry.edit_duration as i64,
                media_time: entry.media_time,
                media_rate,
            });
        }
    }

    let stbl = &trak.mdia_box.minf_box.stbl_box;
    let samples = build_samples(stbl, file_length)?;

    Some(Mp4SampleTrack {
        pts: samples.pts,
        dts: samples.dts,
        durations: samples.durations,
        positions: samples.positions,
        sizes: samples.sizes,
        uniform_size: samples.uniform_size,
        sync: samples.sync,
        handler_type: handler,
        time_scale,
        edit_list,
    })
}

/// C# `SampleData` の展開結果。
struct SampleData {
    pts: Vec<i64>,
    dts: Vec<i64>,
    durations: Vec<i32>,
    positions: Vec<i64>,
    sizes: Option<Vec<i32>>,
    uniform_size: i32,
    sync: Option<Vec<bool>>,
}

/// C# `BuildSamples`: stbl から構造体配列のサンプル表を作る。
/// elst は適用しない（C# と同じく生の dts/pts を保持する）。
fn build_samples(stbl: &shiguredo_mp4::boxes::StblBox, file_length: i64) -> Option<SampleData> {
    // stsd: sample description は 1 種類だけを前提にする。
    if stbl.stsd_box.entries.len() != 1 {
        return None;
    }

    let sample_count = match &stbl.stsz_box {
        StszBox::Fixed { sample_count, .. } => u64::from(*sample_count),
        StszBox::Variable { entry_sizes } => entry_sizes.len() as u64,
    };
    if sample_count == 0 || sample_count > MAX_SAMPLES_PER_TRACK {
        return None;
    }
    // 壊れた表が巨大なサンプル数を主張しても、巨大な配列を作らないようにする。
    // サンプル1件はファイル中に最低1バイト必要なので、ファイル長で上限を掛ける。
    if sample_count as i64 > file_length
        || sample_count * ESTIMATED_BYTES_PER_SAMPLE > MAX_TABLE_ALLOCATION_BYTES
    {
        return None;
    }
    let count = sample_count as usize;

    let (sizes, uniform_size): (Option<Vec<i32>>, i32) = match &stbl.stsz_box {
        StszBox::Fixed { sample_size, .. } => (None, sample_size.get() as i32),
        StszBox::Variable { entry_sizes } => (
            Some(
                entry_sizes
                    .iter()
                    .map(|&s| i32::try_from(s).ok())
                    .collect::<Option<Vec<_>>>()?,
            ),
            0,
        ),
    };
    if sizes.is_none() && uniform_size <= 0 {
        return None;
    }

    if stbl.stsc_box.entries.is_empty() {
        return None;
    }
    // stsc の先頭は chunk 1 をカバーしていること。
    if stbl.stsc_box.entries[0].first_chunk.get() != 1 {
        return None;
    }

    let chunk_offsets: Vec<i64> = match &stbl.stco_or_co64_box {
        Either::A(stco) => stco.chunk_offsets.iter().map(|&o| i64::from(o)).collect(),
        Either::B(co64) => co64
            .chunk_offsets
            .iter()
            .map(|&o| i64::try_from(o).ok())
            .collect::<Option<Vec<_>>>()?,
    };
    if chunk_offsets.is_empty() {
        return None;
    }
    for offset in &chunk_offsets {
        if *offset < 0 || *offset > file_length {
            return None;
        }
    }

    // 時間列（stts → dts と duration）。
    let mut durations = Vec::with_capacity(count);
    let mut dts_values = Vec::with_capacity(count);
    let mut dts: i64 = 0;
    for entry in &stbl.stts_box.entries {
        for _ in 0..entry.sample_count {
            if dts_values.len() >= count {
                return None;
            }
            durations.push(i32::try_from(entry.sample_delta).ok()?);
            dts_values.push(dts);
            dts = dts.checked_add(i64::from(entry.sample_delta))?;
        }
    }
    if dts_values.len() != count {
        return None;
    }

    // 提示 PTS は DTS + composition offset。composition が無いときは DTS そのもの。
    let pts_values: Vec<i64> = match &stbl.ctts_box {
        None => dts_values.clone(),
        Some(ctts) => {
            let mut composition = vec![0i64; count];
            let mut index = 0usize;
            for entry in &ctts.entries {
                for _ in 0..entry.sample_count {
                    if index >= count {
                        return None;
                    }
                    composition[index] = entry.sample_offset;
                    index += 1;
                }
            }
            // C# と同じ条件: 0 件（全部 0）か全サンプル分だけ許す。
            if index != 0 && index != count {
                return None;
            }
            dts_values
                .iter()
                .zip(composition.iter())
                .map(|(d, o)| d.checked_add(*o))
                .collect::<Option<Vec<_>>>()?
        }
    };

    // 位置・サイズ（stsc × stco/co64 × stsz）。
    let mut positions = vec![0i64; count];
    let mut sample_index = 0usize;
    let mut stsc_index = 0usize;
    for (chunk_index, &chunk_offset) in chunk_offsets.iter().enumerate() {
        if sample_index >= count {
            break;
        }
        let chunk_number = chunk_index as u32 + 1;
        while stsc_index + 1 < stbl.stsc_box.entries.len()
            && stbl.stsc_box.entries[stsc_index + 1].first_chunk.get() <= chunk_number
        {
            stsc_index += 1;
        }
        let entry = &stbl.stsc_box.entries[stsc_index];
        let per_chunk = entry.sample_per_chunk as usize;
        // sample description は 1 種類だけを前提にする（複数あるファイルは高速経路を使わない）。
        if entry.sample_description_index.get() != 1 {
            return None;
        }
        if per_chunk == 0 {
            return None;
        }
        let mut offset = chunk_offset;
        for _ in 0..per_chunk {
            if sample_index >= count {
                break;
            }
            positions[sample_index] = offset;
            let size = match &sizes {
                None => uniform_size,
                Some(list) => list[sample_index],
            };
            if size <= 0 {
                return None;
            }
            offset = offset.checked_add(i64::from(size))?;
            sample_index += 1;
        }
    }
    if sample_index != count {
        return None;
    }

    for index in 0..count {
        let size = match &sizes {
            None => uniform_size,
            Some(list) => list[index],
        };
        if positions[index] < 0 || positions[index].checked_add(i64::from(size))? > file_length {
            return None;
        }
    }

    // stss が無いときは全部キーフレーム。配列を持たない。
    let sync = stbl.stss_box.as_ref().map(|stss| {
        let mut flags = vec![false; count];
        let key_set: HashSet<u32> = stss.sample_numbers.iter().map(|n| n.get()).collect();
        for ordinal in key_set {
            if ordinal >= 1 && ordinal as usize <= count {
                flags[ordinal as usize - 1] = true;
            }
        }
        flags
    });

    Some(SampleData {
        pts: pts_values,
        dts: dts_values,
        durations,
        positions,
        sizes,
        uniform_size,
        sync,
    })
}
