//! 判定行の容量（残す・減る）を索引から見積もる（ui-spec v4 §13.1-10）。
//!
//! 計算そのものは core の `CapacityEstimator`（保存計画と同じ選び方: 映像は [start, end) の
//! 提示フレーム、音声は重なる access unit と直前 1 パケット）。ここは画面の範囲（`TimeRange`）を
//! 映像 time_base の tick へ直して足すだけ。FakeBackend と RealBackend が同じものを使う。

use cliptrim_core::capacity::CapacityEstimator;
use cliptrim_core::time::rescale;
use cliptrim_core::{PacketIndex, PacketTrack};

use crate::backend::{KeptEstimate, TimeRange};

/// `ranges` を残したときの見積もり。`source_size` は元の録画の大きさ（減る容量の計算に使う）。
/// 保存の前の空き容量の確認は、これとは別に保存計画の `estimated_bytes` + 作業余裕で行う。
pub fn kept_estimate(index: &PacketIndex, source_size: i64, ranges: &[TimeRange]) -> KeptEstimate {
    let video = index.video();
    let tb = video.time_base();
    let audio: Vec<&PacketTrack> = index.audio_tracks().collect();
    let mut kept: i64 = 0;
    for r in ranges {
        let (Ok(start), Ok(end)) = (
            rescale(r.start.ticks(), r.start.time_base(), tb),
            rescale(r.end.ticks(), r.end.time_base(), tb),
        ) else {
            continue;
        };
        if end <= start {
            continue;
        }
        let clip = CapacityEstimator::estimate_clip(uuid::Uuid::nil(), video, start, end, &audio);
        // 画面に出すのは実際に書き出す圧縮パケットの量（容器の管理情報はわずか）。
        // `estimated_bytes` は空き容量の確認用の余裕（最低 4 MiB/クリップ）を含むので使わない。
        kept = kept.saturating_add(clip.sample_bytes);
    }
    let kept = kept.min(source_size.max(0));
    KeptEstimate {
        kept_bytes: kept,
        freed_bytes: (source_size - kept).max(0),
    }
}
