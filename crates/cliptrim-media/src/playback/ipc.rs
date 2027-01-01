//! mpv の JSON IPC（名前付きパイプ）クライアント（C# `ClipTrim.Media.Playback.MpvIpcClient`）。
//!
//! 1 接続・専用の読み取りスレッド・要求 ID による対応付け。要求 1 件の全体
//! （書き込みロックの取得・パイプへの書き込み・flush・応答の待ち受け）を
//! [`MpvLaunchOptions::request_timeout`]（既定 2 秒）で打ち切る。
//! 読み取りループの終了時は未完了の要求をすべて失敗させ、呼び出し側が
//! hang したと誤認したまま待ち続けないようにする。
//!
//! 位置通知はポーリングではなく `observe_property` のイベント駆動
//! （試作の 30〜50ms ポーリングで待機中 CPU 約 6% だった点の是正）。

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};

const PIPE_PATH_PREFIX: &str = r"\\.\pipe\";

/// 例外メッセージに載せる引数表現の上限文字数。
const MAXIMUM_DESCRIBED_ARGUMENTS_LENGTH: usize = 200;

/// 1 回の接続試行の間隔（mpv の起動待ちでは長めに取る）。
const CONNECT_ATTEMPT_INTERVAL: Duration = Duration::from_millis(200);

/// 再接続時の 1 回あたりの接続試行の間隔。短くして復帰を速くする。
const RECONNECT_ATTEMPT_INTERVAL: Duration = Duration::from_millis(25);

/// タイムアウトした書き込みの取消を待つ上限。
const WRITE_CANCEL_GRACE: Duration = Duration::from_secs(2);

/// 書き込みロック取得のポーリング刻み。
const LOCK_POLL: Duration = Duration::from_millis(5);

/// 応答待ちのポーリング刻み（中止の応答性のため）。
const RESPONSE_POLL: Duration = Duration::from_millis(25);

/// mpv のコマンド応答。応答値は JSON の生テキストで持つ。
#[derive(Debug)]
pub struct MpvCommandResult {
    pub error: String,
    pub data: Option<String>,
}

/// mpv から届いたイベント。`data` はイベント種別ごとに:
/// - `property-change`: 変化後の値
/// - `end-file`: イベント全体（reason / file_error はイベント直下にある）
/// - その他: `data` フィールド
#[derive(Debug)]
pub struct MpvEvent {
    pub name: String,
    pub property_name: Option<String>,
    pub observe_id: Option<i64>,
    pub data: Option<Value>,
}

/// mpv の IPC 要求がどの段階で止まったか。期限切れのメッセージに日本語で含める。
pub mod ipc_request_stage {
    /// 書き込みロックの取得待ち。
    pub const WRITE_LOCK: &str = "書き込みロック待ち";
    /// パイプへの書き込みと flush。
    pub const WRITE: &str = "パイプ書き込み";
    /// mpv からの応答の待ち受け。
    pub const RESPONSE: &str = "応答待ち";
    /// すべての段階名（診断用）。
    pub const ALL: [&str; 3] = [WRITE_LOCK, WRITE, RESPONSE];
}

/// イベント購読。読み取りスレッドから呼ばれる（購読側でディスパッチすること）。
pub type EventHandler = std::sync::Arc<dyn Fn(&MpvEvent) + Send + Sync>;
/// 切断の通知。引数は異常終了の原因（正常終了なら None）。
pub type ClosedHandler = std::sync::Arc<dyn Fn(Option<MediaError>) + Send + Sync>;

struct PendingMap {
    map: HashMap<i64, Sender<MediaResult<MpvCommandResult>>>,
}

struct Inner {
    /// パイプ。Windows では FILE_FLAG_OVERLAPPED で開き、読み・書きを同じハンドルで
    /// 行う。同期ハンドルを try_clone で複製すると、読み取り待ちの ReadFile が
    /// 書き込みを直列化して詰まらせる（実測。同一ファイルオブジェクトの同期 I/O は
    /// 並行しない）。C# の非同期ストリーム相当としてオーバーラップ I/O を使う。
    pipe: File,
    pending: Mutex<PendingMap>,
    write_lock: Mutex<()>,
    /// この接続が再利用できないと判定した理由。最初の理由だけを保持する。
    broken_reason: Mutex<Option<String>>,
    request_timeout: Duration,
    event_handler: Mutex<Option<EventHandler>>,
    closed_handler: Mutex<Option<ClosedHandler>>,
    stop: AtomicBool,
    stop_event: StopEvent,
    next_request_id: AtomicI64,
    read_thread: Mutex<Option<JoinHandle<()>>>,
}

/// `MpvIpcClient`。`Clone` はできない（接続は 1 本）。
pub struct MpvIpcClient {
    inner: Arc<Inner>,
}

impl MpvIpcClient {
    /// 名前付きパイプへ接続する。mpv の起動直後はサーバーがまだ無いので、期限内で再試行する。
    pub fn connect(
        ipc_pipe_path: &str,
        timeout: Duration,
        request_timeout: Duration,
        cancel: &CancelToken,
    ) -> MediaResult<Self> {
        Self::connect_core(
            ipc_pipe_path,
            timeout,
            request_timeout,
            CONNECT_ATTEMPT_INTERVAL,
            cancel,
        )
    }

    /// 動いている mpv の同じパイプへ、IPC クライアントだけを作り直して接続し直す。
    /// mpv の `--input-ipc-server` は、クライアントが切断したあとに別のクライアントの
    /// 接続を受け付ける（実測）。そのため mpv プロセスを終了せずに IPC だけ復旧でき、
    /// 再生位置と読み込み状態を失わない。呼び出し側は、この呼び出しの前に古いクライアントを
    /// 破棄してパイプを閉じておくこと（mpv は同時に 1 クライアントしか扱わない）。
    pub fn reconnect(
        ipc_pipe_path: &str,
        timeout: Duration,
        request_timeout: Duration,
        cancel: &CancelToken,
    ) -> MediaResult<Self> {
        Self::connect_core(
            ipc_pipe_path,
            timeout,
            request_timeout,
            RECONNECT_ATTEMPT_INTERVAL,
            cancel,
        )
    }

    fn connect_core(
        ipc_pipe_path: &str,
        timeout: Duration,
        request_timeout: Duration,
        attempt_interval: Duration,
        cancel: &CancelToken,
    ) -> MediaResult<Self> {
        let path = to_pipe_path(ipc_pipe_path);
        let deadline = Instant::now() + timeout;

        let pipe = loop {
            cancel.check()?;
            match open_pipe(&path) {
                Ok(pipe) => break pipe,
                Err(error) => {
                    if Instant::now() >= deadline {
                        return Err(MediaError::tool(format!(
                            "mpv の IPC に接続できませんでした（{} 秒待機、パイプ {ipc_pipe_path}）: {error}",
                            crate::fmt::format_0_1(timeout.as_secs_f64())
                        )));
                    }
                    if cancel.wait(attempt_interval.min(timeout)) {
                        return Err(MediaError::Cancelled);
                    }
                }
            }
        };

        let stop_event = StopEvent::new()
            .map_err(|e| MediaError::tool(format!("IPC 終了イベントの作成に失敗しました: {e}")))?;
        let inner = Arc::new(Inner {
            pipe,
            pending: Mutex::new(PendingMap {
                map: HashMap::new(),
            }),
            write_lock: Mutex::new(()),
            broken_reason: Mutex::new(None),
            request_timeout,
            event_handler: Mutex::new(None),
            closed_handler: Mutex::new(None),
            stop: AtomicBool::new(false),
            stop_event,
            next_request_id: AtomicI64::new(0),
            read_thread: Mutex::new(None),
        });

        let thread_inner = inner.clone();
        let read_thread = std::thread::Builder::new()
            .name("mpv-ipc-read".into())
            .spawn(move || read_loop(thread_inner))
            .map_err(|e| {
                MediaError::tool(format!("読み取りスレッドを起動できませんでした: {e}"))
            })?;
        *inner.read_thread.lock().unwrap() = Some(read_thread);

        Ok(Self { inner })
    }

    /// この接続がもう使えないと判定したか。
    ///
    /// パイプへの書き込みが期限切れ・入出力エラーになった場合や、読み取りループが
    /// 終了した場合に真になる（書き込みが途中で止まった接続は、要求が一部だけパイプに
    /// 残っていて再利用できないため）。`MpvPlaybackController` はこれを検知して接続を作り直す。
    ///
    /// 応答待ちの期限切れでは偽のまま。mpv 自体は生きている可能性があり、
    /// 接続を作り直す理由にならない。
    pub fn is_broken(&self) -> bool {
        self.inner.broken_reason.lock().unwrap().is_some()
    }

    /// 使用不可と判定した理由（日本語）。使用可能なら None。
    pub fn broken_reason(&self) -> Option<String> {
        self.inner.broken_reason.lock().unwrap().clone()
    }

    /// このクライアントに設定された既定の要求期限。
    pub fn request_timeout(&self) -> Duration {
        self.inner.request_timeout
    }

    /// mpv のイベント（property-change / end-file / file-loaded など）の購読を設定する。
    /// 購読は 1 つだけ（後から設定したものに置き換わる）。
    pub fn set_event_handler(&self, handler: Option<EventHandler>) {
        *self.inner.event_handler.lock().unwrap() = handler;
    }

    /// 読み取りループが終わったときの通知を設定する。引数は異常終了の原因。
    pub fn set_closed_handler(&self, handler: Option<ClosedHandler>) {
        *self.inner.closed_handler.lock().unwrap() = handler;
    }

    /// コマンドを送り、応答の data（JSON 生テキスト）を返す。
    ///
    /// 期限は「応答待ち」だけではなく、要求 1 件の全体（書き込みロックの取得・
    /// パイプへの書き込み・flush・応答の待ち受け）に適用する。
    /// 期限切れは `MediaError::Tool` とし、どの段階で止まったかを日本語で含める
    /// （書き込みロック待ち / パイプ書き込み / 応答待ち）。呼び出し側の中止は
    /// `MediaError::Cancelled` のまま伝える。
    pub fn send_command(
        &self,
        arguments: &[Value],
        cancel: &CancelToken,
    ) -> MediaResult<Option<String>> {
        self.send_command_core(arguments, self.inner.request_timeout, cancel)
    }

    /// 要求ごとの期限を指定して送る（試験・診断用）。
    pub fn send_command_with_timeout(
        &self,
        arguments: &[Value],
        request_timeout: Duration,
        cancel: &CancelToken,
    ) -> MediaResult<Option<String>> {
        self.send_command_core(arguments, request_timeout, cancel)
    }

    fn send_command_core(
        &self,
        arguments: &[Value],
        request_timeout: Duration,
        cancel: &CancelToken,
    ) -> MediaResult<Option<String>> {
        if self.inner.stop.load(Ordering::SeqCst) {
            return Err(MediaError::tool("mpv の IPC を閉じました。"));
        }
        // 使用不可と判定済みの接続には書き込みを試みない（即座に失敗させる）。
        if let Some(reason) = self.inner.broken_reason.lock().unwrap().clone() {
            return Err(MediaError::tool(build_unusable_message(&reason)));
        }

        let request_id = self.inner.next_request_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = channel::<MediaResult<MpvCommandResult>>();
        self.inner
            .pending
            .lock()
            .unwrap()
            .map
            .insert(request_id, tx);

        let result = self.send_core_inner(request_id, arguments, request_timeout, cancel, &rx);
        self.inner.pending.lock().unwrap().map.remove(&request_id);
        result
    }

    fn send_core_inner(
        &self,
        request_id: i64,
        arguments: &[Value],
        request_timeout: Duration,
        cancel: &CancelToken,
        rx: &Receiver<MediaResult<MpvCommandResult>>,
    ) -> MediaResult<Option<String>> {
        let deadline = Instant::now() + request_timeout;
        let request = build_request(request_id, arguments);
        let bytes = request.into_bytes();

        // 1) 書き込みロック。期限切れは接続自体の異常とは限らないので印は付けない。
        let write_guard = loop {
            if let Ok(guard) = self.inner.write_lock.try_lock() {
                break guard;
            }
            cancel.check()?;
            if Instant::now() >= deadline {
                return Err(timeout_error(
                    ipc_request_stage::WRITE_LOCK,
                    request_timeout,
                    arguments,
                ));
            }
            std::thread::sleep(LOCK_POLL);
        };

        // 2) パイプへの書き込み。期限切れ・IO エラーは接続を使用不可にする
        //    （要求の一部だけがパイプに残りうるため）。
        match self.write_with_timeout(&bytes, deadline.saturating_duration_since(Instant::now())) {
            WriteOutcome::Completed(Ok(())) => {}
            WriteOutcome::Completed(Err(error)) => {
                let reason = format!("パイプへの書き込みに失敗しました: {error}");
                self.mark_broken(&reason);
                return Err(MediaError::tool(build_unusable_message(&reason)));
            }
            WriteOutcome::TimedOut => {
                let reason = "パイプへの書き込みが期限切れになりました".to_string();
                self.mark_broken(&reason);
                return Err(timeout_error(
                    ipc_request_stage::WRITE,
                    request_timeout,
                    arguments,
                ));
            }
        }
        drop(write_guard);

        // 3) 応答待ち。期限切れでは接続を使用不可にしない（mpv が生きている可能性がある）。
        loop {
            cancel.check()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout_error(
                    ipc_request_stage::RESPONSE,
                    request_timeout,
                    arguments,
                ));
            }
            match rx.recv_timeout(remaining.min(RESPONSE_POLL)) {
                Ok(result) => {
                    let result = result?;
                    if result.error != "success" {
                        return Err(MediaError::mpv_command(
                            describe_arguments_values(arguments),
                            result.error,
                        ));
                    }
                    return Ok(result.data);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        return Err(timeout_error(
                            ipc_request_stage::RESPONSE,
                            request_timeout,
                            arguments,
                        ));
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let reason = self
                        .inner
                        .broken_reason
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| "mpv の IPC が切断されました。".to_string());
                    return Err(MediaError::tool(build_unusable_message(&reason)));
                }
            }
        }
    }

    /// パイプへの書き込み + flush を期限つきで行う。
    /// 期限切れの場合はブロッキング書き込みを取り消してから戻る。
    fn write_with_timeout(&self, bytes: &[u8], timeout: Duration) -> WriteOutcome {
        write_with_timeout(&self.inner.pipe, bytes, timeout)
    }

    /// 失敗してよいコマンド（存在しないプロパティの取得など）。
    pub fn try_send_command(&self, arguments: &[Value], cancel: &CancelToken) -> Option<String> {
        self.send_command(arguments, cancel).unwrap_or_default()
    }

    /// 接続を使用不可として印を付け、待機中の要求をすべて失敗させる。
    /// 実体は最初の理由だけを保持する（後続の失敗で上書きしない）。
    #[doc(hidden)]
    pub fn mark_broken(&self, reason: &str) {
        {
            let mut broken = self.inner.broken_reason.lock().unwrap();
            if broken.is_some() {
                return;
            }
            *broken = Some(reason.to_string());
        }
        self.fail_all_pending(MediaError::tool(build_unusable_message(reason)));
    }

    fn fail_all_pending(&self, error: MediaError) {
        let mut pending = self.inner.pending.lock().unwrap();
        for (_, sender) in pending.map.drain() {
            let _ = sender.send(Err(clone_tool_error(&error)));
        }
    }

    /// 接続が使用不可であることを伝えるメッセージを組み立てる（診断・試験用に公開）。
    pub fn build_unusable_message(reason: &str) -> String {
        build_unusable_message(reason)
    }

    /// 期限切れのメッセージを組み立てる（診断・試験用に公開）。
    pub fn build_timeout_message(stage: &str, timeout: Duration, arguments_text: &str) -> String {
        build_timeout_message(stage, timeout, arguments_text)
    }
}

impl Drop for MpvIpcClient {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        // 読み取りスレッドが ReadFile 発行前後どちらにいても確実に起こす。
        self.inner.stop_event.signal();
        // 読み取りスレッドの保留中 I/O を取り消して即座に終わらせる。
        cancel_pending_io(&self.inner.pipe);
        if let Some(thread) = self.inner.read_thread.lock().unwrap().take() {
            let _ = thread.join();
        }
        self.fail_all_pending(MediaError::tool("mpv の IPC を閉じました。"));
    }
}

#[cfg(windows)]
struct StopEvent(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for StopEvent {}
#[cfg(windows)]
unsafe impl Sync for StopEvent {}

#[cfg(windows)]
impl StopEvent {
    fn new() -> std::io::Result<Self> {
        let handle = unsafe {
            windows_sys::Win32::System::Threading::CreateEventW(
                std::ptr::null(),
                1,
                0,
                std::ptr::null(),
            )
        };
        if handle.is_null() {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn signal(&self) {
        unsafe {
            windows_sys::Win32::System::Threading::SetEvent(self.0);
        }
    }

    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.0
    }
}

#[cfg(windows)]
impl Drop for StopEvent {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
struct StopEvent;

#[cfg(not(windows))]
impl StopEvent {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    fn signal(&self) {}
}

enum WriteOutcome {
    Completed(std::io::Result<()>),
    TimedOut,
}

/// パイプを開く。Windows では FILE_FLAG_OVERLAPPED で開き、オーバーラップ I/O を
/// 使えるようにする（同期ハンドルの複製は読み書きを直列化するため使わない）。
#[cfg(windows)]
fn open_pipe(path: &str) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED)
        .open(path)
}

#[cfg(not(windows))]
fn open_pipe(path: &str) -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}

/// 保留中の I/O をすべて取り消す（Drop で読み取りスレッドを解放する）。
#[cfg(windows)]
fn cancel_pending_io(pipe: &File) {
    use std::os::windows::io::AsRawHandle;
    unsafe {
        windows_sys::Win32::System::IO::CancelIoEx(
            pipe.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
            std::ptr::null(),
        );
    }
}

#[cfg(not(windows))]
fn cancel_pending_io(_pipe: &File) {}

/// オーバーラップ WriteFile を期限つきで行う。期限切れは CancelIoEx で中断する。
/// （パイプでは flush は不要 — データは書き込み時点でカーネルへ渡る。）
#[cfg(windows)]
fn write_with_timeout(pipe: &File, bytes: &[u8], timeout: Duration) -> WriteOutcome {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, GetLastError, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        if event.is_null() {
            return WriteOutcome::Completed(Err(std::io::Error::last_os_error()));
        }
        let mut overlapped: OVERLAPPED = std::mem::zeroed();
        overlapped.hEvent = event;
        let handle = pipe.as_raw_handle() as HANDLE;
        let ok = WriteFile(
            handle,
            bytes.as_ptr(),
            bytes.len() as u32,
            std::ptr::null_mut(),
            &mut overlapped,
        );
        let outcome = if ok != 0 {
            WriteOutcome::Completed(Ok(()))
        } else {
            match GetLastError() {
                ERROR_IO_PENDING => {
                    let wait_ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
                    match WaitForSingleObject(event, wait_ms) {
                        WAIT_OBJECT_0 => {
                            let mut written = 0u32;
                            if GetOverlappedResult(handle, &overlapped, &mut written, 0) != 0 {
                                WriteOutcome::Completed(Ok(()))
                            } else {
                                WriteOutcome::Completed(Err(std::io::Error::last_os_error()))
                            }
                        }
                        _ => {
                            CancelIoEx(handle, &overlapped);
                            let grace =
                                WRITE_CANCEL_GRACE.as_millis().clamp(1, u32::MAX as u128) as u32;
                            if WaitForSingleObject(event, grace) != WAIT_OBJECT_0 {
                                // 取消がまだ完了していない。スタック上の overlapped/bytes を
                                // 解放する前にカーネルの完了を確実に待つ。
                                let mut written = 0u32;
                                let _ = GetOverlappedResult(handle, &overlapped, &mut written, 1);
                            }
                            WriteOutcome::TimedOut
                        }
                    }
                }
                _ => WriteOutcome::Completed(Err(std::io::Error::last_os_error())),
            }
        };
        CloseHandle(event);
        outcome
    }
}

#[cfg(not(windows))]
fn write_with_timeout(mut pipe: &File, bytes: &[u8], _timeout: Duration) -> WriteOutcome {
    use std::io::Write;
    // ブロッキング書き込みを中断する術が無いため、そのまま書く。
    WriteOutcome::Completed(pipe.write_all(bytes).and_then(|_| pipe.flush()))
}

/// 1 回分の読み取り。データ・EOF・エラー・（Drop による取消）のどれかで戻る。
/// Windows はオーバーラップ ReadFile を io_event と stop_event で同時に待ち、
/// Drop の CancelIoEx が ReadFile 発行より先に走ってもデッドロックしないようにする。
#[cfg(windows)]
fn read_some(pipe: &File, stop_event: &StopEvent, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_HANDLE_EOF, ERROR_IO_PENDING, GetLastError, HANDLE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::ReadFile;
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForMultipleObjects};

    unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        if event.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut overlapped: OVERLAPPED = std::mem::zeroed();
        overlapped.hEvent = event;
        let handle = pipe.as_raw_handle() as HANDLE;
        let ok = ReadFile(
            handle,
            buf.as_mut_ptr(),
            buf.len() as u32,
            std::ptr::null_mut(),
            &mut overlapped,
        );
        let result = if ok != 0 {
            let mut read = 0u32;
            if GetOverlappedResult(handle, &overlapped, &mut read, 0) != 0 {
                Ok(read as usize)
            } else {
                Err(std::io::Error::last_os_error())
            }
        } else {
            match GetLastError() {
                ERROR_IO_PENDING => {
                    let handles = [event, stop_event.raw()];
                    let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                    let mut read = 0u32;
                    if wait == WAIT_OBJECT_0 {
                        if GetOverlappedResult(handle, &overlapped, &mut read, 0) != 0 {
                            Ok(read as usize)
                        } else {
                            let error = std::io::Error::last_os_error();
                            if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
                                Ok(0)
                            } else {
                                Err(error)
                            }
                        }
                    } else {
                        // Drop からの stop_event シグナル（または待機失敗）。
                        // スタック上の overlapped/buf を解放する前に必ず I/O の取消完了を待つ。
                        CancelIoEx(handle, &overlapped);
                        let _ = GetOverlappedResult(handle, &overlapped, &mut read, 1);
                        Ok(0)
                    }
                }
                ERROR_HANDLE_EOF => Ok(0),
                _ => Err(std::io::Error::last_os_error()),
            }
        };
        CloseHandle(event);
        result
    }
}

#[cfg(not(windows))]
fn read_some(pipe: &File, _stop_event: &StopEvent, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read;
    (&mut &*pipe).read(buf)
}

/// 読み取りスレッド。届いたバイト列を改行で区切って 1 行ずつ JSON を処理し、
/// 応答は要求 ID で対応付け、イベントはハンドラへ配る。
/// 終了時は接続を使用不可にして全要求を失敗させる。
fn read_loop(inner: Arc<Inner>) {
    let mut pending_bytes: Vec<u8> = Vec::with_capacity(16384);
    let mut chunk = [0u8; 8192];
    let mut failure: Option<MediaError> = None;
    loop {
        if inner.stop.load(Ordering::SeqCst) {
            break;
        }
        match read_some(&inner.pipe, &inner.stop_event, &mut chunk) {
            Ok(0) => break, // EOF: パイプが閉じられた。
            Ok(read) => {
                pending_bytes.extend_from_slice(&chunk[..read]);
                while let Some(position) = pending_bytes.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = pending_bytes.drain(..=position).collect();
                    let text = String::from_utf8_lossy(&line);
                    let line = text.trim_end_matches(['\r', '\n']);
                    if !line.is_empty() {
                        handle_line(&inner, line);
                    }
                }
            }
            Err(error) => {
                if inner.stop.load(Ordering::SeqCst) {
                    break;
                }
                failure = Some(MediaError::tool(format!(
                    "パイプの読み取りに失敗しました: {error}"
                )));
                break;
            }
        }
    }

    // 読み取りが終わった接続は書き込みを試みても意味がないため、使用不可として印を付ける。
    let reason = match &failure {
        Some(error) => format!("読み取りループが失敗しました: {error}"),
        None => "読み取りループが終了しました".to_string(),
    };
    {
        let mut broken = inner.broken_reason.lock().unwrap();
        if broken.is_none() {
            *broken = Some(reason.clone());
        }
    }
    {
        let mut pending = inner.pending.lock().unwrap();
        for (_, sender) in pending.map.drain() {
            let _ = sender.send(Err(MediaError::tool(build_unusable_message(&reason))));
        }
    }
    let handler = inner.closed_handler.lock().unwrap().clone();
    if let Some(handler) = handler {
        invoke_handler(std::panic::AssertUnwindSafe(move || handler(failure)));
    }
}

/// 購読側のパニックで読み取りループを壊さない（C# の try/catch 相当）。
fn invoke_handler(call: impl FnOnce() + std::panic::UnwindSafe) {
    let _ = std::panic::catch_unwind(call);
}

fn handle_line(inner: &Arc<Inner>, line: &str) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if !value.is_object() {
        return;
    }

    if let Some(request_id) = value.get("request_id").and_then(|v| v.as_i64()) {
        let error = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("success")
            .to_string();
        // 応答値は生テキストで返す。
        let data = match value.get("data") {
            Some(v) if !v.is_null() => Some(v.to_string()),
            _ => None,
        };
        let sender = inner.pending.lock().unwrap().map.remove(&request_id);
        if let Some(sender) = sender {
            let _ = sender.send(Ok(MpvCommandResult { error, data }));
        }
        return;
    }

    let Some(event_name) = value.get("event").and_then(|v| v.as_str()) else {
        return;
    };
    let property_name = value
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let observe_id = value.get("id").and_then(|v| v.as_i64());
    // end-file の reason / file_error はイベント直下にある。データ列を要求するイベントだけ
    // data を使い、end-file は文書全体を渡す。
    let data = if event_name == "end-file" {
        Some(value.clone())
    } else {
        value.get("data").cloned()
    };

    let event = MpvEvent {
        name: event_name.to_string(),
        property_name,
        observe_id,
        data,
    };
    let handler = inner.event_handler.lock().unwrap().clone();
    if let Some(handler) = handler {
        invoke_handler(std::panic::AssertUnwindSafe(move || handler(&event)));
    }
}

/// `\\.\pipe\name` 形式へ正規化する。
fn to_pipe_path(ipc_pipe_path: &str) -> String {
    assert!(!ipc_pipe_path.trim().is_empty(), "IPC パイプのパスが空です");
    let name = to_pipe_name(ipc_pipe_path);
    format!("{PIPE_PATH_PREFIX}{name}")
}

/// `\\.\pipe\` 接頭辞を取ってパイプ名だけにする。
pub fn to_pipe_name(ipc_pipe_path: &str) -> String {
    assert!(!ipc_pipe_path.trim().is_empty(), "IPC パイプのパスが空です");
    if ipc_pipe_path
        .to_ascii_lowercase()
        .starts_with(&PIPE_PATH_PREFIX.to_ascii_lowercase())
    {
        ipc_pipe_path[PIPE_PATH_PREFIX.len()..].to_string()
    } else {
        ipc_pipe_path.to_string()
    }
}

/// C# の真偽値引数と同じく "yes"/"no" 文字列にする（mpv のフラグ型は JSON の
/// 真偽値ではなく "yes"/"no" を期待する）。
pub fn flag(value: bool) -> Value {
    Value::String(if value { "yes" } else { "no" }.to_string())
}

fn build_request(request_id: i64, arguments: &[Value]) -> String {
    // C# は request_id → command の順に書く。
    let mut map = serde_json::Map::new();
    map.insert("request_id".to_string(), Value::from(request_id));
    map.insert("command".to_string(), Value::Array(arguments.to_vec()));
    let mut text = Value::Object(map).to_string();
    text.push('\n');
    text
}

fn build_unusable_message(reason: &str) -> String {
    format!("mpv の IPC 接続は使用できません（{reason}）。再接続が必要です。")
}

/// 応答待ちの段階は「mpv が N 秒以内に応答しませんでした」で始め、
/// 送信側（書き込みロック待ち・パイプ書き込み）は「mpv への要求が N 秒以内に
/// 送れませんでした」とする。どちらも末尾に段階名を付ける。
fn build_timeout_message(stage: &str, timeout: Duration, arguments_text: &str) -> String {
    let seconds = crate::fmt::format_0_3(timeout.as_secs_f64());
    if stage == ipc_request_stage::RESPONSE {
        format!("mpv が {seconds} 秒以内に応答しませんでした（段階: {stage}）: {arguments_text}")
    } else {
        format!(
            "mpv への要求が {seconds} 秒以内に送れませんでした（段階: {stage}）: {arguments_text}"
        )
    }
}

fn timeout_error(stage: &str, timeout: Duration, arguments: &[Value]) -> MediaError {
    MediaError::tool(build_timeout_message(
        stage,
        timeout,
        &describe_arguments_values(arguments),
    ))
}

/// 例外メッセージ用に引数を短く表す（上限 200 文字。超えたら「...(省略)」）。
fn describe_arguments_values(arguments: &[Value]) -> String {
    let text = if arguments.is_empty() {
        "(空)".to_string()
    } else {
        arguments
            .iter()
            .map(describe_value)
            .collect::<Vec<_>>()
            .join(" ")
    };
    if text.chars().count() <= MAXIMUM_DESCRIBED_ARGUMENTS_LENGTH {
        text
    } else {
        let truncated: String = text
            .chars()
            .take(MAXIMUM_DESCRIBED_ARGUMENTS_LENGTH)
            .collect();
        format!("{truncated}...(省略)")
    }
}

fn describe_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn clone_tool_error(error: &MediaError) -> MediaError {
    match error {
        MediaError::Tool(tool) => MediaError::Tool(crate::error::MediaToolError {
            message: tool.message.clone(),
            standard_error: tool.standard_error.clone(),
        }),
        MediaError::Input(message) => MediaError::Input(message.clone()),
        MediaError::MpvCommand { command, error } => MediaError::MpvCommand {
            command: command.clone(),
            error: error.clone(),
        },
        MediaError::Cancelled => MediaError::Cancelled,
        // Core/Io は複製できないためメッセージだけ残す（未処理要求を止めないことが目的）。
        other => MediaError::tool(other.to_string()),
    }
}
