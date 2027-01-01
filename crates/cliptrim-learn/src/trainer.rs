//! 保存のたびに全データで学習をやり直す（C# `LearningTrainer`。docs/auto-cut-learning-plan.md §5.5）。
//!
//! - **増分学習はしない。**データが小さく、決定的で検証しやすいので、毎回ゼロから学習する。
//!   学習は保存のスレッドを止めないよう、直列のバックグラウンド 1 本で走らせる。
//! - 実行中に届いた再学習要求は「最新データでもう一度」の予約として 1 件だけ保持する
//!   （保存のたびにキューが積み上がらない）。入力の印が変わっていなければ予約は消すだけ。
//! - **学習の失敗で保存・編集を止めない**（不変条件 I5）。失敗はログにだけ残す。
//! - 採用したモデルは `ModelStore` の世代の鎖へ積む。CV のクリップ再現率が現行を
//!   `REJECTION_MARGIN` 以上下回ったら採用しない（据え置き）。

use std::fmt::Write as _;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cliptrim_core::learning::trainer::{TrainingInput, train};
use cliptrim_core::learning::{BaseSignals, DateTimeOffset};
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::LearningExample;
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::TrainedModel;
use cliptrim_storage::model_store::ModelStore;
use sha2::{Digest, Sha256};

use crate::convert;
use crate::recorder::LogFn;

/// 学習の最低条件（計画書 §5.7）。これ未満では学習しても提案に使えない。
pub const MINIMUM_EXAMPLES: usize = 3;

/// 保存後に残す世代数（C# `ModelStore.Prune()` の既定値と同じ）。
const PRUNE_KEEP: i32 = 10;

/// Dispose で実行中の学習が畳めるのを待つ既定値（C# `ShutdownTimeout = 2s`）。
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// 学習を 1 回実行する係。`train_once` は呼んだスレッドで走る（同期）。
/// バックグラウンド化は呼び出し側が `std::thread::spawn` で行う。
struct RunState {
    running: bool,
    retrain_requested: bool,
}

pub struct LearningTrainer {
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    models: Arc<ModelStore>,
    /// 採用したときに提案サービスのモデルキャッシュを捨てさせる通知（循環参照を避けるため関数）。
    invalidate_model: Option<Arc<dyn Fn() + Send + Sync>>,
    /// 実行状態と再学習要求を単一ロックで保護する（取りこぼしレースと終了時ハングを防ぐ）。
    state: Mutex<RunState>,
    shutdown: AtomicBool,
    /// 実行中の学習の終了を待つ条件変数（Dispose の `Wait(ShutdownTimeout)` 相当）。
    done: Condvar,
    log: Mutex<Option<LogFn>>,
    /// Dispose の待ち上限（既定 2 秒）。起動前に設定すること。
    pub shutdown_timeout: Duration,
}

impl LearningTrainer {
    pub fn new(
        examples: Arc<LearningExampleStore>,
        features: Arc<FeatureStore>,
        models: Arc<ModelStore>,
        invalidate_model: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            examples,
            features,
            models,
            invalidate_model,
            state: Mutex::new(RunState {
                running: false,
                retrain_requested: false,
            }),
            shutdown: AtomicBool::new(false),
            done: Condvar::new(),
            log: Mutex::new(None),
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        }
    }

    /// ログの出力先。
    pub fn set_log(&self, log: LogFn) {
        *self.log.lock().unwrap_or_else(|e| e.into_inner()) = Some(log);
    }

    /// 学習を実行中か。
    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).running
    }

    /// 学習を 1 回実行する。既に走っていれば、その学習が終わったあと最新データで
    /// 1 回だけやり直す予約を残して `false` を返す（保存のたびに積み上がって多重に走らないようにする）。
    ///
    /// `is_cancelled` は呼び出し側の中断（録画の切り替え等）。内部の shutdown 指示と併せて見る。
    pub fn train_once(&self, is_cancelled: &dyn Fn() -> bool) -> bool {
        if self.shutdown.load(Ordering::Acquire) {
            return false;
        }

        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.running {
                // 実行中なら最新データでの再学習を 1 件だけ予約する（取りこぼさない）。
                state.retrain_requested = true;
                return false;
            }
            state.running = true;
            state.retrain_requested = false;
        }

        // 内部の shutdown 指示と呼び出し側の中断の両方で止まる（linked token 相当）。
        let is_cancelled = move || self.shutdown.load(Ordering::Acquire) || is_cancelled();

        let mut released = false;
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let mut signature = match self.train_core(&is_cancelled) {
                Ok(signature) => signature,
                Err(outcome) => return outcome,
            };

            // 実行中に届いた再学習要求を処理する。チェックと running=false の遷移は
            // 同一ロック内で行うため取りこぼさない。
            loop {
                {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !state.retrain_requested {
                        state.running = false;
                        released = true;
                        self.done.notify_all();
                        return true;
                    }
                    state.retrain_requested = false;
                }

                if is_cancelled() {
                    return false;
                }
                let next = self.data_signature_current();
                if next == signature {
                    self.write("train: 学習データに変化がないので再学習を省略します");
                    continue;
                }

                self.write("train: 実行中に学習要求があったので最新データでやり直します");
                match self.train_core(&is_cancelled) {
                    Ok(next_signature) => signature = next_signature,
                    Err(outcome) => return outcome,
                }
            }
        }));

        // 正常終了では既に次の学習が始まっている可能性がある。自分の分だけ解除する。
        if !released {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.running {
                state.running = false;
                state.retrain_requested = false;
                self.done.notify_all();
            }
        }

        match result {
            Ok(value) => value,
            Err(payload) => {
                self.write(&format!("train failed: {}", panic_message(&*payload)));
                false
            }
        }
    }

    /// 実行中の学習へ中断を伝え、畳めるのを `shutdown_timeout` だけ待つ（C# `Dispose` 相当）。
    /// 実行中でなければ即座に戻る（待機中にタイムアウトまでブロックしない）。
    pub fn shutdown_now(&self) {
        self.shutdown.store(true, Ordering::Release);
        let deadline = Instant::now() + self.shutdown_timeout;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.running {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next, timeout) = self
                .done
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if timeout.timed_out() {
                break;
            }
        }
    }

    /// 中断フラグを立てずに実行中の完了だけ待つ（テスト用）。
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.running {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, result) = self
                .done
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if result.timed_out() && state.running {
                return false;
            }
        }
        true
    }

    /// 学習の中身。`Ok` は入力の印、`Err` は train_once が返す値（キャンセル・失敗=false）。
    fn train_core(&self, is_cancelled: &dyn Fn() -> bool) -> Result<String, bool> {
        let all = self.examples.load_all();
        let examples: Vec<&LearningExample> =
            all.iter().filter(|e| e.is_training_input()).collect();
        if examples.len() < MINIMUM_EXAMPLES {
            self.write(&format!(
                "train: 学習例が {} 本（最低 {} 本）なので学習しません",
                examples.len(),
                MINIMUM_EXAMPLES
            ));
            return Ok(self.data_signature(&all, None));
        }

        let mut available = std::collections::HashSet::new();
        let mut signals: Vec<BaseSignals> = Vec::with_capacity(examples.len());
        let mut used: Vec<&LearningExample> = Vec::with_capacity(examples.len());
        for example in examples {
            if is_cancelled() {
                return Err(false);
            }
            match self.features.try_load(&example.source_sha256) {
                None => {
                    // 特徴が無い録画は学習に入れられない（元動画が消えていると作り直せない）。
                    self.write(&format!(
                        "train: 特徴が無いので除外: {}",
                        short_sha(&example.source_sha256)
                    ));
                    continue;
                }
                Some(signal) => {
                    available.insert(example.source_sha256.as_str());
                    used.push(example);
                    signals.push(signal);
                }
            }
        }

        if used.len() < MINIMUM_EXAMPLES {
            self.write(&format!(
                "train: 特徴が揃った録画が {} 本（最低 {} 本）",
                used.len(),
                MINIMUM_EXAMPLES
            ));
            return Ok(self.data_signature(&all, Some(&available)));
        }

        if is_cancelled() {
            return Err(false);
        }

        let core_examples: Vec<cliptrim_core::learning::LearningExample> = used
            .iter()
            .map(|example| convert::to_core_example(example))
            .collect();
        let input = TrainingInput::from(core_examples, signals);
        let current = self.load_current_model();
        let core_current = current.as_ref().map(convert::to_core_model);
        let result = train(
            &input,
            core_current.as_ref(),
            DateTimeOffset::utc_now(),
            None,
        );
        let Some(result) = result else {
            self.write("train: 学習結果が空でした（データ不足）");
            return Ok(self.data_signature(&all, Some(&available)));
        };

        let mut model = convert::to_storage_model(&result.model);
        if !model.is_valid() {
            self.write(&format!(
                "train: モデルが不正なので採用しません: {}",
                model.model_id
            ));
            return Ok(self.data_signature(&all, Some(&available)));
        }

        self.write(&format!(
            "train: {} recall={:.2} {}",
            model.model_id, model.metrics.clip_recall, result.reason
        ));

        if !result.accepted {
            // 現行より悪いモデルは据え置く（計画書 §5.5）。保存はしない。
            self.write("train: 据え置き（現行モデルを維持）");
            return Ok(self.data_signature(&all, Some(&available)));
        }

        if is_cancelled() {
            return Err(false);
        }
        // 同じ秒に 2 回採用されると ID が衝突し、前のモデルファイルを
        // 上書きして世代を遡れなくなる。既存 ID なら連番を足す。
        let generations = self.models.generations();
        if self.models.try_load(&model.model_id).is_some() || generations.contains(&model.model_id)
        {
            let base = model.model_id.clone();
            for suffix in 2..=10_000u32 {
                let candidate = format!("{base}-{suffix}");
                if !generations.contains(&candidate) && self.models.try_load(&candidate).is_none() {
                    model.model_id = candidate;
                    break;
                }
            }
        }
        if let Err(error) = self.models.save(&model) {
            self.write(&format!("train failed: {error}"));
            return Err(false);
        }
        if let Err(error) = self.models.append_generation(&model.model_id) {
            self.write(&format!("train failed: {error}"));
            return Err(false);
        }
        self.models.prune(PRUNE_KEEP);
        if let Some(invalidate) = &self.invalidate_model {
            invalidate();
        }
        self.write(&format!(
            "train: 採用 {} / 学習 {} 本",
            model.model_id,
            used.len()
        ));
        Ok(self.data_signature(&all, Some(&available)))
    }

    /// 学習の入力を識別する印。同じ印なら再学習しても結果は変わらない
    /// （学習例の内容・特徴の有無・比較相手の現行モデルを含める）。
    fn data_signature_current(&self) -> String {
        let all = self.examples.load_all();
        self.data_signature(&all, None)
    }

    fn data_signature(
        &self,
        examples: &[LearningExample],
        available: Option<&std::collections::HashSet<&str>>,
    ) -> String {
        let mut builder = String::new();
        let mut sorted: Vec<&LearningExample> = examples.iter().collect();
        sorted.sort_by(|a, b| a.source_sha256.cmp(&b.source_sha256));
        for example in sorted {
            // C# は JsonSerializer.Serialize(example)。フィールドが同じ形なので
            // Debug 表現でも「変わったかどうか」の判定には十分安定する。
            write!(builder, "{example:?}").expect("String への書き込みは失敗しない");
            // 学習終了後に届いた特徴を、既に使用したものとして数えない。
            let has_signal = example.is_training_input()
                && available.map_or_else(
                    || self.features.try_load(&example.source_sha256).is_some(),
                    |loaded| loaded.contains(example.source_sha256.as_str()),
                );
            builder.push(if has_signal { '1' } else { '0' });
            builder.push(';');
        }
        if let Some(id) = self.models.current_model_id() {
            builder.push_str(&id);
        }
        hex_sha256(builder.as_bytes())
    }

    fn load_current_model(&self) -> Option<TrainedModel> {
        self.models
            .current_model_id()
            .and_then(|id| self.models.try_load(&id))
    }

    fn write(&self, message: &str) {
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
            if let Some(log) = self.log.lock().unwrap().as_ref() {
                log(message);
            }
        }));
    }
}

fn short_sha(sha256: &str) -> &str {
    if sha256.len() <= 8 {
        sha256
    } else {
        &sha256[..8]
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:X}", hasher.finalize())
}

fn panic_message(payload: &dyn std::any::Any) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}
