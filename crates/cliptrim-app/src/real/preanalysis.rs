//! 保存したクリップのハイライト解析を裏で済ませる任意機能。
//! 失敗・中止は保存や確認へ返さず、確認再生中は現在の解析を取り止めて待つ。

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use cliptrim_media::CancelToken;

type AnalyzeFn = Box<dyn Fn(&Path, &CancelToken) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
struct State {
    queue: VecDeque<PathBuf>,
    members: HashSet<PathBuf>,
    enabled: bool,
    playback_active: bool,
    shutdown: bool,
    current: Option<(PathBuf, CancelToken)>,
}

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    analyze: AnalyzeFn,
}

/// 1 本だけ動かす低優先度の解析 worker。`enqueue` は常にすぐ返る。
pub(crate) struct HighlightPreanalysis {
    inner: Arc<Inner>,
    spawned: bool,
}

impl HighlightPreanalysis {
    pub(crate) fn new(enabled: bool, analyze: AnalyzeFn) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                enabled,
                ..State::default()
            }),
            wake: Condvar::new(),
            analyze,
        });
        let worker = {
            let inner = inner.clone();
            std::thread::Builder::new()
                .name("cliptrim-highlight-preanalysis".into())
                .spawn(move || run(inner))
        };
        match worker {
            Ok(_) => Self {
                inner,
                spawned: true,
            },
            Err(error) => {
                eprintln!("ハイライト事前解析を始められませんでした: {error}");
                Self {
                    inner,
                    spawned: false,
                }
            }
        }
    }

    #[cfg(feature = "highlight-preanalysis")]
    pub(crate) fn production(enabled: bool) -> Self {
        Self::new(
            enabled,
            Box::new(|path, cancel| {
                let options = hl_analysis::AnalyzeOptions::highlight_video();
                hl_analysis::analyze_cached_with_cancel(
                    path,
                    &options,
                    &hl_analysis::default_cache_dir(),
                    cancel,
                )
                .map(|_| ())
                .map_err(|error| format!("{error:#}"))
            }),
        )
    }

    #[cfg(not(feature = "highlight-preanalysis"))]
    pub(crate) fn production(enabled: bool) -> Self {
        let _ = enabled;
        Self::disabled()
    }

    #[cfg(any(test, not(feature = "highlight-preanalysis")))]
    pub(crate) fn disabled() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                wake: Condvar::new(),
                analyze: Box::new(|_, _| Ok(())),
            }),
            spawned: false,
        }
    }

    pub(crate) fn enqueue(&self, paths: impl IntoIterator<Item = PathBuf>) {
        if !self.spawned {
            return;
        }
        let mut state = self.inner.state.lock().unwrap();
        if !state.enabled || state.shutdown {
            return;
        }
        let mut added = false;
        for path in paths {
            if state.members.insert(path.clone()) {
                state.queue.push_back(path);
                added = true;
            }
        }
        drop(state);
        if added {
            self.inner.wake.notify_one();
        }
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        let mut state = self.inner.state.lock().unwrap();
        state.enabled = enabled;
        if !enabled {
            state.queue.clear();
            state.members.clear();
            if let Some((_, cancel)) = &state.current {
                cancel.cancel();
            }
        }
        drop(state);
        self.inner.wake.notify_all();
    }

    pub(crate) fn set_confirmation_playback_active(&self, active: bool) {
        let mut state = self.inner.state.lock().unwrap();
        if state.playback_active == active {
            return;
        }
        state.playback_active = active;
        if active && let Some((_, cancel)) = &state.current {
            cancel.cancel();
        }
        drop(state);
        self.inner.wake.notify_all();
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.shutdown = true;
        if let Some((_, cancel)) = &state.current {
            cancel.cancel();
        }
        drop(state);
        self.inner.wake.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.inner.state.lock().unwrap().queue.len()
    }
}

fn run(inner: Arc<Inner>) {
    lower_priority();
    loop {
        let Some((path, cancel)) = next_job(&inner) else {
            return;
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (inner.analyze)(&path, &cancel)
        }))
        .unwrap_or_else(|_| Err("解析 worker が途中で終了しました".to_string()));
        let mut state = inner.state.lock().unwrap();
        if state
            .current
            .as_ref()
            .is_some_and(|(current, _)| current == &path)
        {
            state.current = None;
        }
        match result {
            Ok(()) => {
                state.members.remove(&path);
            }
            Err(_) if cancel.is_cancelled() => {
                if !state.shutdown && state.enabled {
                    // 確認再生で止めたものは部分結果を残さず、空いたら同じ実体で作り直す。
                    if !state.queue.contains(&path) {
                        state.queue.push_front(path);
                    }
                } else {
                    state.members.remove(&path);
                }
            }
            Err(error) => {
                state.members.remove(&path);
                eprintln!("ハイライト事前解析を省きました: {error}");
                inner.wake.notify_all();
            }
        }
    }
}

fn next_job(inner: &Inner) -> Option<(PathBuf, CancelToken)> {
    let mut state = inner.state.lock().unwrap();
    loop {
        if state.shutdown {
            return None;
        }
        if !state.enabled || state.playback_active || state.queue.is_empty() {
            state = inner.wake.wait(state).unwrap();
            continue;
        }
        let path = state.queue.pop_front()?;
        let cancel = CancelToken::new();
        state.current = Some((path.clone(), cancel.clone()));
        return Some((path, cancel));
    }
}

#[cfg(windows)]
fn lower_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
fn lower_priority() {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn recv<T>(rx: &mpsc::Receiver<T>) -> T {
        rx.recv_timeout(Duration::from_secs(3)).unwrap()
    }

    #[test]
    fn playback_cancels_and_requeues_analysis() {
        let (started_tx, started_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let runner = HighlightPreanalysis::new(
            true,
            Box::new(move |_, cancel| {
                started_tx.send(()).unwrap();
                assert!(cancel.wait(Duration::from_secs(3)));
                finish_tx.send(()).unwrap();
                Err("cancelled".into())
            }),
        );
        runner.enqueue([PathBuf::from("a.mp4")]);
        recv(&started_rx);
        runner.set_confirmation_playback_active(true);
        recv(&finish_rx);
        runner.set_confirmation_playback_active(false);
        recv(&started_rx);
        runner.shutdown();
    }

    #[test]
    fn enqueue_cost_is_small_enough_not_to_delay_review_start() {
        let runner = HighlightPreanalysis::new(true, Box::new(|_, _| Ok(())));
        runner.set_confirmation_playback_active(true);
        for index in 0..8 {
            runner.enqueue([PathBuf::from(format!("warm-{index}.mp4"))]);
        }
        let ((), elapsed) = cliptrim_test_support::measure(|| {
            for index in 0..1_000 {
                runner.enqueue([PathBuf::from(format!("clip-{index}.mp4"))]);
            }
        });
        let total_ms = elapsed.as_secs_f64() * 1000.0;
        let artifact = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("ClipTrim-dev-artifacts")
            .join("hl-u2-preanalysis")
            .join("preanalysis-enqueue-cost.json");
        if let Some(parent) = artifact.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(
            artifact,
            serde_json::to_string_pretty(&serde_json::json!({
                "enqueueCalls": 1000,
                "totalMs": total_ms,
                "meanMicroseconds": total_ms * 1000.0 / 1000.0,
                "note": "保存完了処理に足される enqueue の上限に近い proxy。確認再生の開始を待たせないことの測定"
            }))
            .unwrap(),
        );
        assert!(
            total_ms < 200.0,
            "1000 件 enqueue が {total_ms:.3}ms と重い"
        );
        runner.shutdown();
    }

    #[test]
    fn failure_is_not_retried_and_disable_drops_queue() {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count2 = count.clone();
        let runner = HighlightPreanalysis::new(
            true,
            Box::new(move |_, _| {
                count2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err("failed".into())
            }),
        );
        runner.enqueue([PathBuf::from("bad.mp4")]);
        let state = runner.inner.state.lock().unwrap();
        let (state, _) = runner
            .inner
            .wake
            .wait_timeout_while(state, Duration::from_secs(3), |s| !s.members.is_empty())
            .unwrap();
        assert!(state.members.is_empty());
        drop(state);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        runner.enqueue([PathBuf::from("later.mp4")]);
        runner.set_enabled(false);
        assert_eq!(runner.pending_len(), 0);
        runner.shutdown();
    }
}
