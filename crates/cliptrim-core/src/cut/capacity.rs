//! 容量見積もり（C# `CapacityEstimator`、technical-spec §8.3）。
//! sample bytes + max(2%, 4 MiB/クリップ) の管理情報余裕、さらに
//! max(256 MiB, 合計の5%) の作業余裕。
//!
//! sample bytes は実際に書き出す圧縮パケットのサイズ合計。映像は [start, end) の
//! 提示フレーム、音声は区間と重なる完全な access unit と復号準備用の先行1パケットを
//! 含む（technical-spec §7）。
//! 見積もりは絶対保証ではない。丸めは常に切り上げ、必要バイトを下回らない側へ倒す。

use uuid::Uuid;

use crate::editing::CutRange;
use crate::index::PacketIndex;
use crate::packets::PacketTrack;
use crate::planning::packet_selection;

/// 1クリップあたりの管理情報余裕の下限（4 MiB）。
pub const MANAGEMENT_PER_CLIP: i64 = 4 * 1024 * 1024;

/// 管理情報余裕の比率（sample bytes の 2%）。
pub const MANAGEMENT_RATIO: f64 = 0.02;

/// 作業余裕の下限（256 MiB）。
pub const WORKING_MINIMUM: i64 = 256 * 1024 * 1024;

/// 作業余裕の比率（合計見積もりの 5%）。
pub const WORKING_RATIO: f64 = 0.05;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEstimate {
    pub range_id: Uuid,
    pub sample_bytes: i64,
    pub estimated_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Estimate {
    pub clips: Vec<ClipEstimate>,
    pub total_sample_bytes: i64,
    pub total_estimated_bytes: i64,
    pub required_free_bytes: i64,
}

pub struct CapacityEstimator;

impl CapacityEstimator {
    /// 1クリップ分の見積もり。start_pts と end_pts_exclusive は映像 time_base。
    /// 音声トラックは複数指定でき、それぞれの time_base へ換算して選択する。
    pub fn estimate_clip(
        range_id: Uuid,
        video: &PacketTrack,
        start_pts: i64,
        end_pts_exclusive: i64,
        audio_tracks: &[&PacketTrack],
    ) -> ClipEstimate {
        let sample_bytes = measure_clip(video, start_pts, end_pts_exclusive, audio_tracks);
        ClipEstimate {
            range_id,
            sample_bytes,
            estimated_bytes: Self::estimate_bytes(sample_bytes),
        }
    }

    /// 見積もり対象のクリップ集合から全体の必要容量を出す。開始・終了が未完成、
    /// または空・逆転のクリップは保存対象外として数えない
    /// （ui-spec §4.5: 未完成は除外を明示して保存する）。
    pub fn estimate_project<'a>(
        index: &PacketIndex,
        clips: impl IntoIterator<Item = &'a CutRange>,
    ) -> Estimate {
        let video = index.video();
        let audio_tracks: Vec<&PacketTrack> = index.audio_tracks().collect();
        let mut estimates = Vec::new();
        let mut total_sample: i64 = 0;
        let mut total_estimated: i64 = 0;
        for clip in clips {
            let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
                continue;
            };
            if end <= start {
                continue;
            }
            let estimate = Self::estimate_clip(clip.id, video, start, end, &audio_tracks);
            total_sample = total_sample
                .checked_add(estimate.sample_bytes)
                .expect("checked(totalSample + estimate.SampleBytes) overflowed");
            total_estimated = total_estimated
                .checked_add(estimate.estimated_bytes)
                .expect("checked(totalEstimated + estimate.EstimatedBytes) overflowed");
            estimates.push(estimate);
        }

        let working = WORKING_MINIMUM.max(round_up_percent(total_estimated, 5));
        let required = total_estimated
            .checked_add(working)
            .expect("checked(totalEstimated + working) overflowed");
        Estimate {
            clips: estimates,
            total_sample_bytes: total_sample,
            total_estimated_bytes: total_estimated,
            required_free_bytes: required,
        }
    }

    /// sample bytes から管理情報余裕を含む出力見積もりを出す。
    /// sample_bytes + max(2%, 4 MiB)。
    pub fn estimate_bytes(sample_bytes: i64) -> i64 {
        assert!(sample_bytes >= 0, "sampleBytes must not be negative");
        let management = MANAGEMENT_PER_CLIP.max(round_up_percent(sample_bytes, 2));
        sample_bytes
            .checked_add(management)
            .expect("checked(sampleBytes + management) overflowed")
    }

    /// 元動画を削除した場合の容量の増減。`same_volume` が true のときは
    /// 同一ボリュームの純増減（負値が解放）、false のときは出力先ボリュームの
    /// 増分（正値が使用）を返す。
    pub fn net_change_after_source_deletion(
        source_size: i64,
        output_total: i64,
        same_volume: bool,
    ) -> i64 {
        assert!(source_size >= 0, "sourceSize must not be negative");
        assert!(output_total >= 0, "outputTotal must not be negative");
        if same_volume {
            output_total
                .checked_sub(source_size)
                .expect("checked(outputTotal - sourceSize) overflowed")
        } else {
            output_total
        }
    }
}

/// 実際に書き出すパケットの payload 合計。
fn measure_clip(
    video: &PacketTrack,
    start_pts: i64,
    end_pts_exclusive: i64,
    audio_tracks: &[&PacketTrack],
) -> i64 {
    let mut total = packet_selection::video_range(video, start_pts, end_pts_exclusive)
        .map_or(0, |(first, count)| {
            packet_selection::sum_bytes(video, first, count)
        });
    for audio in audio_tracks {
        let Some((first, count)) =
            packet_selection::audio_range(audio, start_pts, end_pts_exclusive, video.time_base())
        else {
            continue;
        };
        if let Some(priming) = packet_selection::priming_ordinal(first) {
            total = total
                .checked_add(audio.packets()[priming].size as i64)
                .expect("checked(total + priming size) overflowed");
        }
        total = total
            .checked_add(packet_selection::sum_bytes(audio, first, count))
            .expect("checked(total + audio bytes) overflowed");
    }
    total
}

/// ratio を掛けて切り上げる（0 のときは 0）。C# `RoundUp` は decimal で厳密に
/// 計算する。ここで使う比率は 0.02 / 0.05（n/100）だけなので、整数演算で
/// `ceil(value * n / 100)` とすれば f64 の丸め誤差を入れずに一致する。
fn round_up_percent(value: i64, numerator: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    ((value as i128 * numerator as i128 + 99) / 100) as i64
}
