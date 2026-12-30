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

use crate::boundary::SafeBoundarySet;
use crate::editing::CutRange;
use crate::index::PacketIndex;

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

pub(crate) use super::packet_selection;
