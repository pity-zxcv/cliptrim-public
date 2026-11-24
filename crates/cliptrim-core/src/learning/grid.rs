//! 安全境界で区切られた区間（セグメント）の列。学習の単位
//! （C# `ClipTrim.Core.Learning.SegmentGrid`、docs/auto-cut-learning-plan.md §1・§4.2）。
//!
//! 点列は「映像先頭 → 各安全境界 → 映像終端」の昇順・重複なし。セグメント i は
//! `[点 i, 点 i+1)` で、`count()` は点数 - 1。負の PTS もそのまま扱う。

/// 安全境界で区切ったセグメント列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentGrid {
    /// 区切りの点（昇順）。点数は `count() + 1`。
    points: Vec<i64>,
}

impl SegmentGrid {
    /// `boundary_pts`: 安全境界の PTS（映像 time_base。順不同・重複可。端点は含めない）。
    /// 映像の外に出る境界は捨てる（壊れた索引でも区間長が負にならないように）。
    pub fn new(boundary_pts: &[i64], video_start_pts: i64, video_end_pts: i64) -> Self {
        let mut interior: Vec<i64> = boundary_pts
            .iter()
            .copied()
            .filter(|pts| *pts > video_start_pts && *pts < video_end_pts)
            .collect();
        interior.sort_unstable();
        interior.dedup();

        if video_end_pts <= video_start_pts {
            return Self {
                points: vec![video_start_pts],
            };
        }

        let mut points = Vec::with_capacity(interior.len() + 2);
        points.push(video_start_pts);
        points.extend_from_slice(&interior);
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

    /// セグメント `index` の開始 PTS（包含）。範囲外は panic（C# の ArgumentOutOfRangeException 相当）。
    pub fn start_pts(&self, index: usize) -> i64 {
        assert!(index < self.count(), "セグメントの範囲外です: {index}");
        self.points[index]
    }

    /// セグメント `index` の終了 PTS（排他）。範囲外は panic。
    pub fn end_pts_exclusive(&self, index: usize) -> i64 {
        assert!(index < self.count(), "セグメントの範囲外です: {index}");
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

    /// 範囲の端 `pts` に対応する区切りの番号（0〜`count()`）。
    /// 一致する区切りが無ければ -1（安全境界の上に無い）。
    pub fn point_index(&self, pts: i64) -> i64 {
        let index = self.index_containing(pts);
        if index < self.points.len() && self.points[index] == pts {
            index as i64
        } else {
            -1
        }
    }

    /// 保存に成功した範囲（和集合）から、セグメントごとの「残す」ラベルを作る。
    /// 範囲は安全境界の上にある前提。境界上に無い端は最も近い内側の区切りへ丸める。
    pub fn build_keep_mask(&self, kept_ranges: &[(i64, i64)]) -> Vec<bool> {
        let mut mask = vec![false; self.count()];
        for &(start_pts, end_pts_exclusive) in kept_ranges {
            if end_pts_exclusive <= start_pts {
                continue;
            }

            let first = self.index_containing(start_pts);
            let last = self.index_containing(end_pts_exclusive);
            let last = last.min(self.count());
            for m in mask.iter_mut().take(last).skip(first) {
                *m = true;
            }
        }

        mask
    }

    /// 「残す」が連続する区間を、保存範囲 `(start_pts, end_pts_exclusive)` へ戻す。
    /// マスクの長さがセグメント数と合わなければ panic（C# の ArgumentException 相当）。
    pub fn runs_of(&self, mask: &[bool]) -> Vec<(i64, i64)> {
        assert_eq!(
            mask.len(),
            self.count(),
            "マスクの長さがセグメント数と一致しません"
        );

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

        runs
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
