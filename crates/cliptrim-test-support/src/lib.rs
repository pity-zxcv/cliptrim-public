//! 実機性能と OS の非同期 I/O 用。状態遷移の単体試験では通知や注入した時計を使う。
use std::time::{Duration, Instant};

/// 外部処理の所要時間を測る。引数の準備と結果の検査は計測に含めない。
pub fn measure<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let result = work();
    (result, start.elapsed())
}

/// 完了通知がないファイルシステムなどの状態を、期限内で再検査する。
/// 初回は即時。最初の数回で終わるときは長い固定待ちを挟まない。
pub fn attempts(limit: Duration) -> impl Iterator<Item = ()> {
    let start = Instant::now();
    let mut delay = Duration::ZERO;
    std::iter::from_fn(move || {
        if !delay.is_zero() {
            let remaining = limit.checked_sub(start.elapsed())?;
            std::thread::sleep(delay.min(remaining));
        }
        delay = (delay * 2).clamp(Duration::from_millis(1), Duration::from_millis(50));
        Some(())
    })
}
