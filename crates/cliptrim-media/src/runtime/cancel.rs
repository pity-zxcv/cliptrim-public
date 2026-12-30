//! 呼び出し側の中止（C# `CancellationToken` 相当）。
//!
//! C# では async メソッドへ CancellationToken を渡す。Rust 版は同期 API なので、
//! 共有できる軽いトークンを用意する。期限切れ（`MediaError::Tool`）と
//! 呼び出し側の中止（`MediaError::Cancelled`）を区別するのは C# と同じ契約。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::error::{MediaError, MediaResult};

/// 中止を伝えるトークン。`Clone` で共有する。
#[derive(Debug, Clone)]
pub struct CancelToken {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    cancelled: AtomicBool,
    lock: Mutex<()>,
    condvar: Condvar,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    /// 未中止のトークンを作る。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                cancelled: AtomicBool::new(false),
                lock: Mutex::new(()),
                condvar: Condvar::new(),
            }),
        }
    }

    /// 中止されない共有トークン（C# `CancellationToken.None`）。アロケートしない。
    pub fn none() -> &'static CancelToken {
        static NONE: OnceLock<CancelToken> = OnceLock::new();
        NONE.get_or_init(CancelToken::new)
    }

    /// 中止を伝える。待機中の `wait` / ブロッキング処理へ合図する。
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        let _guard = self.inner.lock.lock().unwrap();
        self.inner.condvar.notify_all();
    }

    /// 中止済みか。
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// 中止済みなら `MediaError::Cancelled`。
    pub fn check(&self) -> MediaResult<()> {
        if self.is_cancelled() {
            Err(MediaError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// 最大 `duration` だけ待つ。中止されたら true、時間が来たら false。
    /// `Task.Delay(interval, ct)` に相当する。
    pub fn wait(&self, duration: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let guard = self.inner.lock.lock().unwrap();
        let (_guard, _) = self
            .inner
            .condvar
            .wait_timeout_while(guard, duration, |_| !self.is_cancelled())
            .unwrap();
        self.is_cancelled()
    }

    /// 中止まで待てるスリープ（`Task.Delay(interval, ct)` と同じ意味）。
    /// 中止されていた/されたら `MediaError::Cancelled` を返す。
    pub fn sleep(&self, duration: Duration) -> MediaResult<()> {
        if self.wait(duration) {
            Err(MediaError::Cancelled)
        } else {
            Ok(())
        }
    }
}
