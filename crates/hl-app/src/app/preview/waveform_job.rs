//! 波形チャンク要求のジョブ対応付け。遅れて届いた完了が、
//! 同じキーへ再度投入した別ジョブとして数えられないようにする。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct WaveformJobState {
    needed: BTreeSet<usize>,
    active: BTreeMap<usize, u64>,
    priority_chunk: usize,
    failed: BTreeSet<usize>,
    path: PathBuf,
    next_job_id: u64,
}

impl WaveformJobState {
    pub(crate) fn queue_missing(
        &mut self,
        path: PathBuf,
        priority_chunk: usize,
        missing: impl IntoIterator<Item = usize>,
    ) {
        self.path = path;
        self.priority_chunk = priority_chunk;
        for chunk in missing {
            if !self.failed.contains(&chunk) {
                self.needed.insert(chunk);
            }
        }
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub(crate) fn mark_failed(&mut self, chunk: usize) {
        self.failed.insert(chunk);
    }

    pub(crate) fn begin_next(&mut self) -> Option<(usize, u64)> {
        if self.active.len() >= 2 {
            return None;
        }
        let priority = self.priority_chunk;
        let chunk = self
            .needed
            .iter()
            .copied()
            .min_by_key(|chunk| chunk.abs_diff(priority))?;
        self.needed.remove(&chunk);
        self.next_job_id = self.next_job_id.wrapping_add(1);
        self.active.insert(chunk, self.next_job_id);
        Some((chunk, self.next_job_id))
    }

    pub(crate) fn finish(&mut self, chunk: usize, job_id: u64) -> bool {
        if self.active.get(&chunk) != Some(&job_id) {
            return false;
        }
        self.active.remove(&chunk);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_completion_is_not_current_job() {
        let mut state = WaveformJobState::default();
        state.needed.insert(3);
        let (chunk, first) = state.begin_next().unwrap();
        assert!(!state.finish(chunk, first.wrapping_add(1)));
        assert_eq!(state.active.len(), 1);
        assert!(state.finish(chunk, first));
        assert_eq!(state.active.len(), 0);
    }
}
