//! 外部ツール（ffmpeg / ffprobe / mpv）をシェル経由せずに起動する共通処理
//! （C# `ClipTrim.Media.Internal.ProcessRunner`）。
//!
//! 引数は `Command::arg` で1要素ずつ渡す（シェル文字列を組み立てない・design §8）。
//! 出力は UTF-8 として読む。色制御シーケンスを抑えるため `AV_LOG_FORCE_NOCOLOR=1`
//! を子プロセスの環境へ足す。
//!
//! 待機は `WaitForSingleObject` で行い、ポーリングで CPU を回さない。
//! 子プロセスは Job Object（KILL_ON_JOB_CLOSE）へ入れて、アプリが落ちても孤児にしない。
//! 呼び出し側の中止（`CancelToken`）と期限切れ（`MediaError::Tool`）は C# と同じく区別する。

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::fmt;

/// `CREATE_NO_WINDOW`（コンソールを作らない。GUI アプリからの起動前提）。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// kill してから終了を待つ上限（C# `ProcessRunner.KillGracePeriod`）。
pub const KILL_GRACE_PERIOD: Duration = Duration::from_secs(5);

/// 終了待機の刻み。中止の応答性とイベント待機のバランス。
const WAIT_SLICE: Duration = Duration::from_millis(100);

/// CPU 優先度。probe・索引・サムネイル・波形・検証は BelowNormal とする（technical-spec §3）。
/// 再生用の mpv は対話処理なので下げない（`None` を渡す）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessPriority {
    BelowNormal,
}

/// 外部ツールの終了コードと出力（C# `ProcessCapture`）。
#[derive(Debug, Clone)]
pub struct ProcessCapture {
    pub exit_code: i32,
    pub standard_output: String,
    pub standard_error: String,
}

/// `ProcessStartInfo` 相当の `Command` を組み立てる。
///
/// 標準入出力はすべてパイプへ向け、読み取りは UTF-8 として行う
/// （ツールはパイプへ UTF-8 で書き出す。規定のコードページで読むと
/// マルチバイト文字の末尾バイトが区切りを飲み込み JSON を壊す）。
pub fn create_command(executable_path: &str, arguments: &[String]) -> MediaResult<Command> {
    if executable_path.trim().is_empty() {
        return Err(MediaError::input("実行ファイルのパスが空です"));
    }

    let mut command = Command::new(executable_path);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 色制御シーケンスが混ざると stderr の解析が壊れるため、ツール側の色付けを無効にする。
        .env("AV_LOG_FORCE_NOCOLOR", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(command)
}

/// プロセスを起動する。失敗は日本語メッセージの `MediaError::Tool` へ包む。
/// 優先度の設定と Job Object への登録は行わない（[`spawn_process`] か呼び出し側で行う）。
pub fn start_process(command: &mut Command) -> MediaResult<Child> {
    let file_name = command.get_program().to_string_lossy().into_owned();
    match command.spawn() {
        Ok(child) => Ok(child),
        Err(error) => {
            let detail = error
                .raw_os_error()
                .map(|code| format!("（{code}）"))
                .unwrap_or_default();
            Err(MediaError::tool(format!(
                "外部ツールを起動できませんでした: {file_name}{detail}"
            )))
        }
    }
}

/// stdout / stderr を別スレッドで読み切る起動済みプロセス。
/// 先に読み取りスレッドを立ててから待機する（パイプが一杯で子が止まらないように。
/// C# の ReadToEndAsync 相当）。
pub struct SpawnedProcess {
    pub child: Child,
    stdout_reader: Option<JoinHandle<Vec<u8>>>,
    stderr_reader: Option<JoinHandle<Vec<u8>>>,
}

impl SpawnedProcess {
    /// 子の終了を待ち、読み取りスレッドも回収する（標準出力・標準エラーの全文）。
    /// 先に [`wait_or_kill`] で子を終えてから呼ぶこと。
    pub fn finish(&mut self) -> (Vec<u8>, Vec<u8>) {
        let join = |handle: Option<JoinHandle<Vec<u8>>>| {
            handle
                .map(|h| h.join().unwrap_or_default())
                .unwrap_or_default()
        };
        (
            join(self.stdout_reader.take()),
            join(self.stderr_reader.take()),
        )
    }
}

/// 起動し、stdout/stderr をそれぞれ別スレッドで読む。
/// 優先度を下げ、孤児防止の Job Object へ登録する。
/// 戻り値の `finish` で読み取り結果を回収する（C# の ReadToEndAsync タスクに相当）。
pub fn spawn_process(
    command: &mut Command,
    priority: Option<ProcessPriority>,
) -> MediaResult<SpawnedProcess> {
    let mut child = start_process(command)?;
    if let Some(priority) = priority {
        try_set_priority(&child, priority);
    }
    attach_kill_on_close_job(&child);

    let stdout_reader = std::thread::Builder::new()
        .name("cliptrim-stdout".into())
        .spawn({
            let mut reader = child.stdout.take().expect("stdout は piped");
            move || read_all_stream(&mut reader)
        })
        .map_err(|error| {
            MediaError::tool(format!("読み取りスレッドを起動できませんでした: {error}"))
        })?;
    let stderr_reader = std::thread::Builder::new()
        .name("cliptrim-stderr".into())
        .spawn({
            let mut reader = child.stderr.take().expect("stderr は piped");
            move || read_all_stream(&mut reader)
        })
        .map_err(|error| {
            MediaError::tool(format!("読み取りスレッドを起動できませんでした: {error}"))
        })?;

    Ok(SpawnedProcess {
        child,
        stdout_reader: Some(stdout_reader),
        stderr_reader: Some(stderr_reader),
    })
}

fn read_all_stream(reader: &mut (impl Read + ?Sized)) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = reader.read_to_end(&mut buffer);
    buffer
}

/// 標準出力・標準エラーを文字列として読み切る（大きな出力には使わない。
/// 索引のパケット一覧は streaming 経路を使う。C# `ProcessRunner.RunToEndAsync`）。
/// `timeout == Duration::ZERO` は期限なしとして待つ。
pub fn run_to_end(
    command: &mut Command,
    timeout: Duration,
    priority: Option<ProcessPriority>,
    cancel: &CancelToken,
) -> MediaResult<ProcessCapture> {
    let mut spawned = spawn_process(command, priority)?;
    wait_or_kill(&mut spawned.child, &program_name(command), timeout, cancel)?;
    let (stdout, stderr) = spawned.finish();
    Ok(ProcessCapture {
        exit_code: exit_code(&mut spawned.child).unwrap_or(-1),
        standard_output: String::from_utf8_lossy(&stdout).into_owned(),
        standard_error: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn program_name(command: &Command) -> String {
    command.get_program().to_string_lossy().into_owned()
}

/// 子プロセスの終了を待つ。タイムアウトや中止では強制終了してからエラーを返す
/// （C# `ProcessRunner.WaitOrKillAsync`）。`timeout == Duration::ZERO` は期限なし。
pub fn wait_or_kill(
    child: &mut Child,
    executable_path: &str,
    timeout: Duration,
    cancel: &CancelToken,
) -> MediaResult<()> {
    let deadline = (timeout > Duration::ZERO).then(|| Instant::now() + timeout);
    loop {
        if wait_for_exit(child, slice(deadline)) {
            return Ok(());
        }
        if cancel.is_cancelled() {
            kill(child);
            if !wait_exit_bounded(child, KILL_GRACE_PERIOD) {
                return Err(MediaError::tool(format!(
                    "外部ツールを終了できませんでした: {executable_path}"
                )));
            }
            return Err(MediaError::Cancelled);
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            kill(child);
            if !wait_exit_bounded(child, KILL_GRACE_PERIOD) {
                return Err(MediaError::tool(format!(
                    "外部ツールを終了できませんでした: {executable_path}"
                )));
            }
            return Err(MediaError::tool(format!(
                "外部ツールが {} 秒以内に終了しませんでした: {executable_path}",
                fmt::format_0_1(timeout.as_secs_f64())
            )));
        }
    }
}

fn slice(deadline: Option<Instant>) -> Duration {
    match deadline {
        Some(at) => {
            let remaining = at.saturating_duration_since(Instant::now());
            remaining.min(WAIT_SLICE)
        }
        None => WAIT_SLICE,
    }
}

/// 終了を有限時間だけ待つ。時間内に終了しなければ false（C# `WaitExitBoundedAsync`）。
pub fn wait_exit_bounded(child: &mut Child, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        if wait_for_exit(child, WAIT_SLICE) {
            return true;
        }
        if Instant::now() >= deadline {
            // 既に終了していないか最終確認（タイミング差の拾い残しを防ぐ）。
            return wait_for_exit(child, Duration::ZERO);
        }
    }
}

/// プロセスを強制終了する。既に終了している場合は何もしない（C# `ProcessRunner.Kill`）。
pub fn kill(child: &mut Child) {
    match child.try_wait() {
        Ok(Some(_)) => {}
        _ => {
            let _ = child.kill();
        }
    }
}

/// 終了コードを取る（未終了なら None）。
pub fn exit_code(child: &mut Child) -> Option<i32> {
    child.try_wait().ok().flatten().and_then(|s| s.code())
}

/// CPU 優先度を下げる。設定できない環境でも処理自体は続行する（C# `TrySetPriority`）。
pub fn try_set_priority(child: &Child, priority: ProcessPriority) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, SetPriorityClass,
        };
        let class = match priority {
            ProcessPriority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        };
        unsafe {
            SetPriorityClass(child.as_raw_handle() as _, class);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (child, priority);
    }
}

/// アプリが落ちても子プロセスが残らないよう Job Object（KILL_ON_JOB_CLOSE）へ入れる
/// （prototypes/gpui と同じ仕組み）。
pub fn attach_kill_on_close_job(child: &Child) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::sync::OnceLock;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        static JOB: OnceLock<usize> = OnceLock::new();
        let job = *JOB.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            job as usize
        });
        unsafe {
            AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = child;
    }
}

/// ストリームを別スレッドで UTF-8 文字列として読み切る（パイプ詰まりを避ける）。
/// 片側を呼び出し側が streaming 読みする経路（ffprobe のパケット一覧など）で使う。
pub fn spawn_reader(mut stream: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            }
        }
        // ffmpeg 系はパイプへ UTF-8 で書き出す。壊れたバイトは U+FFFD に置き換える
        // （.NET の UTF8Encoding 既定と同じく例外にはしない）。
        let _ = sender.send(String::from_utf8_lossy(&buffer).into_owned());
    });
    receiver
}

#[cfg(windows)]
fn wait_for_exit(child: &Child, timeout: Duration) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    unsafe { WaitForSingleObject(child.as_raw_handle() as _, ms) == WAIT_OBJECT_0 }
}

#[cfg(not(windows))]
fn wait_for_exit(child: &mut Child, timeout: Duration) -> bool {
    // ポータブルなイベント待ちが無いため、短い刻みで try_wait を繰り返す。
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            _ => {
                if timeout.is_zero() || Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10).min(timeout));
            }
        }
    }
}
