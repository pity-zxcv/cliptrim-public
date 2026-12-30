//! 保存するパケット区間の決定（C# `PacketSelection`、internal）。
//! `ExportPlanBuilder` と `CapacityEstimator` で同じ選択規則を共有する。
//!
//! 映像: [start_pts, end_pts_exclusive) の PTS を持つ連続 ordinal。
//! 音声: 映像区間と重なる完全な access unit（開始に重なる先行 unit を含む）と、
//! 復号準備用の直前1パケット。time_base の異なる比較は i128 の交差乗算で行い、
//! 丸め誤差を入れない。
use crate::{packets::PacketTrack, time::TimeBase};
use std::cmp::Ordering;

/// 映像の連続区間 `(first_ordinal, count)`。空なら None。start_pts 等は映像 time_base。
/// （C# は `(-1, 0)` センチネル。）
pub(crate) fn video_range(
    video: &PacketTrack,
    start_pts: i64,
    end_pts_exclusive: i64,
) -> Option<(usize, usize)> {
    if video.is_empty() || end_pts_exclusive <= start_pts {
        return None;
    }
    let first = video.first_index_at_or_after(start_pts);
    let after_last = video.first_index_at_or_after(end_pts_exclusive);
    if after_last > first {
        Some((first, after_last - first))
    } else {
        None
    }
}

/// 音声の連続区間。映像区間と重なる完全な access unit を返す。空なら None。
/// start_pts と end_pts_exclusive は映像 time_base、比較は音声 time_base との
/// 交差乗算で行う。
pub(crate) fn audio_range(
    audio: &PacketTrack,
    start_pts: i64,
    end_pts_exclusive: i64,
    video_time_base: TimeBase,
) -> Option<(usize, usize)> {
    let packets = audio.packets();
    if packets.is_empty() || end_pts_exclusive <= start_pts {
        return None;
    }
    let audio_time_base = audio.time_base();

    // PTS が start 以上の最初の unit。
    let mut first =
        lower_bound_at_or_after_pts(packets, start_pts, audio_time_base, video_time_base);
    // 開始に重なる先行 unit を完全な access unit として含める（technical-spec §7-1）。
    while first > 0
        && ends_after(
            &packets[first - 1],
            start_pts,
            audio_time_base,
            video_time_base,
        )
    {
        first -= 1;
    }
    // 終了より前に開始する unit を最後まで含める（終了に重なる unit も完全に保持する）。
    let mut last = first;
    while last < packets.len()
        && starts_before(
            packets[last].pts,
            end_pts_exclusive,
            audio_time_base,
            video_time_base,
        )
    {
        last += 1;
    }
    if last > first {
        Some((first, last - first))
    } else {
        None
    }
}

/// 復号準備用の先行1パケットの ordinal。先頭なら None（保持できない）。
/// （C# は -1 センチネル。）
pub(crate) fn priming_ordinal(first_ordinal: usize) -> Option<usize> {
    first_ordinal.checked_sub(1)
}

/// 連続区間の payload 合計（C# `checked(total + size)` と同じく桁あふれは panic）。
pub(crate) fn sum_bytes(track: &PacketTrack, first: usize, count: usize) -> i64 {
    let mut total: i64 = 0;
    for packet in &track.packets()[first..first + count] {
        total = total
            .checked_add(packet.size as i64)
            .expect("checked(total + size) overflowed");
    }
    total
}

/// PTS が start_pts 以上の最初の ordinal（無ければ len）。時刻比較は交差乗算。
fn lower_bound_at_or_after_pts(
    packets: &[crate::packets::PacketEntry],
    start_pts: i64,
    audio_time_base: TimeBase,
    video_time_base: TimeBase,
) -> usize {
    let mut lo = 0usize;
    let mut hi = packets.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if compare_audio_to_video(
            packets[mid].pts as i128,
            start_pts,
            audio_time_base,
            video_time_base,
        ) == Ordering::Less
        {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// unit の終端が映像時刻 start_pts より後か（= 映像区間の開始に重なるか）。
fn ends_after(
    packet: &crate::packets::PacketEntry,
    start_pts: i64,
    audio_time_base: TimeBase,
    video_time_base: TimeBase,
) -> bool {
    compare_audio_to_video(
        packet.pts as i128 + packet.duration as i128,
        start_pts,
        audio_time_base,
        video_time_base,
    ) == Ordering::Greater
}

/// unit の開始が映像時刻 end_pts_exclusive より前か。
fn starts_before(
    audio_pts: i64,
    end_pts_exclusive: i64,
    audio_time_base: TimeBase,
    video_time_base: TimeBase,
) -> bool {
    compare_audio_to_video(
        audio_pts as i128,
        end_pts_exclusive,
        audio_time_base,
        video_time_base,
    ) == Ordering::Less
}

/// 音声 tick と映像 tick を時刻として比べる。分子も交差乗算に含める
/// （`1001/30000` のように分子が 1 でない time_base で結果が別物になるため）。
///
/// 音声の秒 = audioPts × audioTB.Numerator ÷ audioTB.Denominator、
/// 映像の秒 = videoPts × videoTB.Numerator ÷ videoTB.Denominator なので、
/// 音声 < 映像 ⟺
/// audioPts × audioTB.Numerator × videoTB.Denominator
///   < videoPts × videoTB.Numerator × audioTB.Denominator。
/// i128（C# Int128 と同じ幅）の中間積で桁あふれさせない。
fn compare_audio_to_video(
    audio_pts: i128,
    video_pts: i64,
    audio_time_base: TimeBase,
    video_time_base: TimeBase,
) -> Ordering {
    let left =
        audio_pts * audio_time_base.numerator() as i128 * video_time_base.denominator() as i128;
    let right = video_pts as i128
        * video_time_base.numerator() as i128
        * audio_time_base.denominator() as i128;
    left.cmp(&right)
}
