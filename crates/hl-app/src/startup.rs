//! Startup measurement for distribution-size/startup-footprint comparisons.

use std::path::PathBuf;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Milliseconds since process creation, including loader time before `main`.
pub fn ms_since_process_start() -> f64 {
    unsafe {
        let mut creation = std::mem::zeroed::<FILETIME>();
        let mut exit = std::mem::zeroed::<FILETIME>();
        let mut kernel = std::mem::zeroed::<FILETIME>();
        let mut user = std::mem::zeroed::<FILETIME>();
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        );
        let mut now = std::mem::zeroed::<FILETIME>();
        GetSystemTimePreciseAsFileTime(&mut now);
        (ft_to_u64(now).saturating_sub(ft_to_u64(creation))) as f64 / 10_000.0
    }
}

pub struct StartupPerf {
    main_ms_since_process: f64,
    report_path: Option<PathBuf>,
    first_paint_written: bool,
}

impl StartupPerf {
    pub fn new(main_ms_since_process: f64, report_path: Option<PathBuf>) -> Self {
        Self {
            main_ms_since_process,
            report_path,
            first_paint_written: false,
        }
    }

    pub fn on_paint_end(&mut self) {
        if self.first_paint_written {
            return;
        }
        self.first_paint_written = true;
        let first = ms_since_process_start();
        let Some(path) = &self.report_path else {
            return;
        };
        let report = serde_json::json!({
            "main_ms_since_process": self.main_ms_since_process,
            "first_paint_ms_since_process": first,
        });
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(
            path,
            serde_json::to_string_pretty(&report).unwrap_or_default(),
        ) {
            eprintln!("startup report を書けません: {e}");
        }
    }
}
