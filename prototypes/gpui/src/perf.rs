//! 実測の記録（起動〜最初のフレーム、フレーム時間）。

use std::time::Instant;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// プロセス生成からの経過ミリ秒（main 到達前のローダー時間も含む）。
pub fn ms_since_process_start() -> f64 {
    unsafe {
        let mut creation = std::mem::zeroed::<FILETIME>();
        let mut exit = std::mem::zeroed::<FILETIME>();
        let mut kernel = std::mem::zeroed::<FILETIME>();
        let mut user = std::mem::zeroed::<FILETIME>();
        GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user);
        let mut now = std::mem::zeroed::<FILETIME>();
        GetSystemTimePreciseAsFileTime(&mut now);
        (ft_to_u64(now).saturating_sub(ft_to_u64(creation))) as f64 / 10_000.0
    }
}

pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[derive(Default)]
pub struct Perf {
    pub main_at: Option<Instant>,
    pub main_ms_since_process: f64,
    pub first_paint_ms_since_process: Option<f64>,
    pub first_video_frame_ms_since_process: Option<f64>,
    pub render_started: Option<Instant>,
    pub last_paint_end: Option<Instant>,
    /// 計測中だけ溜める（ms）
    pub recording: bool,
    pub work_ms: Vec<f64>,
    pub interval_ms: Vec<f64>,
}

impl Perf {
    pub fn on_render_start(&mut self) {
        self.render_started = Some(Instant::now());
    }

    pub fn on_paint_end(&mut self) {
        let now = Instant::now();
        if self.first_paint_ms_since_process.is_none() {
            self.first_paint_ms_since_process = Some(ms_since_process_start());
        }
        if self.recording {
            if let Some(start) = self.render_started {
                self.work_ms.push((now - start).as_secs_f64() * 1000.0);
            }
            if let Some(prev) = self.last_paint_end {
                self.interval_ms.push((now - prev).as_secs_f64() * 1000.0);
            }
        }
        self.last_paint_end = Some(now);
    }
}
