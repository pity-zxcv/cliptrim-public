//! 安全境界で区切られた区間（セグメント）の列と基礎信号
//! （C# `SegmentGrid` / `BaseSignals` / `BaseSignalHeader` / `BaseSignalVideo` / `BaseSignalAudio`）。

use crate::dotnet_time::DateTimeOffset;

/// 安全境界で区切られた区間（セグメント）の列。学習の単位（C# `SegmentGrid`）。
///
/// 点列は「映像先頭 → 各安全境界 → 映像終端」の昇順・重複なし。セグメント i は
/// `[点 i, 点 i+1)` で、`count()` は `点数 - 1`。負の PTS もそのまま扱う。
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentGrid {
    points: Vec<i64>,
}

impl SegmentGrid {
    /// `boundary_pts`: 安全境界の PTS（順不同・重複可。端点は含めない）。
    /// 映像の外に出る境界は捨てる。
    pub fn new(boundary_pts: &[i64], video_start_pts: i64, video_end_pts: i64) -> Self {
        let mut interior: Vec<i64> = boundary_pts
            .iter()
            .copied()
            .filter(|&p| p > video_start_pts && p < video_end_pts)
            .collect();
        interior.sort_unstable();
        interior.dedup();

        if video_end_pts <= video_start_pts {
            // 空の映像。セグメント 0 個として扱う。
            return Self {
                points: vec![video_start_pts],
            };
        }

        let mut points = Vec::with_capacity(interior.len() + 2);
        points.push(video_start_pts);
        points.extend(interior);
        points.push(video_end_pts);
        Self { points }
    }

    /// 区切りの点（昇順）。点数は `count() + 1`。
    pub fn points(&self) -> &[i64] {
        &self.points
    }

    /// セグメント数。
    pub fn count(&self) -> usize {
        self.points.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// セグメント `index` の開始 PTS（包含）。
    pub fn start_pts(&self, index: usize) -> i64 {
        assert!(index < self.count(), "セグメントの範囲外です");
        self.points[index]
    }

    /// セグメント `index` の終了 PTS（排他）。
    pub fn end_pts_exclusive(&self, index: usize) -> i64 {
        assert!(index < self.count(), "セグメントの範囲外です");
        self.points[index + 1]
    }

    /// 点 `pts` を含むセグメントの番号。`pts` が映像終端以上なら `count()`。
    pub fn index_containing(&self, pts: i64) -> usize {
        if self.count() == 0 {
            return 0;
        }
        if pts <= self.points[0] {
            return 0;
        }
        if pts >= self.points[self.points.len() - 1] {
            return self.count();
        }
        // max{i | 点 i <= pts}
        let mut lo = 0usize;
        let mut hi = self.points.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.points[mid] <= pts {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo - 1
    }

    /// 範囲の端 `pts` に対応する「区切りの番号」（0〜count）。無ければ None（-1 相当）。
    pub fn point_index(&self, pts: i64) -> Option<usize> {
        let index = self.index_containing(pts);
        if index < self.points.len() && self.points[index] == pts {
            Some(index)
        } else {
            None
        }
    }

    /// 保存に成功した範囲（和集合）からセグメントごとの「残す」ラベルを作る。
    /// 境界上に無い端は最も近い内側の区切りへ丸める。
    pub fn build_keep_mask(&self, kept_ranges: &[(i64, i64)]) -> Vec<bool> {
        let mut mask = vec![false; self.count()];
        for &(start_pts, end_pts_exclusive) in kept_ranges {
            if end_pts_exclusive <= start_pts {
                continue;
            }
            let first = self.index_containing(start_pts);
            let last = self.index_containing(end_pts_exclusive).min(self.count());
            for m in mask.iter_mut().take(last).skip(first) {
                *m = true;
            }
        }
        mask
    }

    /// 「残す」が連続する区間を保存範囲 (start, end_exclusive) へ戻す。
    /// `mask.len()` が `count()` と違うときは Err（C# の ArgumentException 相当）。
    pub fn runs_of(&self, mask: &[bool]) -> Result<Vec<(i64, i64)>, &'static str> {
        if mask.len() != self.count() {
            return Err("マスクの長さがセグメント数と一致しません");
        }
        let mut runs = Vec::new();
        let mut index = 0;
        while index < mask.len() {
            if !mask[index] {
                index += 1;
                continue;
            }
            let start = index;
            while index < mask.len() && mask[index] {
                index += 1;
            }
            runs.push((self.start_pts(start), self.end_pts_exclusive(index - 1)));
        }
        Ok(runs)
    }

    /// セグメント `index` の長さ（tick）。
    pub fn length_ticks(&self, index: usize) -> i64 {
        self.end_pts_exclusive(index) - self.start_pts(index)
    }

    /// 点列の張り（tick）。最後の点 − 最初の点。
    pub fn span_ticks(&self) -> i64 {
        self.points[self.points.len() - 1] - self.points[0]
    }
}

/// 録画1本分の基礎信号（C# `BaseSignals`）。保存形式と 1:1 に対応する。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignals {
    pub grid: SegmentGrid,
    pub header: BaseSignalHeader,
    pub video: BaseSignalVideo,
    /// 音声トラックごとの信号（最大 `MAXIMUM_AUDIO_TRACKS` 本。音声なしなら空）。
    pub audio: Vec<BaseSignalAudio>,
}

impl BaseSignals {
    /// この記録の形式（`FEATURE_SCHEMA_VERSION` とは別）。
    pub const SCHEMA_VERSION: i32 = 1;
    /// 特徴量の定義の版（C# `BaseSignals.FeatureSchemaVersion`）。
    pub const FEATURE_SCHEMA_VERSION: i32 = 2;
    /// 音声トラックの上限。
    pub const MAXIMUM_AUDIO_TRACKS: usize = 4;

    /// C# のコンストラクター検査（セグメント数の一致）を再現する。
    pub fn try_new(
        grid: SegmentGrid,
        header: BaseSignalHeader,
        video: BaseSignalVideo,
        audio: Vec<BaseSignalAudio>,
    ) -> Result<Self, String> {
        if video.segment_count as usize != grid.count() {
            return Err(format!(
                "映像信号のセグメント数 {} が区間数 {} と一致しません",
                video.segment_count,
                grid.count()
            ));
        }
        for track in &audio {
            if track.segment_count as usize != grid.count() {
                return Err(format!(
                    "音声信号のセグメント数 {} が区間数 {} と一致しません",
                    track.segment_count,
                    grid.count()
                ));
            }
        }
        Ok(Self {
            grid,
            header,
            video,
            audio,
        })
    }

    pub fn new_unchecked(
        grid: SegmentGrid,
        header: BaseSignalHeader,
        video: BaseSignalVideo,
        audio: Vec<BaseSignalAudio>,
    ) -> Self {
        Self::try_new(grid, header, video, audio).expect("BaseSignals のセグメント数不一致")
    }

    pub fn segment_count(&self) -> usize {
        self.grid.count()
    }

    /// 音声が 1 本も無い録画か。特徴量では全ゼロとして扱う。
    pub fn has_audio(&self) -> bool {
        !self.audio.is_empty()
    }
}

/// 録画レベルの情報（C# `BaseSignalHeader`）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignalHeader {
    /// 映像 time_base の分子。
    pub video_time_base_numerator: i32,
    /// 映像 time_base の分母。
    pub video_time_base_denominator: i32,
    /// 映像終端の PTS（排他）。
    pub video_end_pts: i64,
    /// 元動画のファイル名（プロファイル判定に使う）。
    pub file_name: String,
    /// 元動画のフォルダー（プロファイル判定に使う）。
    pub directory: String,
    /// 映像の幅。不明なら 0。
    pub width: i32,
    /// 映像の高さ。不明なら 0。
    pub height: i32,
    /// fps の分子。不明なら 0。
    pub frame_rate_numerator: i32,
    /// fps の分母。不明なら 0。
    pub frame_rate_denominator: i32,
    /// この信号を取った時刻。
    pub captured_at: DateTimeOffset,
}

/// セグメントごとの映像パケット統計（C# `BaseSignalVideo`）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignalVideo {
    pub segment_count: i32,
    /// セグメント内の合計バイト。
    pub total_bytes: Vec<i64>,
    /// セグメント内のキーフレームのバイト合計。
    pub key_frame_bytes: Vec<i64>,
    /// セグメント内の最大フレームバイト。
    pub max_frame_bytes: Vec<i32>,
    /// セグメント内のフレーム数。
    pub frame_count: Vec<i32>,
}

/// セグメントごとの音声パケット統計と 50 ms フレームの音声特徴（C# `BaseSignalAudio`）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignalAudio {
    pub segment_count: i32,
    /// セグメント内の合計バイト。
    pub packet_bytes: Vec<i64>,
    /// 音声フレームの開始 PTS（映像 time_base へ換算済み）。
    pub frame_start_pts: Vec<i64>,
    /// 音声フレーム 1 個の長さ（映像 time_base）。
    pub frame_length_pts: i64,
    /// フレームごとの RMS（dBFS、-100〜0）。
    pub rms_db: Vec<f32>,
    /// フレームごとのピーク（0〜1）。
    pub peak: Vec<f32>,
    /// フレームごとのゼロ交差率（0〜1）。
    pub zero_crossing_rate: Vec<f32>,
    /// 帯域エネルギー（dBFS）。フレームごとに `BAND_COUNT` 本。長さは frame_count × 6。
    pub band_energy_db: Vec<f32>,
    /// フレームごとのスペクトルフラックス（0〜1 目安）。
    pub spectral_flux: Vec<f32>,
}

impl BaseSignalAudio {
    /// 1 フレームあたりの帯域数（`band_energy_db` の係数）。
    pub const BAND_COUNT: usize = 6;

    pub fn frame_count(&self) -> usize {
        self.frame_start_pts.len()
    }
}
