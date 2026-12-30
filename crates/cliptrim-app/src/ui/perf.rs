//! 実測（prototypes/gpui/src/perf.rs から移植）: 1 フレームの作業時間（render → paint の終わり）と
//! フレーム間隔。`--bench` ではタイムラインの端のドラッグとホバーを 360 フレーム流して p50/p95 を書く。

use std::path::PathBuf;
use std::sync::OnceLock;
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

/// 画面の時計（ms）。ホバーの色の移り変わりに使う。
pub fn now_ms() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

static STARTUP_REPORT: OnceLock<PathBuf> = OnceLock::new();

pub fn set_startup_report(path: PathBuf) {
    let _ = STARTUP_REPORT.set(path);
}

fn startup_report_path() -> Option<&'static PathBuf> {
    STARTUP_REPORT.get()
}

#[derive(Default)]
pub struct Perf {
    pub main_ms_since_process: f64,
    pub first_paint_ms_since_process: Option<f64>,
    render_started: Option<Instant>,
    last_paint_end: Option<Instant>,
    recording: bool,
    work_ms: Vec<f64>,
    interval_ms: Vec<f64>,
    first_video_ms: Option<f64>,
    video_frames: u64,
}

impl Perf {
    pub(super) fn on_video_frame(&mut self) {
        self.first_video_ms
            .get_or_insert_with(ms_since_process_start);
        self.video_frames += 1;
    }
    pub(super) fn video_stats(&self) -> (Option<f64>, u64) {
        (self.first_video_ms, self.video_frames)
    }
    pub(super) fn start_recording(&mut self) {
        self.recording = true;
    }
    pub(super) fn stop_recording(&mut self) {
        self.recording = false;
    }
    pub(super) fn collect_frame(&mut self, bench: &mut Bench, frame: u32) {
        let (work, interval) = if frame <= BENCH_PHASE {
            (&mut bench.drag_work, &mut bench.drag_interval)
        } else {
            (&mut bench.hover_work, &mut bench.hover_interval)
        };
        work.append(&mut self.work_ms);
        interval.append(&mut self.interval_ms);
    }

    pub fn new(main_ms_since_process: f64) -> Self {
        Self {
            main_ms_since_process,
            ..Default::default()
        }
    }

    pub fn on_render_start(&mut self) {
        self.render_started = Some(Instant::now());
    }

    pub fn on_paint_end(&mut self) {
        let now = Instant::now();
        if self.first_paint_ms_since_process.is_none() {
            let first = ms_since_process_start();
            self.first_paint_ms_since_process = Some(first);
            if let Some(path) = startup_report_path() {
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

/// 自動の計測（`--bench`）。
pub struct Bench {
    pub frame: u32,
    pub out: PathBuf,
    pub exit_after: bool,
    /// フェーズごとの作業時間（ドラッグ / ホバー）。
    pub drag_work: Vec<f64>,
    pub hover_work: Vec<f64>,
    pub drag_interval: Vec<f64>,
    pub hover_interval: Vec<f64>,
}

/// 1 フェーズのフレーム数。
pub const BENCH_PHASE: u32 = 180;

impl Bench {
    pub fn new(out: PathBuf, exit_after: bool) -> Self {
        Self {
            frame: 0,
            out,
            exit_after,
            drag_work: Vec::new(),
            hover_work: Vec::new(),
            drag_interval: Vec::new(),
            hover_interval: Vec::new(),
        }
    }
}

pub fn stats(v: &[f64]) -> serde_json::Value {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    serde_json::json!({
        "n": s.len(),
        "p50": percentile(&s, 0.5),
        "p95": percentile(&s, 0.95),
        "max": s.last().copied().unwrap_or(0.0),
    })
}
