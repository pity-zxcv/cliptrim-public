//! 安全境界（映像の独立復号開始点）の集合 K（C# `ClipTrim.Core.Planning.SafeBoundarySet`）。
//! 昇順・重複なしを前提に二分探索を提供する。
//!
//! 数式は technical-spec §6:
//! `Sin = max{k in K | k <= Rin}`、`Sout = min{k in K or videoEOF | k >= Rout}`。

/// 安全境界の集合。構築時に昇順・重複なしへ正規化する。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeBoundarySet {
    boundaries: Vec<i64>,
}

impl SafeBoundarySet {
    pub fn new(boundaries: impl IntoIterator<Item = i64>) -> Self {
        let mut sorted: Vec<i64> = boundaries.into_iter().collect();
        sorted.sort_unstable();
        sorted.dedup();
        Self { boundaries: sorted }
    }

    pub fn values(&self) -> &[i64] {
        &self.boundaries
    }

    pub fn count(&self) -> usize {
        self.boundaries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.boundaries.is_empty()
    }

    /// `max{k in K | k <= pts}`。無ければ None。
    pub fn floor(&self, pts: i64) -> Option<i64> {
        self.last_index_at_or_before(pts)
            .map(|i| self.boundaries[i])
    }

    /// `min{k in K | k >= pts}`。無ければ None。
    pub fn ceiling(&self, pts: i64) -> Option<i64> {
        let idx = self.first_index_at_or_after(pts);
        self.boundaries.get(idx).copied()
    }

    /// pts より厳密に小さい最大の境界（i64::MIN でのアンダーフローを避ける）。
    pub fn previous_strict(&self, pts: i64) -> Option<i64> {
        if pts == i64::MIN {
            return None;
        }
        self.last_index_at_or_before(pts - 1)
            .map(|i| self.boundaries[i])
    }

    /// pts より厳密に大きい最小の境界（i64::MAX でのオーバーフローを避ける）。
    pub fn next_strict(&self, pts: i64) -> Option<i64> {
        if pts == i64::MAX {
            return None;
        }
        let idx = self.first_index_at_or_after(pts + 1);
        self.boundaries.get(idx).copied()
    }

    /// `[start, end)` に含まれる境界の数。
    pub fn count_between(&self, start: i64, end: i64) -> usize {
        if end <= start {
            return 0;
        }
        self.first_index_at_or_after(end) - self.first_index_at_or_after(start)
    }

    pub fn contains(&self, pts: i64) -> bool {
        let idx = self.first_index_at_or_after(pts);
        self.boundaries.get(idx) == Some(&pts)
    }

    fn first_index_at_or_after(&self, pts: i64) -> usize {
        self.boundaries.partition_point(|&b| b < pts)
    }

    fn last_index_at_or_before(&self, pts: i64) -> Option<usize> {
        let idx = self.boundaries.partition_point(|&b| b <= pts);
        idx.checked_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> SafeBoundarySet {
        SafeBoundarySet::new([30, 10, 10, 20])
    }

    #[test]
    fn normalizes_sorted_unique() {
        assert_eq!(set().values(), &[10, 20, 30]);
    }

    #[test]
    fn floor_ceiling() {
        let s = set();
        assert_eq!(s.floor(15), Some(10));
        assert_eq!(s.floor(9), None);
        assert_eq!(s.ceiling(15), Some(20));
        assert_eq!(s.ceiling(31), None);
        assert_eq!(s.floor(10), Some(10));
        assert_eq!(s.ceiling(10), Some(10));
    }

    #[test]
    fn strict_neighbors() {
        let s = set();
        assert_eq!(s.previous_strict(10), None);
        assert_eq!(s.previous_strict(11), Some(10));
        assert_eq!(s.next_strict(30), None);
        assert_eq!(s.next_strict(29), Some(30));
        assert_eq!(s.previous_strict(i64::MIN), None);
        assert_eq!(s.next_strict(i64::MAX), None);
    }

    #[test]
    fn count_between_half_open() {
        let s = set();
        assert_eq!(s.count_between(10, 30), 2);
        assert_eq!(s.count_between(10, 31), 3);
        assert_eq!(s.count_between(30, 10), 0);
        assert_eq!(s.count_between(5, 9), 0);
    }

    #[test]
    fn contains() {
        let s = set();
        assert!(s.contains(20));
        assert!(!s.contains(21));
        assert!(!set().is_empty());
        assert!(SafeBoundarySet::new([]).is_empty());
    }
}
