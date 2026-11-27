//! QueryPerformanceCounter helpers shared by the scanout and audio clocks.

use std::sync::OnceLock;

use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub(crate) fn frequency() -> u64 {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut frequency = 0i64;
        unsafe {
            QueryPerformanceFrequency(&mut frequency);
        }
        frequency as u64
    })
}

pub(crate) fn now_ticks() -> u64 {
    let mut counter = 0i64;
    unsafe {
        QueryPerformanceCounter(&mut counter);
    }
    counter as u64
}

pub(crate) fn ticks_to_nanos(ticks: u64) -> u128 {
    ticks as u128 * 1_000_000_000 / frequency() as u128
}

pub(crate) fn signed_ticks_duration_seconds(later: u64, earlier: u64) -> f64 {
    (later as i128 - earlier as i128) as f64 / frequency() as f64
}
