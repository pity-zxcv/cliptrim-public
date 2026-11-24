//! mpv.exe を `--wid` で子 HWND に埋め込み、JSON IPC（名前付きパイプ）で操作する
//! （prototypes/gpui/src/mpv.rs から移植。音量・消音と、溜まったシークのまとめを足した）。
//!
//! IPC は 1 本のパイプを 1 スレッドだけが握り、要求→応答を逐次で読む。
//! 応答に混ざる非同期イベント行は request_id が無いので読み飛ばす。
//! ドラッグ中は毎フレームシークが来るので、溜まったシークは最後の 1 つだけ送る。
//! U2 で `observe_property` のイベント駆動へ置き換える（試作の README §4）。

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub connected: bool,
    pub loaded: bool,
    pub first_frame_at: Option<Instant>,
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub error: Option<String>,
    pub last_rtt_ms: f64,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Load(PathBuf),
    SetPause(bool),
    Seek(f64),
    Volume(u8),
    Mute(bool),
    Quit,
}

pub struct Mpv {
    child: Child,
    tx: Sender<Cmd>,
    pub state: Arc<Mutex<PlayerState>>,
    pub pid: u32,
}

impl Mpv {
    pub fn spawn(mpv_exe: &Path, wid: isize) -> anyhow::Result<Self> {
        let pipe_path = format!(r"\\.\pipe\cliptrim-app-{}", std::process::id());
        let child = Command::new(mpv_exe)
            .args([
                "--no-config",
                "--idle=yes",
                "--pause=yes",
                "--keep-open=yes",
                "--osc=no",
                "--input-default-bindings=no",
                "--input-vo-keyboard=no",
                "--input-cursor=no",
                "--cursor-autohide=no",
                "--terminal=no",
                "--msg-level=all=warn",
                "--force-window=yes",
                "--background=color",
                "--background-color=#000000",
                "--hr-seek=yes",
                "--vo=gpu",
                "--gpu-api=d3d11",
                "--gpu-context=d3d11",
                "--d3d11-output-mode=window",
                "--hwdec=auto-safe",
            ])
            .arg(format!("--input-ipc-server={pipe_path}"))
            .arg(format!("--wid={wid}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let pid = child.id();
        attach_kill_on_close_job(&child);

        let state = Arc::new(Mutex::new(PlayerState {
            paused: true,
            ..Default::default()
        }));
        let (tx, rx) = channel();
        let worker_state = state.clone();
        std::thread::Builder::new()
            .name("mpv-ipc".into())
            .spawn(move || {
                if let Err(err) = ipc_loop(&pipe_path, rx, &worker_state) {
                    worker_state.lock().unwrap().error = Some(err.to_string());
                }
            })?;
        Ok(Self {
            child,
            tx,
            state,
            pid,
        })
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn snapshot(&self) -> PlayerState {
        self.state.lock().unwrap().clone()
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        std::thread::sleep(Duration::from_millis(50));
        let _ = self.child.kill();
    }
}

/// アプリが落ちても mpv が残らないよう、Job Object（KILL_ON_JOB_CLOSE）へ入れる。
/// Job のハンドルはプロセス終了まで閉じない（意図的に保持し続ける）。
fn attach_kill_on_close_job(child: &Child) {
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

struct Pipe {
    writer: std::fs::File,
    reader: BufReader<std::fs::File>,
    next_id: u64,
}

impl Pipe {
    fn connect(path: &str) -> anyhow::Result<Self> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
            {
                Ok(file) => {
                    let reader = BufReader::new(file.try_clone()?);
                    return Ok(Self {
                        writer: file,
                        reader,
                        next_id: 1,
                    });
                }
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => anyhow::bail!("mpv の IPC に接続できません: {err}"),
            }
        }
    }

    fn request(&mut self, command: Value) -> anyhow::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({ "command": command, "request_id": id }).to_string();
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        let mut buf = String::new();
        loop {
            buf.clear();
            if self.reader.read_line(&mut buf)? == 0 {
                anyhow::bail!("mpv の IPC が閉じました");
            }
            let Ok(value) = serde_json::from_str::<Value>(buf.trim()) else {
                continue;
            };
            if value.get("request_id").and_then(Value::as_u64) == Some(id) {
                return Ok(value);
            }
        }
    }

    fn get(&mut self, name: &str) -> anyhow::Result<Option<Value>> {
        let reply = self.request(json!(["get_property", name]))?;
        if reply.get("error").and_then(Value::as_str) == Some("success") {
            Ok(reply.get("data").cloned())
        } else {
            Ok(None)
        }
    }
}

/// 溜まったコマンドのうち、連続するシークは最後の 1 つにまとめる。
pub fn coalesce(cmds: Vec<Cmd>) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = Vec::with_capacity(cmds.len());
    for c in cmds {
        if let (Cmd::Seek(_), Some(Cmd::Seek(_))) = (&c, out.last()) {
            out.pop();
        }
        out.push(c);
    }
    out
}

fn to_json(cmd: &Cmd) -> Option<Value> {
    Some(match cmd {
        Cmd::Load(p) => json!(["loadfile", p.to_string_lossy(), "replace"]),
        Cmd::SetPause(v) => json!(["set_property", "pause", v]),
        Cmd::Seek(t) => json!(["seek", t, "absolute+exact"]),
        Cmd::Volume(v) => json!(["set_property", "volume", v]),
        Cmd::Mute(m) => json!(["set_property", "mute", m]),
        Cmd::Quit => return None,
    })
}

fn ipc_loop(path: &str, rx: Receiver<Cmd>, state: &Arc<Mutex<PlayerState>>) -> anyhow::Result<()> {
    let mut pipe = Pipe::connect(path)?;
    state.lock().unwrap().connected = true;
    let mut pending: Vec<Cmd> = Vec::new();
    loop {
        loop {
            match rx.try_recv() {
                Ok(cmd) => pending.push(cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = pipe.request(json!(["quit"]));
                    return Ok(());
                }
            }
        }
        for cmd in coalesce(std::mem::take(&mut pending)) {
            match to_json(&cmd) {
                Some(v) => {
                    pipe.request(v)?;
                }
                None => {
                    let _ = pipe.request(json!(["quit"]));
                    return Ok(());
                }
            }
        }

        let started = Instant::now();
        let time_pos = pipe.get("time-pos")?.and_then(|v| v.as_f64());
        let rtt = started.elapsed().as_secs_f64() * 1000.0;
        let paused = pipe.get("pause")?.and_then(|v| v.as_bool()).unwrap_or(true);
        let needs_meta = {
            let s = state.lock().unwrap();
            s.duration <= 0.0 || s.first_frame_at.is_none()
        };
        let (duration, vo_configured) = if needs_meta {
            (
                pipe.get("duration")?.and_then(|v| v.as_f64()),
                pipe.get("vo-configured")?
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            )
        } else {
            (None, true)
        };
        {
            let mut s = state.lock().unwrap();
            if let Some(t) = time_pos {
                s.time_pos = t;
                s.loaded = true;
            }
            s.paused = paused;
            s.last_rtt_ms = rtt;
            if let Some(d) = duration {
                s.duration = d;
            }
            if vo_configured && s.loaded && s.first_frame_at.is_none() {
                s.first_frame_at = Some(Instant::now());
            }
        }

        let wait = Duration::from_millis(if paused { 50 } else { 12 });
        match rx.recv_timeout(wait) {
            Ok(cmd) => pending.push(cmd),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_keeps_last_seek_in_a_run() {
        let out = coalesce(vec![
            Cmd::Seek(1.0),
            Cmd::Seek(2.0),
            Cmd::SetPause(true),
            Cmd::Seek(3.0),
            Cmd::Seek(4.0),
        ]);
        let s: Vec<String> = out.iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(s, vec!["Seek(2.0)", "SetPause(true)", "Seek(4.0)"]);
    }
}
