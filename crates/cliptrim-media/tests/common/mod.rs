//! 試験用の共通部品（C# `MediaTestEnvironment` / `FakeMpvPipeServer` /
//! `StallAfterFirstReadPipeServer` / `NativeProcessControl` / `MediaFixtures`）。
#![allow(dead_code)]
#![allow(unused_imports)]

use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENABLE_VARIABLE: &str = "CLIPTRIM_MEDIA_TESTS";
pub const SAMPLE_PATH_VARIABLE: &str = "CLIPTRIM_MEDIA_SAMPLE";
pub const DEFAULT_SAMPLE_PATH: &str = r"D:\obs\Replay 2026-11-07 15-13-25.mp4";

/// 実素材試験の実行条件（C# `MediaTestEnvironment.Enabled`）。
pub fn enabled() -> bool {
    std::env::var(ENABLE_VARIABLE).ok().as_deref() == Some("1")
}

pub fn sample_path() -> String {
    std::env::var(SAMPLE_PATH_VARIABLE)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_SAMPLE_PATH.to_string())
}

/// 実素材が使える場合だけ `Some(())`、使えなければスキップ理由。
pub fn can_run_sample() -> Result<(), String> {
    if !enabled() {
        return Err(format!(
            "環境変数 {ENABLE_VARIABLE}=1 が設定されていないためスキップしました。"
        ));
    }
    if !Path::new(&sample_path()).is_file() {
        return Err(format!("実素材が見つかりません: {}", sample_path()));
    }
    Ok(())
}

/// スキップ条件付きのテスト前置。`false` を返したら早期 return する。
#[macro_export]
macro_rules! require_sample {
    () => {
        if let Err(reason) = $crate::common::can_run_sample() {
            eprintln!("SKIP: {reason}");
            return;
        }
    };
}

/// 破棄で消える一時フォルダ（C# `TemporaryOutputDirectory`）。
pub struct TemporaryOutputDirectory(pub PathBuf);

impl TemporaryOutputDirectory {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir()
            .join("cliptrim-test")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn combine(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TemporaryOutputDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 呼び出しを別スレッドで行い、見張り時間内の結果だけを取る（C# `WaitAsync(Watchdog)`）。
/// 見張り時間を超えたら panic する（取り残したスレッドはテスト終了時に破棄される）。
pub fn with_watchdog<T: Send + 'static>(
    watchdog: Duration,
    label: &str,
    call: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(call());
    });
    match rx.recv_timeout(watchdog) {
        Ok(value) => value,
        Err(_) => panic!("{label} が見張り時間 {watchdog:?} を超えました（ハングの疑い）"),
    }
}

// ---- 名前付きパイプの偽サーバー（Windows のみ） ----

#[cfg(windows)]
pub mod pipe_server {
    use std::fs::File;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::windows::io::FromRawHandle;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    /// パイプのバッファーを小さくして、1 MiB の要求が書き込みで詰まるようにする。
    const PIPE_BUFFER_SIZE: u32 = 4096;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn unique_pipe_name() -> String {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        format!("cliptrim-test-{}-{id}", std::process::id())
    }

    fn create_server_pipe(pipe_name: &str) -> File {
        let path = format!("\\\\.\\pipe\\{pipe_name}");
        let handle = unsafe {
            CreateNamedPipeW(
                wide(&path).as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER_SIZE,
                PIPE_BUFFER_SIZE,
                0,
                std::ptr::null(),
            )
        };
        assert!(!handle.is_null(), "CreateNamedPipeW に失敗しました");
        unsafe { File::from_raw_handle(handle) }
    }

    /// 接続を受けてからの振る舞い。
    pub enum Mode {
        /// 接続だけ受けて要求を読まない（応答しない mpv）。
        Silent,
        /// 要求を読んで成功応答を返す（正常な mpv）。
        Echo,
        /// 先頭 1 バイトだけ読み、以降は読まずに保持する（書き込みを詰まらせる）。
        StallAfterFirstRead,
    }

    /// 試験用の mpv 代替サーバー。Drop で接続を閉じる。
    pub struct FakeMpvPipeServer {
        pub pipe_path: String,
        stop: Arc<(Mutex<bool>, Condvar)>,
        /// StallAfterFirstRead: 先頭バイトを読んだ時点で立つ。
        first_bytes: Arc<(Mutex<bool>, Condvar)>,
        worker: Option<JoinHandle<()>>,
    }

    impl FakeMpvPipeServer {
        pub fn create(mode: Mode) -> Self {
            let pipe_name = unique_pipe_name();
            let pipe_path = format!("\\\\.\\pipe\\{pipe_name}");
            let file = create_server_pipe(&pipe_name);
            let stop = Arc::new((Mutex::new(false), Condvar::new()));
            let first_bytes = Arc::new((Mutex::new(false), Condvar::new()));
            let worker = {
                let stop = stop.clone();
                let first_bytes = first_bytes.clone();
                std::thread::spawn(move || run_server(file, mode, stop, first_bytes))
            };
            Self {
                pipe_path,
                stop,
                first_bytes,
                worker: Some(worker),
            }
        }

        /// StallAfterFirstRead の先頭バイト到着を待つ。到着したら true。
        pub fn wait_first_bytes(&self, timeout: Duration) -> bool {
            let (lock, condvar) = &*self.first_bytes;
            let mut arrived = lock.lock().unwrap();
            let deadline = std::time::Instant::now() + timeout;
            while !*arrived {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return false;
                }
                let (guard, _) = condvar.wait_timeout(arrived, remaining).unwrap();
                arrived = guard;
            }
            true
        }
    }

    impl Drop for FakeMpvPipeServer {
        fn drop(&mut self) {
            {
                let (lock, condvar) = &*self.stop;
                *lock.lock().unwrap() = true;
                condvar.notify_all();
            }
            // 読み取り中のスレッドはクライアント切断・パイプ破棄で終わる。
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn run_server(
        mut file: File,
        mode: Mode,
        stop: Arc<(Mutex<bool>, Condvar)>,
        first_bytes: Arc<(Mutex<bool>, Condvar)>,
    ) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            ConnectNamedPipe(file.as_raw_handle() as HANDLE, std::ptr::null_mut());
        }

        match mode {
            Mode::Silent => {
                // 要求を読まない。接続を保持したまま終了合図を待つ。
                wait_stopped(&stop);
            }
            Mode::StallAfterFirstRead => {
                let mut byte = [0u8; 1];
                if file.read(&mut byte).is_ok() {
                    let (lock, condvar) = &*first_bytes;
                    *lock.lock().unwrap() = true;
                    condvar.notify_all();
                }
                wait_stopped(&stop);
            }
            Mode::Echo => {
                let mut reader = BufReader::new(file.try_clone().unwrap());
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if let Some(request_id) = request_id_of(&line) {
                                let response = format!(
                                    "{{\"request_id\":{request_id},\"error\":\"success\",\"data\":\"ok\"}}\n"
                                );
                                if file.write_all(response.as_bytes()).is_err() {
                                    break;
                                }
                            }
                            if stopped(&stop) {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    fn stopped(stop: &Arc<(Mutex<bool>, Condvar)>) -> bool {
        *stop.0.lock().unwrap()
    }

    fn wait_stopped(stop: &Arc<(Mutex<bool>, Condvar)>) {
        let (lock, condvar) = &**stop;
        let mut flag = lock.lock().unwrap();
        while !*flag {
            let (guard, _) = condvar
                .wait_timeout(flag, Duration::from_millis(100))
                .unwrap();
            flag = guard;
        }
    }

    /// 要求 JSON から request_id を取り出す（取れなければ None）。
    fn request_id_of(line: &str) -> Option<i64> {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        value.get("request_id")?.as_i64()
    }
}

#[cfg(windows)]
pub use pipe_server::{FakeMpvPipeServer, Mode as PipeServerMode};

// ---- プロセス制御（Windows のみ） ----

#[cfg(windows)]
pub mod process_control {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME,
        PROCESS_TERMINATE, TerminateProcess,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    type NtRoutine = unsafe extern "system" fn(*mut core::ffi::c_void) -> i32;

    fn nt_routine(name: &[u8]) -> Option<NtRoutine> {
        unsafe {
            let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
            if ntdll.is_null() {
                return None;
            }
            let address = GetProcAddress(ntdll, name.as_ptr());
            address.map(|p| std::mem::transmute::<_, NtRoutine>(p))
        }
    }

    /// 全スレッドを一時停止する（C# `NativeProcessControl.TrySuspend`）。
    pub fn try_suspend(process_id: u32) -> Result<(), String> {
        nt_call("NtSuspendProcess", process_id)
    }

    /// 一時停止を解除する（C# `NativeProcessControl.TryResume`）。
    pub fn try_resume(process_id: u32) -> Result<(), String> {
        nt_call("NtResumeProcess", process_id)
    }

    fn nt_call(name: &str, process_id: u32) -> Result<(), String> {
        let wide_name: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
        let Some(routine) = nt_routine(&wide_name) else {
            return Err(format!("{name} を解決できませんでした"));
        };
        unsafe {
            let process = OpenProcess(PROCESS_SUSPEND_RESUME, 0, process_id);
            if process.is_null() {
                return Err(format!("OpenProcess に失敗しました（pid {process_id}）"));
            }
            let status = routine(process);
            CloseHandle(process);
            if status == 0 {
                Ok(())
            } else {
                Err(format!("{name} が NTSTATUS {status:#x} を返しました"))
            }
        }
    }

    /// プロセスを強制終了する（C# `Process.Kill`）。
    pub fn kill(process_id: u32) -> bool {
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, process_id);
            if process.is_null() {
                return false;
            }
            let ok = TerminateProcess(process, 1) != 0;
            CloseHandle(process);
            ok
        }
    }

    /// プロセスが生きているか（C# `IsProcessAlive`）。
    pub fn is_alive(process_id: u32) -> bool {
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id);
            if process.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(process, &mut code) != 0;
            CloseHandle(process);
            ok && code == STILL_ACTIVE as u32
        }
    }
}

#[cfg(windows)]
pub use process_control::{is_alive, kill, try_resume, try_suspend};

/// 試験用の短い MP4 を ffmpeg で作る（C# `MediaFixtures`）。
/// ffmpeg が使えない環境では None（呼び出し側はスキップ）。
pub fn create_fixture(
    locator: &cliptrim_media::tools::MediaToolLocator,
    cancel: &cliptrim_media::CancelToken,
) -> Option<String> {
    use cliptrim_media::tools::MediaToolKind;
    let ffmpeg = locator.try_resolve(MediaToolKind::Ffmpeg, cancel)?;
    let directory = std::env::temp_dir()
        .join("cliptrim-media-fixtures")
        .join(std::process::id().to_string());
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join("fixture.mp4");
    if path.is_file()
        && std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        return Some(path.to_string_lossy().into_owned());
    }

    let arguments = [
        "-hide_banner",
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=240:duration=6",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=6",
        "-c:v",
        "libx265",
        "-preset",
        "ultrafast",
        "-x265-params",
        "keyint=250:min-keyint=250:scenecut=0:bframes=0",
        "-pix_fmt",
        "yuv420p",
        "-tag:v",
        "hev1",
        "-video_track_timescale",
        "15360",
        "-fps_mode",
        "cfr",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-ac",
        "2",
        "-shortest",
        path.to_str()?,
    ];
    let status = std::process::Command::new(&ffmpeg.executable_path)
        .args(arguments)
        .output()
        .ok()?;
    if status.status.success() && path.is_file() {
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    }
}
