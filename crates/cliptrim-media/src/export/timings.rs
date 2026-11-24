//! 検証 1 回分の段階別所要（C# `VerificationTimings.cs` の移植）。
//! 保存・検証の時間を別計測するための記録で、合否の判定には使わない
//! （数値を根拠にできるよう実測値をそのまま残す）。

use std::sync::Mutex;
use std::time::Instant;

/// 段階 1 件分の所要（C# `VerificationPhaseTiming`）。
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationPhaseTiming {
    pub name: String,
    pub milliseconds: f64,
}

/// 段階別の所要を集める。並列に走る段階があっても記録は名前で引ける。
#[derive(Debug, Default)]
pub struct VerificationTimings {
    items: Mutex<Vec<VerificationPhaseTiming>>,
}

impl VerificationTimings {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> Vec<VerificationPhaseTiming> {
        self.items.lock().unwrap().clone()
    }

    /// 同期処理を測る（C# `Measure` / `MeasureAsync` 共通）。
    pub fn measure<T>(&self, name: &str, body: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let result = body();
        self.record(name, started.elapsed().as_secs_f64() * 1000.0);
        result
    }

    /// 既に測った時間を記録する。
    pub fn record(&self, name: &str, milliseconds: f64) {
        self.items.lock().unwrap().push(VerificationPhaseTiming {
            name: name.to_string(),
            milliseconds: (milliseconds * 10.0).round() / 10.0,
        });
    }
}
