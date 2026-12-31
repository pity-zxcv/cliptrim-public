//! 出力ファイルのパケット列をネイティブに読む（ffprobe `-show_packets` の代替。
//! docs/rust-migration-research.md §2。検証の ffprobe 依存を減らす段階）。
//!
//! 物理格納（`-ignore_editlist 1` 相当）と提示内容（編集情報適用後）の両方を
//! moov のサンプル表から組み立てる。提示側のセマンティクスは ffprobe（mov.c）に
//! 合わせる:
//!
//! - 提示 pts/dts = 物理 pts/dts - elst の media_time
//! - 先頭パケットに `skip_samples = media_time - 先頭の物理 pts`（正のときだけ）
//! - パケットの終端が media_time 以下なら discard（flags の `D`）
//!
//! 前提が合わない（サンプル表を読めない・複数編集・media_rate が 1.0 でないなど）
//! 場合は `None` を返し、呼び出し側は ffprobe 経路へ戻る。

use crate::export::packets::ExportPacket;
use crate::export::sample_table::{self, Mp4SampleTrack};

/// 出力ファイルのパケット列を読む。`ignore_edit_list` が true なら物理格納、
/// false なら提示内容（ffprobe 既定相当）。
pub fn try_read_packets(path: &str, ignore_edit_list: bool) -> Option<Vec<ExportPacket>> {
    let table = if ignore_edit_list {
        sample_table::try_read(path)
    } else {
        sample_table::try_read_with_delay(path)
    }?;
    let mut packets = Vec::new();
    for (stream_index, track) in table.tracks.iter().enumerate() {
        // 提示側の編集情報。物理側や編集情報が無いトラックはそのまま。
        let media_time = if ignore_edit_list {
            0
        } else {
            edit_list_media_time(track)?
        };
        append_track_packets(&mut packets, stream_index as i32, track, media_time);
    }
    // ffprobe はインタリーブ順（demux 順）で返す。ClipTrim が書く MP4 は
    // ファイル位置順がそのままデコード時刻でインタリーブされているので、
    // 位置で並べると同じ並びになる。
    packets.sort_by_key(|packet| packet.position);
    Some(packets)
}

/// 単一編集の media_time を返す。表せない構造なら None（ffprobe 経路へ戻す）。
fn edit_list_media_time(track: &Mp4SampleTrack) -> Option<i64> {
    if track.edit_list.is_empty() {
        return Some(0);
    }
    if track.edit_list.len() != 1 {
        return None;
    }
    let entry = track.edit_list[0];
    // media_rate は 16.16 固定小数で 1.0 は 65536。それ以外は提示の写像が変わる。
    if entry.media_rate != 65536 || entry.media_time < 0 {
        return None;
    }
    Some(entry.media_time)
}

/// 1 トラック分のパケットを追加する。`media_time` は提示側のずらし量（物理側は 0）。
fn append_track_packets(
    packets: &mut Vec<ExportPacket>,
    stream_index: i32,
    track: &Mp4SampleTrack,
    media_time: i64,
) {
    let count = track.sample_count();
    let first_raw_pts = if count > 0 { track.sample_at(0).pts } else { 0 };
    // ffprobe（mov.c）の skip_samples: 編集の切れ目が先頭パケットの途中に
    // 落ちるとき、そのパケットに付く先頭の非提示サンプル数。
    let skip_samples = (media_time - first_raw_pts).max(0) as i32;

    for ordinal in 0..count {
        let sample = track.sample_at(ordinal);
        let pts = sample.pts - media_time;
        let dts = sample.dts - media_time;
        // 終端が編集の切れ目以下のパケットは提示に寄与しないので discard。
        let discard = media_time > 0 && sample.pts + i64::from(sample.duration) <= media_time;
        let mut flags = ['_'; 3];
        if sample.is_key {
            flags[0] = 'K';
        }
        if discard {
            flags[1] = 'D';
        }
        packets.push(ExportPacket {
            stream_index,
            pts,
            dts,
            duration: i64::from(sample.duration),
            position: sample.position,
            size: sample.size,
            flags: flags.iter().collect(),
            data_hash: None,
            skip_samples: if ordinal == 0 { skip_samples } else { 0 },
        });
    }
}
