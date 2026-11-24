//! 外部ツール（ffmpeg / ffprobe / mpv）をシェル経由せずに起動する共通処理
//! （C# `ClipTrim.Media.Internal.ProcessRunner`）。
//!
//! 引数は `Command::arg` で1要素ずつ渡す（シェル文字列を組み立てない・design §8）。
//! 出力は UTF-8 として読む。色制御シーケンスを抑えるため `AV_LOG_FORCE_NOCOLOR=1`
//! を子プロセスの環境へ足す。

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::{MediaError, MediaResult};

/// 外部ツールの終了コードと出力（C# `ProcessCapture`）。
#[derive(Debug, Clone)]
pub struct ProcessCapture {
    pub exit_code: i32,
    pub standard_output: String,
    pub standard_error: String,
}

/// kill してから終了を待つ上限（C# `ProcessRunner.KillGracePeriod`）。
pub const KILL_GRACE_PERIOD: Duration = Duration::from_secs(5);

/// 終了ポーリング間隔。std::process に timed-wait が無いため短い周期で見る。
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// `ProcessStartInfo` 相当。引数はコマンドへ1つずつ渡す。
pub fn create_command(executable_path: &str, arguments: &[String]) -> MediaResult<Command> {
    if executable_path.trim().is_empty() {
        return Err(MediaError::input("実行ファイルのパスが空です"));
    }

    let mut command = Command::new(executable_path);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 色制御シーケンスが混ざると stderr の解析が壊れるため、ツール側の色付けを無効にする。
        .env("AV_LOG_FORCE_NOCOLOR", "1");
    for argument in arguments {
        command.arg(argument);
    }
    Ok(command)
}

/// プロセスを起動する。失敗は日本語メッセージの `MediaToolException` 相当へ包む。
pub fn start(mut command: Command) -> MediaResult<Child> {
    let executable = command.get_program().to_string_lossy().into_owned();
    match command.spawn() {
        Ok(child) => {
            try_set_priority(&child);
            Ok(child)
        }
        Err(error) => Err(MediaError::tool(format!(
            "外部ツールを起動できませんでした: {executable}（{error}）"
        ))),
    }
}

/// `command` を起動して標準出力・標準エラーを文字列として読み切る。
/// 大きな出力には使わない（索引のパケット一覧は streaming 経路を使う）。
pub fn run_to_end(command: Command, timeout: Duration) -> MediaResult<ProcessCapture> {
    let executable = command.get_program().to_string_lossy().into_owned();
    let mut child = start(command)?;
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let stdout_task = spawn_reader(stdout);
    let stderr_task = spawn_reader(stderr);

    wait_or_kill(&mut child, &executable, timeout)?;

    let output = stdout_task.recv().unwrap_or_default();
    let error = stderr_task.recv().unwrap_or_default();
    Ok(ProcessCapture {
        exit_code: child_exit_code(&mut child),
        standard_output: output,
        standard_error: error,
    })
}

/// プロセスの終了を待つ。タイムアウトではプロセスを強制終了してから例外を投げる。
pub fn wait_or_kill(
    child: &mut Child,
    executable_path: &str,
    timeout: Duration,
) -> MediaResult<()> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill(child);
                    if !wait_exit_bounded(child, KILL_GRACE_PERIOD) {
                        return Err(MediaError::tool(format!(
                            "外部ツールを終了できませんでした: {executable_path}"
                        )));
                    }
                    return Err(MediaError::tool(format!(
                        "外部ツールが {:.1} 秒以内に終了しませんでした: {executable_path}",
                        timeout.as_secs_f64()
                    )));
                }
                std::thread::sleep(WAIT_POLL_INTERVAL);
            }
            Err(error) => return Err(MediaError::Io(error)),
        }
    }
}

/// 終了を有限時間だけ待つ。時間内に終了しなければ false。
pub fn wait_exit_bounded(child: &mut Child, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(WAIT_POLL_INTERVAL);
            }
        }
    }
}

/// プロセスを終了させる。既に終了している場合は何もしない。
pub fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 終了コード。既に wait 済みなら保存値を返す。
pub fn child_exit_code(child: &mut Child) -> i32 {
    match child.try_wait() {
        Ok(Some(status)) => status.code().unwrap_or(-1),
        _ => -1,
    }
}

/// CPU 優先度を下げる（technical-spec §3）。設定できない環境でも続行する。
fn try_set_priority(_child: &Child) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_SET_INFORMATION, SetPriorityClass,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, _child.id());
            if !handle.is_null() {
                SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS);
                CloseHandle(handle);
            }
        }
    }
}

/// ストリームを別スレッドで UTF-8 文字列として読み切る（パイプ詰まりを避ける）。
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
