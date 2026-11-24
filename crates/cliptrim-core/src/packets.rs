//! 圧縮パケットの所在と索引の要素（C# `ClipTrim.Core.Packets`）。
//! payload は file offset とサイズで特定する。PTS/DTS は各ストリームの time_base。

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::serde_util::i64_as_string;
use crate::streams::StreamDescriptor;
use crate::time::{MediaTime, TimeBase};

bitflags! {
    /// パケットの属性（ffprobe のフラグと同じ意味）。
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct PacketFlags: u8 {
        /// ランダムアクセス開始点（ffprobe の K フラグ）。
        const KEY = 0b0001;
        /// demux 時に捨てる指定（ffprobe の D フラグ）。
        const DISCARD = 0b0010;
    }
}

impl PacketFlags {
    /// フラグ値の合成（索引の復元用）。
    pub const fn from_raw(raw: u8) -> Self {
        Self::from_bits_retain(raw)
    }

    pub const fn raw(self) -> u8 {
        self.bits()
    }
}

/// 圧縮パケット 1 件の所在。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PacketEntry {
    pub ordinal: i32,
    #[serde(with = "i64_as_string")]
    pub pts: i64,
    #[serde(with = "i64_as_string")]
    pub dts: i64,
    #[serde(with = "i64_as_string")]
    pub duration: i64,
    #[serde(with = "i64_as_string")]
    pub file_offset: i64,
    pub size: i32,
    /// `PacketFlags::raw()` の値。K=1, D=2。
    pub flags: u8,
}

impl PacketEntry {
    pub fn flags(&self) -> PacketFlags {
        PacketFlags::from_raw(self.flags)
    }

    pub fn is_key(&self) -> bool {
        self.flags().contains(PacketFlags::KEY)
    }

    pub fn is_discard(&self) -> bool {
        self.flags().contains(PacketFlags::DISCARD)
    }

    pub fn end_pts(&self) -> i64 {
        self.pts + self.duration
    }
}

/// ストリーム 1 本分のパケット列。昇順（DTS 順）を前提とする。
#[derive(Debug, Clone)]
pub struct PacketTrack {
    descriptor: StreamDescriptor,
    packets: Vec<PacketEntry>,
    total_bytes: i64,
}

impl PacketTrack {
    pub fn new(descriptor: StreamDescriptor, packets: Vec<PacketEntry>) -> Self {
        let total_bytes = packets.iter().map(|p| p.size as i64).sum();
        Self {
            descriptor,
            packets,
            total_bytes,
        }
    }

    pub fn descriptor(&self) -> &StreamDescriptor {
        &self.descriptor
    }

    pub fn packets(&self) -> &[PacketEntry] {
        &self.packets
    }

    pub fn total_bytes(&self) -> i64 {
        self.total_bytes
    }

    pub fn time_base(&self) -> TimeBase {
        self.descriptor.time_base
    }

    pub fn count(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn start_pts(&self) -> i64 {
        self.packets.first().map_or(0, |p| p.pts)
    }

    pub fn end_pts(&self) -> i64 {
        self.packets.last().map_or(0, PacketEntry::end_pts)
    }

    pub fn start_time(&self) -> MediaTime {
        MediaTime::new(self.start_pts(), self.time_base())
    }

    pub fn end_time(&self) -> MediaTime {
        MediaTime::new(self.end_pts(), self.time_base())
    }

    /// PTS が `pts` 以上の最初のパケット番号。無ければ count()。
    pub fn first_index_at_or_after(&self, pts: i64) -> usize {
        self.packets.partition_point(|p| p.pts < pts)
    }

    /// PTS が `pts` 以下の最後のパケット番号。無ければ None。
    pub fn last_index_at_or_before(&self, pts: i64) -> Option<usize> {
        let idx = self.packets.partition_point(|p| p.pts <= pts);
        idx.checked_sub(1)
    }

    /// 範囲 `[start_pts, end_pts_exclusive)` と重なるパケットの連続区間。空なら None。
    pub fn index_range_overlapping(
        &self,
        start_pts: i64,
        end_pts_exclusive: i64,
    ) -> Option<(usize, usize)> {
        if self.is_empty() || end_pts_exclusive <= start_pts {
            return None;
        }
        let mut start = self.first_index_at_or_after(start_pts);
        // 境界をまたぐ先行パケット（PTS < start かつ EndPts > start）を含める。
        if start > 0 && self.packets[start - 1].end_pts() > start_pts {
            start -= 1;
        }
        let mut end = start;
        while end < self.packets.len() && self.packets[end].pts < end_pts_exclusive {
            end += 1;
        }
        if end == start {
            None
        } else {
            Some((start, end - start))
        }
    }

    pub fn bytes_in_range(&self, start_pts: i64, end_pts_exclusive: i64) -> i64 {
        self.index_range_overlapping(start_pts, end_pts_exclusive)
            .map_or(0, |(start, count)| {
                self.packets[start..start + count]
                    .iter()
                    .map(|p| p.size as i64)
                    .sum()
            })
    }
}
