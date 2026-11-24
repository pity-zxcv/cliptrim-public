//! 希望位置から実保存位置を決める（C# `ClipTrim.Core.Planning.CutPlanner`）。
//! UI の吸着（ui-spec §4.1）と保存計画（technical-spec §6）の正本。
//!
//! 契約（technical-spec §6）: 安全境界集合 K を映像の独立復号開始点の PTS 集合とする。
//! - Sin  = max{k in K | k <= 表示PTS}。該当が無ければ動画先頭。
//! - Sout = min{k in K or 映像終端 | k >= 表示PTS + duration}。該当が無ければ映像終端。
//! - 出力映像は Sin <= PTS < Sout の提示フレーム。
//!
//! C# の `checked(...)` で `OverflowException` になる箇所は Rust でも panic で再現する
//! （`checked_add().expect()`）。例外を戻り値にしないのは C# の呼び出し契約を写すため。

use std::cmp::Ordering;

use crate::boundary::SafeBoundarySet;
use crate::editing::CutRange;
use crate::index::PacketIndex;
use crate::packets::PacketTrack;
use crate::time::TimeBase;

/// I/O キーの吸着・境界の移動候補・フレーム数の計算。
#[derive(Debug, Clone)]
pub struct CutPlanner {
    index: PacketIndex,
    boundaries: SafeBoundarySet,
}

impl CutPlanner {
    pub fn new(index: PacketIndex) -> Self {
        let boundaries = SafeBoundarySet::new(index.safe_boundary_pts().iter().copied());
        Self { index, boundaries }
    }

    pub fn index(&self) -> &PacketIndex {
        &self.index
    }

    pub fn boundaries(&self) -> &SafeBoundarySet {
        &self.boundaries
    }

    pub fn video_time_base(&self) -> TimeBase {
        self.index.video().time_base()
    }

    /// 映像終端（最後のフレームの PTS + duration、排他）。終了境界の上限。
    pub fn video_end_pts(&self) -> i64 {
        self.index.video().end_pts()
    }

    /// 映像先頭（最初のフレームの PTS）。実素材では 0。
    pub fn video_start_pts(&self) -> i64 {
        if self.index.video().is_empty() {
            0
        } else {
            self.index.video().start_pts()
        }
    }

    /// 開始境界として保存できる位置か（安全境界上か映像先頭か）。
    /// 保存計画はこの条件を満たす範囲だけを含める（fail-closed）。
    pub fn is_start_boundary(&self, pts: i64) -> bool {
        pts == self.video_start_pts() || self.boundaries.contains(pts)
    }

    /// 終了境界として保存できる位置か（安全境界上か映像終端か）。
    pub fn is_end_boundary(&self, pts: i64) -> bool {
        pts == self.video_end_pts() || self.boundaries.contains(pts)
    }

    /// 範囲の開始・終了がどちらも保存可能な境界上か。
    pub fn is_on_safe_boundary(&self, start_pts: i64, end_pts_exclusive: i64) -> bool {
        self.is_start_boundary(start_pts) && self.is_end_boundary(end_pts_exclusive)
    }

    /// I の吸着: 表示中フレームの PTS 以下で最も近い安全境界（Sin）。
    /// 境界が無ければ動画先頭。表示位置ちょうどが境界ならその境界を返す。
    /// `display_pts` は負値も受け付ける。
    pub fn snap_start_pts(&self, display_pts: i64) -> i64 {
        if let Some(boundary) = self.boundaries.floor(display_pts) {
            return boundary;
        }
        // K が空、または表示位置がすべての境界より前。復号を開始できる位置は動画先頭だけ。
        self.video_start_pts()
    }

    /// O の吸着: 表示中フレームを含めるため、PTS + duration 以上で最も近い安全境界（Sout）。
    /// 無ければ映像終端。ちょうど境界に一致すればその境界を返す。
    /// `frame_duration` の負値は 0 として扱う。
    pub fn snap_end_pts(&self, display_pts: i64, frame_duration: i64) -> i64 {
        let duration = frame_duration.max(0);
        let requested_end = display_pts
            .checked_add(duration)
            .expect("checked(displayPts + duration) overflowed");
        if let Some(boundary) = self.boundaries.ceiling(requested_end) {
            return boundary;
        }
        self.video_end_pts()
    }

    /// ↑: 現在位置より厳密に前の安全境界。無ければ None。
    pub fn previous_boundary(&self, display_pts: i64) -> Option<i64> {
        if display_pts == i64::MIN {
            return None;
        }
        self.boundaries.floor(display_pts - 1)
    }

    /// ↓: 現在位置より厳密に後の安全境界。末尾は映像終端も候補に含む。無ければ None。
    pub fn next_boundary(&self, display_pts: i64) -> Option<i64> {
        if display_pts == i64::MAX {
            return None;
        }
        let next = self.boundaries.ceiling(display_pts + 1);
        let end = self.video_end_pts();
        if end > display_pts && (next.is_none() || end < next.unwrap()) {
            return Some(end);
        }
        next
    }

    /// 一覧行の開始「◀」: 現在の開始より厳密に前の移動候補（動画先頭も候補）。
    pub fn previous_start_candidate(&self, start_pts: i64) -> Option<i64> {
        if start_pts == i64::MIN {
            return None;
        }
        let previous = self.boundaries.floor(start_pts - 1);
        let video_start = self.video_start_pts();
        if video_start < start_pts && (previous.is_none() || video_start > previous.unwrap()) {
            return Some(video_start);
        }
        previous
    }

    /// 一覧行の開始「▶」: 現在の開始より厳密に後の移動候補。
    pub fn next_start_candidate(&self, start_pts: i64) -> Option<i64> {
        if start_pts == i64::MAX {
            return None;
        }
        let next = self.boundaries.ceiling(start_pts + 1);
        let video_start = self.video_start_pts();
        if video_start > start_pts && (next.is_none() || video_start < next.unwrap()) {
            return Some(video_start);
        }
        next
    }

    /// 一覧行の終了「◀」: 現在の終了より厳密に前の移動候補（映像終端も候補）。
    pub fn previous_end_candidate(&self, end_pts: i64) -> Option<i64> {
        if end_pts == i64::MIN {
            return None;
        }
        let previous = self.boundaries.floor(end_pts - 1);
        let video_end = self.video_end_pts();
        if video_end < end_pts && (previous.is_none() || video_end > previous.unwrap()) {
            return Some(video_end);
        }
        previous
    }

    /// 一覧行の終了「▶」: 現在の終了より厳密に後の移動候補（映像終端も候補）。
    pub fn next_end_candidate(&self, end_pts: i64) -> Option<i64> {
        if end_pts == i64::MAX {
            return None;
        }
        let next = self.boundaries.ceiling(end_pts + 1);
        let video_end = self.video_end_pts();
        if video_end > end_pts && (next.is_none() || video_end < next.unwrap()) {
            return Some(video_end);
        }
        next
    }

    /// 映像区間 [start_pts, end_pts_exclusive) に入る提示フレーム数。
    /// 空・逆転入力は 0。
    pub fn count_frames(&self, start_pts: i64, end_pts_exclusive: i64) -> i32 {
        if end_pts_exclusive <= start_pts {
            return 0;
        }
        let video = self.index.video();
        if video.is_empty() {
            return 0;
        }
        let first = video.first_index_at_or_after(start_pts);
        let after_last = video.first_index_at_or_after(end_pts_exclusive);
        if after_last > first {
            (after_last - first) as i32
        } else {
            0
        }
    }

    /// クリップの実効範囲を安全境界へ揃える。開始・終了が未設定なら未設定のまま返す。
    /// 開始は床、終了は天井（映像終端を含む）へ寄せる。揃えた結果が逆転する場合も
    /// 補正せずそのまま返し、保存前検査に委ねる（C# `Normalize`）。
    pub fn normalize(&self, clip: &CutRange) -> CutRange {
        let start = clip.start_pts.map(|s| self.snap_start_pts(s));
        let end = clip.end_pts.map(|e| self.snap_boundary_ceiling(e));
        if start == clip.start_pts && end == clip.end_pts {
            return clip.clone();
        }
        let mut normalized = clip.clone();
        normalized.start_pts = start;
        normalized.end_pts = end;
        normalized
    }

    /// 排他の終了位置を境界へ寄せる（duration を足さない。既に排他値のため）。
    fn snap_boundary_ceiling(&self, end_pts_exclusive: i64) -> i64 {
        self.boundaries
            .ceiling(end_pts_exclusive)
            .unwrap_or_else(|| self.video_end_pts())
    }
}

/// 保存するパケット区間の決定（C# `PacketSelection`、internal）。
/// `ExportPlanBuilder` と `CapacityEstimator` で同じ選択規則を共有する。
///
/// 映像: [start_pts, end_pts_exclusive) の PTS を持つ連続 ordinal。
/// 音声: 映像区間と重なる完全な access unit（開始に重なる先行 unit を含む）と、
/// 復号準備用の直前1パケット。time_base の異なる比較は i128 の交差乗算で行い、
/// 丸め誤差を入れない。
pub(crate) mod packet_selection {
    use super::*;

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
}
