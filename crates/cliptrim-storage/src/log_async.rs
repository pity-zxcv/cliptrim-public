//! `RotatingLogWriter` をバックグラウンド 1 本のワーカーで直列実行する非同期ログ
//! （C# `AsyncLogWriter`、docs/improvements.md §9.2 #21）。
//!
//! - 呼び出し側は有界キューへの積み込みだけ。実際の書き込みはワーカーが行う
//! - キューがいっぱいのときは最も古い行から落とす（C# `BoundedChannelFullMode.DropOldest`）
//! - 呼び出し側はどんな負荷でもブロックしない
//! - 行の時刻は `write` を呼んだ瞬間のものを保持する（キューで遅れても「いつ起きたか」がずれない）
//! - 書き込み順は積んだ順のまま（ワーカーは 1 本だけ）

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::dotnet_time::DateTimeOffset;
use crate::log_rotate::{LogFileInfo, RotatingLogWriter};

/// 未書き出し行の既定の保持数（C# `DefaultCapacity`）。
pub const DEFAULT_CAPACITY: i32 = 2048;
/// dispose で残りの書き出しを待つ上限（C# `DisposeWait` = 2 秒）。
const DISPOSE_WAIT_MS: u64 = 2000;

enum Item {
    Line(DateTimeOffset, String),
    /// キュー末尾のフラッシュ印。先行する行を流し切った時点で完了を返す。
    FlushMarker(Sender<()>),
}

/// ドロップ最古の有界キュー（C# `BoundedChannel` + `DropOldest` 相当）。
struct DropOldestQueue {
    capacity: usize,
    inner: Mutex<VecDeque<Item>>,
    not_empty: Condvar,
    closed: AtomicBool,
}

impl DropOldestQueue {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: Mutex::new(VecDeque::with_capacity(capacity)),
            not_empty: Condvar::new(),
            closed: AtomicBool::new(false),
        }
    }

    /// キューがいっぱいなら最も古い行を落として必ず入る（完了後は false）。
    fn try_push(&self, item: Item) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let mut queue = self.inner.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        while queue.len() >= self.capacity {
            queue.pop_front();
        }
        queue.push_back(item);
        self.not_empty.notify_one();
        true
    }

    fn pop(&self) -> Option<Item> {
        let mut queue = self.inner.lock().unwrap();
        loop {
            if let Some(item) = queue.pop_front() {
                return Some(item);
            }
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            queue = self.not_empty.wait(queue).unwrap();
        }
    }

    fn pending(&self) -> usize {
        self.inner.lock().unwrap().len()
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.not_empty.notify_all();
    }
}

/// 非同期ログ（C# `AsyncLogWriter`）。
pub struct AsyncLogWriter {
    inner: Arc<RotatingLogWriter>,
    queue: Arc<DropOldestQueue>,
    worker: Mutex<Option<JoinHandle<()>>>,
    completed_writes: AtomicI64,
    disposed: AtomicBool,
    worker_done: Arc<(Mutex<bool>, Condvar)>,
}

impl AsyncLogWriter {
    /// `capacity` は 1 以上が必要（C# と同じ検査）。`inner` の破棄はこちらが引き受ける。
    pub fn new(inner: RotatingLogWriter, capacity: i32) -> io::Result<Arc<Self>> {
        if capacity < 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "capacity は 1 以上が必要です",
            ));
        }
        let queue = Arc::new(DropOldestQueue::new(capacity as usize));
        let worker_done = Arc::new((Mutex::new(false), Condvar::new()));
        let writer = Arc::new(Self {
            inner: Arc::new(inner),
            queue: queue.clone(),
            worker: Mutex::new(None),
            completed_writes: AtomicI64::new(0),
            disposed: AtomicBool::new(false),
            worker_done: worker_done.clone(),
        });
        let me = writer.clone();
        let handle = std::thread::spawn(move || me.run(worker_done));
        *writer.worker.lock().unwrap() = Some(handle);
        Ok(writer)
    }

    /// 現在書き込んでいるログファイルのフルパス。
    pub fn current_file_path(&self) -> String {
        self.inner.current_file_path()
    }

    /// 直近の書き込み失敗の説明（成功していれば None）。
    pub fn last_error(&self) -> Option<String> {
        self.inner.last_error()
    }

    /// ワーカーが流し切った行数（観測用）。
    pub fn written_count(&self) -> i64 {
        self.completed_writes.load(Ordering::SeqCst)
    }

    /// まだ書き出されていない行数（観測用）。
    pub fn pending_count(&self) -> i32 {
        self.queue.pending() as i32
    }

    /// ログ 1 行をキューへ積む。キューがいっぱいなら最も古い行を落とす。
    /// 例外は投げない。
    pub fn write(&self, message: &str) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let _ = self
            .queue
            .try_push(Item::Line(DateTimeOffset::now(), message.to_string()));
    }

    /// キューに残っている行をすべて書き出すまで待つ（終了時・例外時用）。
    /// タイムアウト内に流し切れたら true。呼び出しても例外は投げない。
    pub fn flush(&self, timeout: Duration) -> bool {
        if self.disposed.load(Ordering::SeqCst) {
            // これ以上積めないので、残りを流すワーカーの終了を待つだけ。
            return self.wait_worker(timeout);
        }
        // フラッシュ印を末尾へ積み、ワーカーがそこまで処理した時点で完了になる。
        let (tx, rx) = mpsc::channel::<()>();
        if !self.queue.try_push(Item::FlushMarker(tx)) {
            return self.wait_worker(timeout);
        }
        rx.recv_timeout(timeout).is_ok()
    }

    /// 合計が上限を超えている分を古い退避から削除する（内側のライターへそのまま）。
    pub fn ensure_within_limits(&self) -> i32 {
        self.inner.ensure_within_limits()
    }

    /// このライターが管理するファイルの合計サイズ。
    pub fn get_total_bytes(&self) -> i64 {
        self.inner.get_total_bytes()
    }

    /// logs 配下の管理対象ファイル一覧。
    pub fn get_log_files(&self) -> Vec<LogFileInfo> {
        self.inner.get_log_files()
    }

    /// 書き込み受付を止め、残りを流し切ってから内側のライターを破棄する。
    pub fn close(&self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.queue.close();
        let _ = self.wait_worker(Duration::from_millis(DISPOSE_WAIT_MS));
    }

    fn wait_worker(&self, timeout: Duration) -> bool {
        let (lock, cvar) = &*self.worker_done;
        let deadline = Instant::now() + timeout;
        let mut done = lock.lock().unwrap();
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = cvar.wait_timeout(done, deadline - now).unwrap();
            done = guard;
        }
        true
    }

    fn run(&self, done_signal: Arc<(Mutex<bool>, Condvar)>) {
        loop {
            let Some(item) = self.queue.pop() else {
                break;
            };
            match item {
                Item::Line(timestamp, message) => {
                    self.inner.write_at(&message, timestamp);
                    self.completed_writes.fetch_add(1, Ordering::SeqCst);
                }
                Item::FlushMarker(completion) => {
                    let _ = completion.send(());
                }
            }
        }
        // 閉じた後に残った行も流し切る。
        loop {
            let item = {
                let mut queue = self.queue.inner.lock().unwrap();
                queue.pop_front()
            };
            match item {
                Some(Item::Line(timestamp, message)) => {
                    self.inner.write_at(&message, timestamp);
                    self.completed_writes.fetch_add(1, Ordering::SeqCst);
                }
                Some(Item::FlushMarker(completion)) => {
                    let _ = completion.send(());
                }
                None => break,
            }
        }
        let (lock, cvar) = &*done_signal;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

impl Drop for AsyncLogWriter {
    fn drop(&mut self) {
        self.close();
    }
}

// ワーカーから内側ライターへ触るので Send/Sync を要求する。
unsafe impl Send for AsyncLogWriter {}
unsafe impl Sync for AsyncLogWriter {}
