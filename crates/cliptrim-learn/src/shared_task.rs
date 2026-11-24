//! 共有の 1 回きりの計算（C# の「呼び出し側キャンセルと切り離した共有 `Task<T>`」）。
//!
//! C# 版は「抽出の Task は共有で、待つ側が `WaitAsync(token)` で待つ」という形。
//! Rust 版は計算をスレッドで走らせ、結果を `Mutex + Condvar` に入れる。
//! 待つ側は `wait` / `wait_timeout` / `wait_cancel` を選ぶ。待つのをやめても
//! 計算自体は続き、結果は次の待ち手に使い回される（キャンセルは「待ち」だけに効く）。

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// 計算の失敗。C# の例外に相当するが、型でなく診断文字列を保持する
/// （fail-open なので失敗の内容はログにだけ使う）。
#[derive(Debug, Clone)]
pub struct TaskFailure {
    pub message: String,
}

impl TaskFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TaskFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

struct Slot<T> {
    result: Mutex<Option<Result<T, TaskFailure>>>,
    ready: Condvar,
}

/// 実行中・完了済みどちらも表す計算のハンドル。`Clone` で共有できる。
pub struct SharedTask<T> {
    slot: Arc<Slot<T>>,
}

impl<T: Clone + Send + 'static> Clone for SharedTask<T> {
    fn clone(&self) -> Self {
        Self {
            slot: self.slot.clone(),
        }
    }
}

impl<T: Clone + Send + 'static> SharedTask<T> {
    /// 既に結果があるタスク（抽出不要の経路で即答する用）。
    pub fn ready(result: Result<T, TaskFailure>) -> Self {
        Self {
            slot: Arc::new(Slot {
                result: Mutex::new(Some(result)),
                ready: Condvar::new(),
            }),
        }
    }

    /// `body` を別スレッドで走らせる。`on_done` は結果が確定したあと同じスレッドで呼ぶ
    /// （失敗した抽出をキャッシュから外す、の後片付けに使う）。
    pub fn spawn<F, C>(body: F, on_done: C) -> Self
    where
        F: FnOnce() -> Result<T, TaskFailure> + Send + 'static,
        C: FnOnce(&Result<T, TaskFailure>) + Send + 'static,
    {
        let task = Self {
            slot: Arc::new(Slot {
                result: Mutex::new(None),
                ready: Condvar::new(),
            }),
        };
        let slot = task.slot.clone();
        std::thread::spawn(move || {
            // 計算本体がパニックしても「失敗」として結果へ入れる（fail-open。
            // 呼び出し側が永久に待たされないようにする）。
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body))
                .unwrap_or_else(|_| Err(TaskFailure::new("panic in shared task")));
            on_done(&outcome);
            *slot.result.lock().unwrap() = Some(outcome);
            slot.ready.notify_all();
        });
        task
    }

    /// 完了したか（結果の成否は問わない）。
    pub fn is_ready(&self) -> bool {
        self.slot.result.lock().unwrap().is_some()
    }

    /// 終わるまで待つ（C# `await task` 相当）。
    pub fn wait(&self) -> Result<T, TaskFailure> {
        let mut guard = self.slot.result.lock().unwrap();
        loop {
            if let Some(result) = guard.as_ref() {
                return result.clone();
            }
            guard = self.slot.ready.wait(guard).unwrap();
        }
    }

    /// 指定時間だけ待つ。時間切れなら `WaitOutcome::Timeout`。
    pub fn wait_timeout(&self, timeout: Duration) -> WaitOutcome<T> {
        let deadline = Instant::now() + timeout;
        self.wait_until(&deadline, &|| false)
    }

    /// `is_cancelled()` が真になったら待つのをやめる（C# `WaitAsync(token)` 相当）。
    /// 計算は続くので、あとから `wait` で結果を受け取れる。
    pub fn wait_cancel(&self, is_cancelled: &dyn Fn() -> bool) -> WaitOutcome<T> {
        self.wait_until(
            &(Instant::now() + Duration::from_secs(86_400 * 365)),
            is_cancelled,
        )
    }

    fn wait_until(&self, deadline: &Instant, is_cancelled: &dyn Fn() -> bool) -> WaitOutcome<T> {
        let mut guard = self.slot.result.lock().unwrap();
        loop {
            if let Some(result) = guard.as_ref() {
                return WaitOutcome::Done(result.clone());
            }
            if is_cancelled() {
                return WaitOutcome::Cancelled;
            }
            let now = Instant::now();
            if now >= *deadline {
                return WaitOutcome::Timeout;
            }
            // 短い粒度で起きてキャンセルを見る（Condvar は外部フラグを起こせないため）。
            let step = (*deadline - now).min(Duration::from_millis(20));
            let (next, _) = self.slot.ready.wait_timeout(guard, step).unwrap();
            guard = next;
        }
    }
}

/// `wait_timeout` / `wait_cancel` の返り値。
#[derive(Debug)]
pub enum WaitOutcome<T> {
    /// 計算が終わった（成否は内側の Result）。
    Done(Result<T, TaskFailure>),
    /// 時間切れ。計算は続いている。
    Timeout,
    /// 待つのをやめた。計算は続いている。
    Cancelled,
}
