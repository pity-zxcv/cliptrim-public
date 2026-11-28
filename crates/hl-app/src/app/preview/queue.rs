#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::app) struct PreviewKey {
    pub project_generation: u64,
    pub clip: usize,
    pub frame: u64,
    pub revision: u64,
}

/// One still-image render worker plus one newest waiting request. Replacing the
/// waiting key is the cancellation mechanism: a stale wait is dropped at once,
/// while an already-running renderer is discarded when its completion event
/// arrives (the renderer itself has no safe mid-decode cancellation primitive).
#[derive(Default)]
pub(in crate::app) struct PreviewQueue {
    active: Option<PreviewKey>,
    waiting: Option<PreviewKey>,
    completed: Option<PreviewKey>,
}

impl PreviewQueue {
    /// Returns the key that must be started now. If a worker is active, only
    /// the newest request is retained and no worker is started.
    pub fn request(&mut self, key: PreviewKey) -> Option<PreviewKey> {
        if self.completed == Some(key) || self.active == Some(key) || self.waiting == Some(key) {
            return None;
        }
        if self.active.is_none() {
            self.active = Some(key);
            return Some(key);
        }
        self.waiting = Some(key);
        None
    }

    /// Marks the active worker terminal. Every successful, failed, or obsolete
    /// completion must pass through here so pending state cannot leak. Returns
    /// the waiting key to start next.
    pub fn finish(&mut self, key: PreviewKey, success: bool) -> Option<PreviewKey> {
        if self.active != Some(key) {
            return None;
        }
        self.active = None;
        if success {
            self.completed = Some(key);
        }
        let next = self.waiting.take()?;
        self.active = Some(next);
        Some(next)
    }

    /// Logical project switch. Waiting and completed keys from the old project
    /// are cancelled immediately; the single active worker is allowed to finish
    /// and its result is ignored by project generation.
    pub fn reset_for_project(&mut self) {
        self.waiting = None;
        self.completed = None;
    }

    pub fn invalidate_completed(&mut self) {
        self.completed = None;
    }

    pub fn has_pending(&self) -> bool {
        self.active.is_some() || self.waiting.is_some()
    }

    #[cfg(test)]
    pub fn active(&self) -> Option<PreviewKey> {
        self.active
    }

    #[cfg(test)]
    pub fn waiting(&self) -> Option<PreviewKey> {
        self.waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(project: u64, clip: usize, frame: u64, revision: u64) -> PreviewKey {
        PreviewKey {
            project_generation: project,
            clip,
            frame,
            revision,
        }
    }

    #[test]
    fn one_worker_and_only_newest_wait_is_retained() {
        let mut queue = PreviewQueue::default();
        let a = key(1, 0, 0, 1);
        let b = key(1, 0, 1, 1);
        let c = key(1, 0, 2, 1);
        assert_eq!(queue.request(a), Some(a));
        assert_eq!(queue.request(b), None);
        assert_eq!(queue.request(c), None);
        assert_eq!(queue.active(), Some(a));
        assert_eq!(queue.waiting(), Some(c));
        assert_eq!(queue.finish(a, false), Some(c));
        assert!(queue.finish(c, true).is_none());
        assert!(!queue.has_pending());
    }

    #[test]
    fn failure_does_not_mark_completed_but_project_reset_cancels_waiting() {
        let mut queue = PreviewQueue::default();
        let a = key(1, 0, 0, 1);
        let b = key(2, 0, 0, 1);
        assert_eq!(queue.request(a), Some(a));
        assert_eq!(queue.finish(a, false), None);
        assert_eq!(queue.request(a), Some(a));
        assert_eq!(queue.request(b), None);
        queue.reset_for_project();
        assert_eq!(queue.waiting(), None);
    }
}
