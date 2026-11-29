use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

static ACTIVE_LEASES: OnceLock<Mutex<usize>> = OnceLock::new();

fn lease_count() -> &'static Mutex<usize> {
    ACTIVE_LEASES.get_or_init(|| Mutex::new(0))
}

/// Process-wide Media Foundation reference counted lease.
///
/// `MFStartup` has process-wide state but must still be paired with
/// `MFShutdown`. Each COM object that can outlive the scope which created it
/// (GPU device manager, decoder MFT, source reader use scope) owns one lease;
/// the last drop performs the shutdown exactly once.
pub(crate) struct MediaFoundationLease {
    _private: (),
}

impl MediaFoundationLease {
    pub(crate) fn acquire() -> Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut count = lease_count().lock().unwrap();
        if *count == 0 {
            unsafe {
                MFStartup(MF_VERSION, 0).context("MFStartup failed")?;
            }
        }
        *count += 1;
        Ok(Self { _private: () })
    }
}

impl Drop for MediaFoundationLease {
    fn drop(&mut self) {
        let mut count = lease_count().lock().unwrap();
        *count = count.saturating_sub(1);
        if *count == 0 {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
}
