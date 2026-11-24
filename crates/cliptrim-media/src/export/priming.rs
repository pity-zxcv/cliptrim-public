//! AAC の先行アクセスユニットを物理保持するための「音声のみの複製」を、
//! 必要な区間だけ切り出して作るための判定（C# `PrimingAudioWindow.cs` の移植）。
//!
//! 従来は録画の音声トラック全体を複製していた（1 時間録画で約 75 MB）。
//! MP4 の入力シークは映像のキーフレーム索引で解決するため、元動画から音声だけを
//! 先行シークすると余計なパケットが入る。そこで `-copyts` 付きで区間だけを切り出し、
//! 切り出したファイルの開始 PTS（元の音声タイムライン上）を実測してから使う。
//!
//! 切り出しが検証を通らなかった場合は、従来どおり全体の複製へフォールバックする
//! （保存は失敗させない）。

use cliptrim_core::TimeBase;
use cliptrim_core::export_plan::ExportPlan;

use crate::fmt;

/// 区間の両端に余裕を足す秒数。映像キーフレームへの吸着分を見込む。
pub const MARGIN_SECONDS: f64 = 2.0;

/// 必要な音声区間（音声 time_base の tick。C# `PrimingAudioWindow.Range`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimingAudioRange {
    pub start_pts: i64,
    pub end_pts: i64,
}

impl PrimingAudioRange {
    pub fn is_empty(&self) -> bool {
        self.end_pts <= self.start_pts
    }
}

/// 事前に複製した音声のみの入力（元動画の音声タイムラインを持つ。
/// C# `FfmpegExportService.PrimingAudioSource`）。
#[derive(Debug, Clone)]
pub struct PrimingAudioSource {
    pub path: String,
    pub start_pts: i64,
    pub time_base: TimeBase,
}

/// 計画が保存する全クリップについて、`stream_index` の音声で
/// 物理的に保持する区間（先行パケットから末尾まで）を集める。
pub fn collect(plan: &ExportPlan, stream_index: i32) -> PrimingAudioRange {
    let mut start = i64::MAX;
    let mut end = i64::MIN;
    for clip in &plan.clips {
        for audio in &clip.audio {
            if audio.stream_index != stream_index {
                continue;
            }
            let from = if audio.priming_ordinal >= 0 {
                audio.priming_pts
            } else {
                audio.first_pts
            };
            if from < start {
                start = from;
            }
            if audio.last_end_pts > end {
                end = audio.last_end_pts;
            }
        }
    }

    if start == i64::MAX || end == i64::MIN {
        PrimingAudioRange {
            start_pts: 0,
            end_pts: 0,
        }
    } else {
        PrimingAudioRange {
            start_pts: start,
            end_pts: end,
        }
    }
}

/// 区間の長さを秒にする（余裕を足す）。
pub fn length_seconds(range: PrimingAudioRange, time_base: TimeBase) -> String {
    let ticks = if range.end_pts > range.start_pts {
        range.end_pts - range.start_pts
    } else {
        0
    };
    let seconds = time_base.to_seconds(ticks) + MARGIN_SECONDS;
    fmt::format_0_3(seconds)
}

/// 切り出したファイルが必要な区間を含んでいるか。
/// 開始 PTS が先行パケット以下で、末尾が必要な区間の終端以上なら足りている。
pub fn covers(
    range: PrimingAudioRange,
    extracted_start_pts: i64,
    extracted_duration_ticks: i64,
) -> bool {
    if extracted_start_pts > range.start_pts {
        return false;
    }
    let extracted_end = extracted_start_pts + extracted_duration_ticks.max(0);
    extracted_end >= range.end_pts
}
