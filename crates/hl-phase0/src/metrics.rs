use std::collections::BTreeMap;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Default, Serialize)]
pub struct Stat {
    pub avg: f64,
    pub max: f64,
    pub samples: u32,
}

#[derive(Default, Serialize)]
pub struct GpuStats {
    pub engines: BTreeMap<String, Stat>,
    pub vram_mb: Stat,
    pub error: Option<String>,
}

pub struct GpuSampler {
    stop: mpsc::Sender<()>,
    join: Option<JoinHandle<GpuStats>>,
}

impl GpuSampler {
    pub fn start(luid_fragment: String) -> Self {
        Self::start_for_process(std::process::id(), luid_fragment)
    }

    pub fn start_for_process(pid: u32, luid_fragment: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let join = std::thread::spawn(move || sampler_loop(rx, pid, luid_fragment));
        Self {
            stop: tx,
            join: Some(join),
        }
    }

    pub fn stop(mut self) -> GpuStats {
        let _ = self.stop.send(());
        self.join
            .take()
            .and_then(|j| j.join().ok())
            .unwrap_or_default()
    }
}

fn sampler_loop(rx: mpsc::Receiver<()>, pid: u32, luid_fragment: String) -> GpuStats {
    unsafe {
        let mut query = PDH_HQUERY(std::ptr::null_mut());
        if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
            return GpuStats {
                error: Some("PdhOpenQueryW failed".to_string()),
                ..Default::default()
            };
        }
        let mut gpu_counter = PDH_HCOUNTER(std::ptr::null_mut());
        let mut mem_counter = PDH_HCOUNTER(std::ptr::null_mut());
        let gpu_path = wide("\\GPU Engine(*)\\Utilization Percentage");
        let mem_path = wide("\\GPU Process Memory(*)\\Dedicated Usage");
        let gpu_ok = PdhAddEnglishCounterW(
            query,
            PCWSTR::from_raw(gpu_path.as_ptr()),
            0,
            &mut gpu_counter,
        ) == 0;
        let mem_ok = PdhAddEnglishCounterW(
            query,
            PCWSTR::from_raw(mem_path.as_ptr()),
            0,
            &mut mem_counter,
        ) == 0;
        let mut stats = GpuStats::default();
        if !gpu_ok && !mem_ok {
            PdhCloseQuery(query);
            stats.error = Some("GPU performance counters are unavailable".to_string());
            return stats;
        }
        let mut engine_acc: BTreeMap<String, (f64, f64, u32)> = BTreeMap::new();
        let mut vram_acc: (f64, f64, u32) = (0.0, 0.0, 0u32);
        let prefix = format!("pid_{pid}_{luid_fragment}");
        let _ = PdhCollectQueryData(query);
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if PdhCollectQueryData(query) != 0 {
                continue;
            }
            if gpu_ok {
                let values = formatted_array(gpu_counter);
                for (name, value) in values {
                    let lower_name = name.to_ascii_lowercase();
                    if !lower_name.starts_with(&prefix) {
                        continue;
                    }
                    let kind = engine_kind(&lower_name).to_string();
                    let entry = engine_acc.entry(kind).or_default();
                    entry.0 += value;
                    entry.1 = entry.1.max(value);
                    entry.2 += 1;
                }
            }
            if mem_ok {
                let mut sum = 0.0;
                for (name, value) in formatted_array(mem_counter) {
                    if name.to_ascii_lowercase().starts_with(&prefix) {
                        sum += value;
                    }
                }
                if sum > 0.0 {
                    vram_acc.0 += sum;
                    vram_acc.1 = vram_acc.1.max(sum);
                    vram_acc.2 += 1;
                }
            }
        }
        PdhCloseQuery(query);
        stats.engines = engine_acc
            .into_iter()
            .map(|(k, (sum, max, n))| {
                (
                    k,
                    Stat {
                        avg: sum / n.max(1) as f64,
                        max,
                        samples: n,
                    },
                )
            })
            .collect();
        stats.vram_mb = Stat {
            avg: vram_acc.0 / vram_acc.2.max(1) as f64 / 1_048_576.0,
            max: vram_acc.1 / 1_048_576.0,
            samples: vram_acc.2,
        };
        stats
    }
}

fn formatted_array(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
    unsafe {
        let mut size = 0u32;
        let mut count = 0u32;
        let first =
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if first != PDH_MORE_DATA && first != 0 {
            return Vec::new();
        }
        if size == 0 || count == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        let ptr = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(ptr))
            != 0
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..count as usize {
            let item = &*ptr.add(i);
            if item.FmtValue.CStatus != 0 {
                continue;
            }
            let name = pwstr_to_string(item.szName);
            out.push((name, item.FmtValue.Anonymous.doubleValue));
        }
        out
    }
}

fn pwstr_to_string(ptr: windows::core::PWSTR) -> String {
    unsafe {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.0.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len))
    }
}

fn engine_kind(instance: &str) -> &'static str {
    let lower = instance.to_ascii_lowercase();
    if lower.contains("engtype_3d") {
        "3d"
    } else if lower.contains("video decode") {
        "video_decode"
    } else if lower.contains("video encode") {
        "video_encode"
    } else if lower.contains("video codec") {
        "video_codec_unified"
    } else if lower.contains("compute") {
        "compute"
    } else if lower.contains("copy") {
        "copy"
    } else {
        "other"
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn process_time_100ns() -> u64 {
    unsafe {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .is_err()
        {
            return 0;
        }
        filetime(kernel) + filetime(user)
    }
}

fn filetime(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

pub fn logical_cpus() -> f64 {
    std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0)
}
