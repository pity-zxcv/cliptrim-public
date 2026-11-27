//! DXGI present scanout timing for video/audio synchronization.
//!
//! GPUI renders through a flip-model swap chain. This module records the present
//! ID submitted by the renderer, polls the swap-chain frame statistics while a
//! present is outstanding, and exposes the scanout QPC for that exact present.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_FRAME_STATISTICS_DISJOINT, DXGI_FRAME_STATISTICS, IDXGISwapChain1,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

const COMPLETED_SCANOUTS_RETAINED: usize = 256;
const DROPPED_PRESENTS_RETAINED: usize = 256;
const LATENCY_SAMPLES_RETAINED: usize = 32;

/// QPC frequency used by DXGI frame statistics and WASAPI timestamps.
pub fn query_performance_frequency() -> u64 {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut frequency = 0;
        unsafe {
            QueryPerformanceFrequency(&mut frequency)
                .expect("QueryPerformanceFrequency failed");
        }
        frequency as u64
    })
}

/// Current QueryPerformanceCounter value in ticks.
pub fn query_performance_counter_ticks() -> u64 {
    let mut counter = 0;
    unsafe { QueryPerformanceCounter(&mut counter).expect("QueryPerformanceCounter failed") };
    counter as u64
}

/// The scanout time assigned by DXGI to one submitted present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanoutFrameTiming {
    pub present_count: u32,
    /// QPC ticks immediately after the Present call returned.
    pub submitted_qpc: u64,
    /// QPC ticks at which the image reached the monitor scanout lattice.
    pub scanout_qpc: u64,
    pub present_refresh_count: u32,
}

/// Non-blocking state of the first present submitted after a QPC timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanoutAfter {
    /// The present has not been submitted or has not reached scanout yet.
    Waiting,
    Scanout(ScanoutFrameTiming),
    /// DXGI advanced past this present without displaying it.
    Dropped {
        present_count: u32,
        submitted_qpc: u64,
    },
    /// No scanout tracker exists for this window handle.
    Unavailable,
}

#[derive(Clone, Copy, Debug)]
struct PresentSubmission {
    submitted_qpc: u64,
}

#[derive(Default)]
struct ScanoutState {
    pending: BTreeMap<u32, PresentSubmission>,
    completed: BTreeMap<u32, ScanoutFrameTiming>,
    dropped: VecDeque<(u32, PresentSubmission)>,
    latency_ticks: VecDeque<u64>,
}

struct ScanoutShared {
    state: Mutex<ScanoutState>,
    condvar: Condvar,
    stop: AtomicBool,
}

pub(crate) struct ScanoutTracker {
    shared: Arc<ScanoutShared>,
    thread: Option<JoinHandle<()>>,
}

impl ScanoutTracker {
    pub(crate) fn new(hwnd: HWND, swap_chain: IDXGISwapChain1) -> Self {
        let shared = Arc::new(ScanoutShared {
            state: Mutex::new(ScanoutState::default()),
            condvar: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        register_tracker(hwnd, &shared);
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("gpui-scanout-stats".to_string())
            .spawn(move || scanout_thread(thread_shared, swap_chain))
            .expect("failed to spawn scanout statistics thread");
        Self {
            shared,
            thread: Some(thread),
        }
    }

    pub(crate) fn record_submission(&self, present_count: u32, submitted_qpc: u64) {
        if present_count == 0 {
            return;
        }
        if let Ok(mut state) = self.shared.state.lock() {
            state
                .pending
                .insert(present_count, PresentSubmission { submitted_qpc });
            self.shared.condvar.notify_one();
        }
    }
}

impl Drop for ScanoutTracker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.condvar.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn trackers() -> &'static Mutex<HashMap<isize, Weak<ScanoutShared>>> {
    static TRACKERS: OnceLock<Mutex<HashMap<isize, Weak<ScanoutShared>>>> = OnceLock::new();
    TRACKERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_tracker(hwnd: HWND, shared: &Arc<ScanoutShared>) {
    let key = hwnd.0 as isize;
    if let Ok(mut trackers) = trackers().lock() {
        trackers.retain(|_, tracker| tracker.strong_count() > 0);
        trackers.insert(key, Arc::downgrade(shared));
    }
}

fn tracker_for_hwnd(hwnd: isize) -> Option<Arc<ScanoutShared>> {
    let trackers = trackers().lock().ok()?;
    trackers.get(&hwnd)?.upgrade()
}

/// Return the first present submitted after `submitted_after_qpc`, if that
/// present has reached a terminal scanout state. This function never blocks.
pub fn scanout_after(hwnd: isize, submitted_after_qpc: u64) -> ScanoutAfter {
    let Some(shared) = tracker_for_hwnd(hwnd) else {
        return ScanoutAfter::Unavailable;
    };
    let Ok(state) = shared.state.lock() else {
        return ScanoutAfter::Unavailable;
    };

    let mut candidate: Option<(u32, PresentSubmission, bool, bool)> = None;
    let mut replace_candidate = |present_count,
                               submission,
                               completed,
                               dropped| {
        if candidate
            .as_ref()
            .is_none_or(|(candidate_count, _, _, _)| present_count < *candidate_count)
        {
            candidate = Some((present_count, submission, completed, dropped));
        }
    };
    for (present_count, submission) in &state.pending {
        if submission.submitted_qpc >= submitted_after_qpc {
            replace_candidate(*present_count, *submission, false, false);
        }
    }
    for (present_count, timing) in &state.completed {
        if timing.submitted_qpc >= submitted_after_qpc {
            replace_candidate(
                *present_count,
                PresentSubmission {
                    submitted_qpc: timing.submitted_qpc,
                },
                true,
                false,
            );
        }
    }
    for (present_count, submission) in &state.dropped {
        if submission.submitted_qpc >= submitted_after_qpc {
            replace_candidate(*present_count, *submission, false, true);
        }
    }

    match candidate {
        Some((present_count, _, true, false)) => {
            ScanoutAfter::Scanout(state.completed[&present_count])
        }
        Some((present_count, submission, false, true)) => ScanoutAfter::Dropped {
            present_count,
            submitted_qpc: submission.submitted_qpc,
        },
        Some(_) | None => ScanoutAfter::Waiting,
    }
}

/// Median Present-to-scanout latency recently observed for this window.
pub fn scanout_latency_seconds(hwnd: isize) -> Option<f64> {
    let shared = tracker_for_hwnd(hwnd)?;
    let state = shared.state.lock().ok()?;
    if state.latency_ticks.is_empty() {
        return None;
    }
    let mut samples: Vec<u64> = state.latency_ticks.iter().copied().collect();
    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    Some(median as f64 / query_performance_frequency() as f64)
}

/// Current compositor refresh period in seconds, when DWM exposes it.
pub fn scanout_refresh_period_seconds() -> Option<f64> {
    let ticks = refresh_period_qpc_ticks()?;
    Some(ticks as f64 / query_performance_frequency() as f64)
}

fn scanout_thread(shared: Arc<ScanoutShared>, swap_chain: IDXGISwapChain1) {
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        let has_pending = {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            while state.pending.is_empty() && !shared.stop.load(Ordering::Relaxed) {
                let Ok(waited) = shared.condvar.wait(state) else {
                    return;
                };
                state = waited;
            }
            if shared.stop.load(Ordering::Relaxed) {
                return;
            }
            !state.pending.is_empty()
        };
        if has_pending {
            poll_frame_statistics(&shared, &swap_chain);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn poll_frame_statistics(shared: &Arc<ScanoutShared>, swap_chain: &IDXGISwapChain1) {
    let mut stats = DXGI_FRAME_STATISTICS::default();
    let result = unsafe { swap_chain.GetFrameStatistics(&mut stats) };
    let usable = match result {
        Ok(()) => true,
        Err(error) => error.code() == DXGI_ERROR_FRAME_STATISTICS_DISJOINT,
    };
    if !usable || stats.PresentCount == 0 || stats.SyncQPCTime == 0 {
        return;
    }
    let Some(refresh_period) = refresh_period_qpc_ticks() else {
        return;
    };
    let refresh_delta = stats
        .SyncRefreshCount
        .saturating_sub(stats.PresentRefreshCount) as u64;
    let scanout_qpc =
        (stats.SyncQPCTime as u64).saturating_sub(refresh_delta.saturating_mul(refresh_period));
    let present_count = stats.PresentCount;

    let Ok(mut state) = shared.state.lock() else {
        return;
    };

    // A jump over a pending ID means DXGI discarded that queued present rather
    // than scanning it out. Keep enough of the trail for callers to stop waiting.
    let skipped: Vec<u32> = state
        .pending
        .range(..present_count)
        .map(|(count, _)| *count)
        .collect();
    for count in skipped {
        if let Some(submission) = state.pending.remove(&count) {
            state.dropped.push_back((count, submission));
            while state.dropped.len() > DROPPED_PRESENTS_RETAINED {
                state.dropped.pop_front();
            }
        }
    }

    if let Some(submission) = state.pending.remove(&present_count) {
        let timing = ScanoutFrameTiming {
            present_count,
            submitted_qpc: submission.submitted_qpc,
            scanout_qpc,
            present_refresh_count: stats.PresentRefreshCount,
        };
        state
            .latency_ticks
            .push_back(scanout_qpc.saturating_sub(submission.submitted_qpc));
        while state.latency_ticks.len() > LATENCY_SAMPLES_RETAINED {
            state.latency_ticks.pop_front();
        }
        state.completed.insert(present_count, timing);
        while state.completed.len() > COMPLETED_SCANOUTS_RETAINED {
            state.completed.pop_first();
        }
    }
}

fn refresh_period_qpc_ticks() -> Option<u64> {
    let frequency = query_performance_frequency();
    let mut timing_info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing_info) }.ok()?;
    let minimum = frequency / 1000;
    if timing_info.qpcRefreshPeriod >= minimum {
        return Some(timing_info.qpcRefreshPeriod);
    }
    let numerator = timing_info.rateRefresh.uiNumerator as u64;
    let denominator = timing_info.rateRefresh.uiDenominator as u64;
    if numerator == 0 || denominator == 0 {
        return None;
    }
    Some(frequency.saturating_mul(denominator).div_ceil(numerator))
}
