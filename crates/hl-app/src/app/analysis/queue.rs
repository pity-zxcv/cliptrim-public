use std::collections::VecDeque;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct AnalysisJob {
    pub key: String,
    pub path: PathBuf,
    pub video: bool,
}

/// Single-worker FIFO for heavy media analysis. The only reordering operation
/// is deliberate: the user-selected source moves to the front. Duplicates are
/// coalesced before worker threads are spawned, so probe order cannot steal the
/// mutex in an arbitrary order.
#[derive(Default)]
pub(in crate::app) struct AnalysisQueue {
    jobs: VecDeque<AnalysisJob>,
}

impl AnalysisQueue {
    pub fn enqueue(&mut self, job: AnalysisJob) -> bool {
        if self.jobs.iter().any(|existing| existing.key == job.key) {
            return false;
        }
        self.jobs.push_back(job);
        true
    }

    pub fn prioritize(&mut self, key: &str) -> bool {
        let Some(index) = self.jobs.iter().position(|job| job.key == key) else {
            return false;
        };
        if index == 0 {
            return true;
        }
        if let Some(job) = self.jobs.remove(index) {
            self.jobs.push_front(job);
        }
        true
    }

    pub fn pop_front(&mut self) -> Option<AnalysisJob> {
        self.jobs.pop_front()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.jobs.iter().any(|job| job.key == key)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.jobs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(key: &str) -> AnalysisJob {
        AnalysisJob {
            key: key.into(),
            path: PathBuf::from(format!("{key}.mp4")),
            video: true,
        }
    }

    #[test]
    fn selected_job_moves_to_front_without_duplicating() {
        let mut queue = AnalysisQueue::default();
        assert!(queue.enqueue(job("a")));
        assert!(queue.enqueue(job("b")));
        assert!(queue.enqueue(job("c")));
        assert!(!queue.enqueue(job("b")));
        assert_eq!(queue.len(), 3);
        assert!(queue.prioritize("c"));
        assert_eq!(queue.pop_front().unwrap().key, "c");
        assert_eq!(queue.pop_front().unwrap().key, "a");
        assert_eq!(queue.pop_front().unwrap().key, "b");
    }
}
