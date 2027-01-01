//! 進捗行を逐次読む必要がある ffmpeg 実行（C# `ExportProcess.cs` の移植）。
//! プロセス起動そのものは media の `process` モジュールを使い、引数は配列で渡す。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::process::{self, ProcessPriority};

const MAX_CAPTURED_CHARACTERS: usize = 256 * 1024;

/// stderr の先頭に保持する文字数。
const HEAD_LIMIT_CHARACTERS: usize = 16 * 1024;

/// stderr の末尾に保持する行数。
const TAIL_LINE_COUNT: usize = 32;

/// 保存（stream copy）の上限時間。異常に長い時間終わらない保存を防ぐ。
pub const DEFAULT_SAVE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// 検証（復号・照合）の上限時間。
pub const DEFAULT_VERIFY_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// 終了待機の刻み。
const WAIT_SLICE: Duration = Duration::from_millis(10);

/// ffmpeg 実行の結果。キャンセルと時間切れを失敗と区別する（C# `ExportProcessResult`）。
#[derive(Debug, Clone)]
pub struct ExportProcessResult {
    pub exit_code: i32,
    pub standard_output: String,
    /// stderr の先頭（`HeadTailText` の head 側）。
    pub standard_error: String,
    pub canceled: bool,
    pub timed_out: bool,
    /// stderr の末尾。ffmpeg のエラー要約は最後に出るため、先頭だけでは見落とす。
    pub standard_error_tail: String,
}

impl ExportProcessResult {
    pub fn succeeded(&self) -> bool {
        !self.canceled && !self.timed_out && self.exit_code == 0
    }

    pub fn standard_error_lines(&self) -> Vec<&str> {
        split_lines(&self.standard_error)
    }

    pub fn standard_error_tail_lines(&self) -> Vec<&str> {
        split_lines(&self.standard_error_tail)
    }
}

fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

/// stderr を「先頭」と「末尾」で保持する（C# `HeadTailText`）。
pub struct HeadTailText {
    head: String,
    tail: VecDeque<String>,
    head_limit: usize,
    tail_lines: usize,
}

impl HeadTailText {
    pub fn new(head_limit: usize, tail_lines: usize) -> Self {
        Self {
            head: String::new(),
            tail: VecDeque::new(),
            head_limit,
            tail_lines,
        }
    }

    pub fn append(&mut self, line: &str) {
        if self.head.len() < self.head_limit {
            self.head.push_str(line);
            self.head.push('\n');
        }
        self.tail.push_back(line.to_string());
        while self.tail.len() > self.tail_lines {
            self.tail.pop_front();
        }
    }

    pub fn head(&self) -> &str {
        &self.head
    }

    pub fn tail(&self) -> String {
        self.tail
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// ffmpeg を起動し、stdout/stderr を行単位で逐次処理する（C# `ExportProcess.RunAsync`）。
/// `capture_standard_output` が false のとき stdout を返り値へ溜め込まない
/// （`on_standard_output_line` への逐次通知だけを行う）。
pub fn run(
    executable_path: &str,
    arguments: &[String],
    on_standard_output_line: Option<&mut (dyn FnMut(&str) + Send)>,
    on_standard_error_line: Option<&mut (dyn FnMut(&str) + Send)>,
    timeout: Option<Duration>,
    cancel: &CancelToken,
    capture_standard_output: bool,
) -> MediaResult<ExportProcessResult> {
    let mut command = process::create_command(executable_path, arguments)?;
    let mut child = process::start_process(&mut command)?;
    process::try_set_priority(&child, ProcessPriority::BelowNormal);
    process::attach_kill_on_close_job(&child);

    let stdout_stream = child.stdout.take();
    let stderr_stream = child.stderr.take();

    let mut stdout_captured: Option<String> = capture_standard_output.then(String::new);
    let mut stderr_captured = HeadTailText::new(HEAD_LIMIT_CHARACTERS, TAIL_LINE_COUNT);

    let mut on_out = on_standard_output_line;
    let mut on_err = on_standard_error_line;

    let (canceled, timed_out) = std::thread::scope(|scope| -> MediaResult<(bool, bool)> {
        let stdout_pump = stdout_stream.map(|stream| {
            scope.spawn(|| {
                pump_lines(stream, |line| {
                    if let Some(captured) = stdout_captured.as_mut()
                        && captured.len() < MAX_CAPTURED_CHARACTERS
                    {
                        captured.push_str(line);
                        captured.push('\n');
                    }
                    if let Some(callback) = on_out.as_deref_mut() {
                        callback(line);
                    }
                });
            })
        });
        let stderr_pump = stderr_stream.map(|stream| {
            scope.spawn(|| {
                pump_lines(stream, |line| {
                    stderr_captured.append(line);
                    if let Some(callback) = on_err.as_deref_mut() {
                        callback(line);
                    }
                });
            })
        });

        let result = wait_for_exit(&mut child, executable_path, timeout, cancel);
        if let Some(pump) = stdout_pump {
            let _ = pump.join();
        }
        if let Some(pump) = stderr_pump {
            let _ = pump.join();
        }
        result
    })?;

    Ok(ExportProcessResult {
        exit_code: process::exit_code(&mut child).unwrap_or(-1),
        standard_output: stdout_captured.unwrap_or_default(),
        standard_error: stderr_captured.head().to_string(),
        canceled,
        timed_out,
        standard_error_tail: stderr_captured.tail(),
    })
}

fn pump_lines(stream: impl Read, mut on_line: impl FnMut(&str)) {
    let mut reader = BufReader::new(stream);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buffer);
                let line = text.trim_end_matches(['\r', '\n']);
                on_line(line);
            }
        }
    }
}

/// C# の linked トークン相当: ユーザー中止か時間切れかで強制終了する。
/// C# では時間切れも `canceled = true` になり `timedOut` で区別する（同じ組み合わせを返す）。
fn wait_for_exit(
    child: &mut std::process::Child,
    executable_path: &str,
    timeout: Option<Duration>,
    cancel: &CancelToken,
) -> MediaResult<(bool, bool)> {
    let deadline = timeout
        .filter(|t| *t > Duration::ZERO)
        .map(|t| Instant::now() + t);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok((false, false)),
            Ok(None) => {}
            Err(error) => {
                return Err(MediaError::tool(format!(
                    "外部ツールの終了を確認できませんでした: {executable_path} / {error}"
                )));
            }
        }
        let user_cancelled = cancel.is_cancelled();
        let deadline_hit = deadline.is_some_and(|at| Instant::now() >= at);
        if user_cancelled || deadline_hit {
            process::kill(child);
            if !process::wait_exit_bounded(child, process::KILL_GRACE_PERIOD) {
                return Err(MediaError::tool(format!(
                    "外部ツールを終了できませんでした: {executable_path}"
                )));
            }
            // C#: canceled = true; timedOut = !cancellationToken.IsCancellationRequested
            return Ok((true, !user_cancelled));
        }
        std::thread::sleep(WAIT_SLICE);
    }
}
