//! Media.Tests の試験インフラ（`MediaFixtures` / `MediaTestEnvironment` /
//! `ProbeJson` / `TemporaryOutputDirectory` / `FakeMpvPipeServer` /
//! `StallAfterFirstReadPipeServer` / `NativeProcessControl`）の移植。
//!
//! 各試験バイナリは必要な物だけ使うため dead_code を許可する。
#![allow(dead_code)]
#![allow(unused_imports)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};

/// `MediaTestEnvironment.EnableVariable`。
pub const ENABLE_VARIABLE: &str = "CLIPTRIM_MEDIA_TESTS";

/// `MediaTestEnvironment.SamplePathVariable`。
pub const SAMPLE_PATH_VARIABLE: &str = "CLIPTRIM_MEDIA_SAMPLE";

/// `MediaTestEnvironment.DefaultSamplePath`。
pub const DEFAULT_SAMPLE_PATH: &str = r"D:\obs\Replay 2026-11-07 15-13-25.mp4";

pub fn media_tests_enabled() -> bool {
    let enabled = std::env::var(ENABLE_VARIABLE).as_deref() == Ok("1");
    if ci_mode() {
        eprintln!("SKIP: CLIPTRIM_CI=1 では ffmpeg/ffprobe または実素材を使う試験を実行しません");
        return false;
    }
    enabled
}

pub fn ci_mode() -> bool {
    std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1")
}

/// CI では実行しない試験の前置。true を返したら早期 return する。
pub fn skip_ci(reason: &str) -> bool {
    if ci_mode() {
        eprintln!("SKIP: CLIPTRIM_CI=1 では{reason}を使う試験を実行しません");
        return true;
    }
    false
}

/// `enabled()` の別名（C# `MediaTestEnvironment.Enabled`）。
pub fn enabled() -> bool {
    media_tests_enabled()
}

pub fn sample_path() -> String {
    std::env::var(SAMPLE_PATH_VARIABLE)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_SAMPLE_PATH.to_string())
}

/// `CanRunSample` 相当。実素材試験の実行可否と理由。
pub fn can_run_sample() -> Result<(), String> {
    if ci_mode() {
        return Err(
            "CLIPTRIM_CI=1 では ffmpeg/ffprobe または実素材を使う試験を実行しません".to_string(),
        );
    }
    if !media_tests_enabled() {
        return Err(format!(
            "環境変数 {ENABLE_VARIABLE}=1 が設定されていないためスキップしました。"
        ));
    }
    let path = sample_path();
    if !Path::new(&path).is_file() {
        return Err(format!("実素材が見つかりません: {path}"));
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

// ============================== MediaFixtures ==============================

const KEY_FRAME_INTERVAL: i32 = 250;

static SHARED_FIXTURE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// 共有の fixture（HEVC Main 8bit 4:2:0 + AAC-LC、240fps、time_base 1/15360）。
/// 生成できない環境では None を返し、呼び出し側は試験をスキップする。
pub fn media_fixture() -> Option<&'static Path> {
    SHARED_FIXTURE.get_or_init(build_fixture).as_deref()
}

/// fixture の複製を作る（更新時刻の試験に使う）。
pub fn create_fixture_copy(destination: &Path) -> Option<PathBuf> {
    let source = media_fixture()?;
    std::fs::copy(source, destination).ok()?;
    Some(destination.to_path_buf())
}

fn build_fixture() -> Option<PathBuf> {
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
        .ok()?;
    let directory =
        std::env::temp_dir().join(format!("cliptrim-media-fixtures-{}", std::process::id()));
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join("fixture.mp4");
    if path.is_file()
        && std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        return Some(path);
    }

    let status = std::process::Command::new(&ffmpeg.executable_path)
        .args([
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
            &format!(
                "keyint={KEY_FRAME_INTERVAL}:min-keyint={KEY_FRAME_INTERVAL}:scenecut=0:bframes=0"
            ),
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
        ])
        .arg(&path)
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;

    if !status.success() || !path.is_file() {
        return None;
    }
    Some(path)
}

/// 試験用の短い MP4 を ffmpeg で作る（呼び出し側のロケーターを使う版）。
/// ffmpeg が使えない環境では None（呼び出し側はスキップ）。
pub fn create_fixture(
    locator: &cliptrim_media::tools::MediaToolLocator,
    cancel: &cliptrim_media::CancelToken,
) -> Option<String> {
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

// ============================== ProbeJson ==============================

/// `ProbeJson.Build` の引数。実素材と同じ形（pos/size/nb_frames が文字列）を再現する。
#[derive(Debug, Clone)]
pub struct ProbeJsonSpec {
    pub format_name: String,
    pub video_codec: String,
    pub video_profile: String,
    pub pixel_format: String,
    pub video_codec_tag: String,
    pub has_b_frames: i32,
    pub color_transfer: String,
    pub r_frame_rate: String,
    pub average_frame_rate: String,
    pub video_stream_count: i32,
    pub audio_stream_count: i32,
    pub audio_codec: String,
    pub audio_profile: String,
    pub video_width: i32,
    pub video_height: i32,
    pub extradata_size: i32,
    pub level: i32,
}

impl Default for ProbeJsonSpec {
    fn default() -> Self {
        Self {
            format_name: "mov,mp4,m4a,3gp,3g2,mj2".to_string(),
            video_codec: "hevc".to_string(),
            video_profile: "Main".to_string(),
            pixel_format: "yuv420p".to_string(),
            video_codec_tag: "hev1".to_string(),
            has_b_frames: 0,
            color_transfer: "bt709".to_string(),
            r_frame_rate: "240/1".to_string(),
            average_frame_rate: "240/1".to_string(),
            video_stream_count: 1,
            audio_stream_count: 1,
            audio_codec: "aac".to_string(),
            audio_profile: "LC".to_string(),
            video_width: 2560,
            video_height: 1440,
            extradata_size: 119,
            level: 156,
        }
    }
}

impl ProbeJsonSpec {
    pub fn build(&self) -> String {
        let mut builder = String::from("{\"streams\":[");
        let mut stream_index = 0;

        for _ in 0..self.video_stream_count {
            if stream_index > 0 {
                builder.push(',');
            }
            builder.push_str(&format!(
                "{{\"index\":{stream_index},\"codec_name\":\"{vc}\",\"codec_long_name\":\"H.265 / HEVC\",\"profile\":\"{vp}\",\"codec_type\":\"video\",\"codec_tag_string\":\"{vct}\",\"codec_tag\":\"0x31766568\",\"width\":{vw},\"height\":{vh},\"coded_width\":{vw},\"coded_height\":{vh},\"has_b_frames\":{hbf},\"sample_aspect_ratio\":\"1:1\",\"display_aspect_ratio\":\"16:9\",\"pix_fmt\":\"{pf}\",\"level\":{level},\"color_range\":\"tv\",\"color_space\":\"bt709\",\"color_transfer\":\"{ct}\",\"color_primaries\":\"bt709\",\"r_frame_rate\":\"{rfr}\",\"avg_frame_rate\":\"{afr}\",\"time_base\":\"1/15360\",\"start_pts\":0,\"duration_ts\":2750464,\"duration\":\"179.066667\",\"bit_rate\":\"106079806\",\"nb_frames\":\"42976\",\"extradata_size\":{eds},\"disposition\":{{\"default\":1}},\"tags\":{{\"language\":\"und\",\"handler_name\":\"VideoHandler\"}}}}",
                stream_index = stream_index,
                vc = self.video_codec,
                vp = self.video_profile,
                vct = self.video_codec_tag,
                vw = self.video_width,
                vh = self.video_height,
                hbf = self.has_b_frames,
                pf = self.pixel_format,
                level = self.level,
                ct = self.color_transfer,
                rfr = self.r_frame_rate,
                afr = self.average_frame_rate,
                eds = self.extradata_size,
            ));
            stream_index += 1;
        }

        for _ in 0..self.audio_stream_count {
            if stream_index > 0 {
                builder.push(',');
            }
            builder.push_str(&format!(
                "{{\"index\":{stream_index},\"codec_name\":\"{ac}\",\"codec_long_name\":\"AAC\",\"profile\":\"{ap}\",\"codec_type\":\"audio\",\"codec_tag_string\":\"mp4a\",\"codec_tag\":\"0x6134706d\",\"sample_fmt\":\"fltp\",\"sample_rate\":\"48000\",\"channels\":2,\"channel_layout\":\"stereo\",\"initial_padding\":0,\"time_base\":\"1/48000\",\"start_pts\":0,\"duration_ts\":8594432,\"duration\":\"179.050667\",\"bit_rate\":\"163925\",\"nb_frames\":\"8393\",\"extradata_size\":5,\"disposition\":{{\"default\":1}},\"tags\":{{\"language\":\"und\",\"handler_name\":\"SoundHandler\",\"name\":\"Track1\"}}}}",
                stream_index = stream_index,
                ac = self.audio_codec,
                ap = self.audio_profile,
            ));
            stream_index += 1;
        }

        builder.push_str("],\"format\":");
        builder.push_str(&format!(
            "{{\"filename\":\"D:\\\\obs\\\\sample.mp4\",\"nb_streams\":{stream_index},\"format_name\":\"{fn_}\",\"format_long_name\":\"QuickTime / MOV\",\"start_time\":\"0.000000\",\"duration\":\"179.066667\",\"size\":\"2378388311\",\"bit_rate\":\"106257109\",\"probe_score\":100,\"tags\":{{\"major_brand\":\"isom\",\"minor_version\":\"512\",\"compatible_brands\":\"isomiso2mp41\",\"encoder\":\"Lavf61.1.100\"}}}}",
            stream_index = stream_index,
            fn_ = self.format_name,
        ));
        builder.push('}');
        builder
    }
}

pub fn probe_json() -> String {
    ProbeJsonSpec::default().build()
}

// ============================== TemporaryOutputDirectory ==============================

/// `TemporaryOutputDirectory` 相当。Drop で再帰削除する。
pub struct TempDir {
    pub root: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("cliptrim-{name}-{}", uuid_like()));
        std::fs::create_dir_all(&root).expect("create temp dir");
        Self { root }
    }

    pub fn combine(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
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

/// GUID 風の一意な接尾辞（外部依存を増やさない簡易版）。
pub fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{nanos:x}{:04x}{:x}", std::process::id() as u64, counter)
}

// ============================== 時刻 ==============================

/// .NET UTC ticks を SystemTime にしてファイルの更新時刻へ書く
/// （`File.SetLastWriteTimeUtc` 相当）。
pub fn set_last_write_utc_ticks(path: &Path, utc_ticks: i64) {
    let nanos = (utc_ticks - cliptrim_core::Timestamp::UNIX_EPOCH_TICKS) * 100;
    let time = if nanos >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::from_nanos(nanos as u64)
    } else {
        std::time::UNIX_EPOCH - std::time::Duration::from_nanos((-nanos) as u64)
    };
    let file = std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open for set_modified");
    file.set_modified(time).expect("set_modified");
}

// ============================== 見張り ==============================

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

// ============================== 名前付きパイプの偽サーバー（Windows のみ） ==============================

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

// ============================== プロセス制御（Windows のみ） ==============================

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
