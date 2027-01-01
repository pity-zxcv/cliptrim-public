//! 学習済みモデルから提案を出す（C# `LearningSuggestionService`。docs/auto-cut-learning-plan.md §3・§5.4）。
//!
//! - **学習の失敗で編集を止めない**（不変条件 I5）。失敗は外へ出さず、
//!   提案できないときは `None` を返す。呼び出し側は「提案なし」と「計算できなかった」を
//!   区別する（時間切れ・切り替えは `WaitOutcome::Cancelled` / `SuggestionOutcome::Cancelled`）。
//! - 層 A（位置の癖）は `TrainedModel` に保存されていないので、
//!   モデルと同じ学習例から毎回組み立てる。
//! - レベル判定はスナップショットのキャッシュで「同じモデル・同じ学習例数・同じ設定なら
//!   前回と同じ」を保証する（画面の再読み込みで行がひとりでに進まないようにするため。
//!   昇格は `evaluate` で 1 段ずつ）。

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

use cliptrim_core::identity::Timestamp;
use cliptrim_core::index::PacketIndex;
use cliptrim_core::learning::{
    self, AutomationLevel, AutomationThresholds, LearningPanelView, LearningStatus, PositionPrior,
    SuggestedRange, SuggestionSet, features,
};
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_store::{LearningExampleStore, is_usable_key};
use cliptrim_storage::model::TrainedModel;
use cliptrim_storage::model_store::ModelStore;
use uuid::Uuid;

use crate::convert;
use crate::shared_task::{SharedTask, WaitOutcome};
use crate::signal_cache::LearningSignalCache;

/// 診断ログの保持行数（古い行から捨てる）。提案のたびに増えるので上限が要る。
const MAXIMUM_LOG_LINES: usize = 200;

/// 自動化レベルの上限と昇格のしきい値（C# `AutomationLevelSettings`）。
#[derive(Debug, Clone)]
pub struct AutomationLevelSettings {
    pub cap: AutomationLevel,
    pub thresholds: AutomationThresholds,
}

impl Default for AutomationLevelSettings {
    fn default() -> Self {
        Self {
            cap: AutomationLevel::Queue,
            thresholds: AutomationThresholds::default(),
        }
    }
}

/// 上限・しきい値の読み取り口（C# `IAutomationLevelSettings.Current`）。
/// ホストは設定ストアを繋ぐ `AppSettingsAutomationLevels` を渡す。
pub trait AutomationLevelSettingsSource: Send + Sync {
    fn current(&self) -> AutomationLevelSettings;
}

/// 提案の計算結果。`Done(None)` は「提案なし/計算できなかった」、
/// `Cancelled` は待つ側の中断（時間切れ・録画の切り替え）。
#[derive(Debug, Clone)]
pub enum SuggestionOutcome {
    Done(Option<Box<SuggestionSet>>),
    Cancelled,
}

/// 提案計算のハンドル（C# `Task<SuggestionSet?>` 相当）。
pub type SuggestionTask = SharedTask<SuggestionOutcome>;

/// 購読者（C# `Changed` / `ILearningPanelProvider.Changed`）。
type StatusListener = Box<dyn Fn(&LearningStatus) + Send + Sync>;
type PanelListener = Box<dyn Fn(&LearningPanelView) + Send + Sync>;
type RetrainListener = Box<dyn Fn() + Send + Sync>;

/// サービスの内部状態（`SharedTask::spawn` の 'static クロージャへ渡せるよう Arc で共有する）。
struct Inner {
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    models: Arc<ModelStore>,
    /// 基礎信号の抽出（記録側と共有）。
    signals: Arc<LearningSignalCache>,
    level_settings: Option<Arc<dyn AutomationLevelSettingsSource>>,
    /// 学習例の除外・復帰で再学習を予約するための通知先（監査 learn#7）。
    retrain_listeners: Mutex<Vec<RetrainListener>>,
    gate: Mutex<Gate>,
}

/// `_gate` で守る可変状態一式。
struct Gate {
    level: AutomationLevel,
    snapshot: Option<LearningPanelView>,
    snapshot_model_id: String,
    snapshot_trainable: i64,
    snapshot_fingerprint: i64,
    snapshot_settings: String,
    cached_model: Option<TrainedModel>,
    cached_model_id: Option<String>,
    /// 層 A の組み立てに使う学習例と信号（モデルと同じもの）。
    cached_prior: Option<PositionPrior>,
    /// `cached_prior` を組み立てたモデルの id。世代とずれた再利用を防ぐ。
    cached_prior_model_id: Option<String>,
    log: VecDeque<String>,
    status_listeners: Vec<StatusListener>,
    panel_listeners: Vec<PanelListener>,
}

/// 学習済みモデルから提案を出す。
pub struct LearningSuggestionService {
    inner: Arc<Inner>,
}

impl LearningSuggestionService {
    pub fn new(
        examples: Arc<LearningExampleStore>,
        features: Arc<FeatureStore>,
        models: Arc<ModelStore>,
        level_settings: Option<Arc<dyn AutomationLevelSettingsSource>>,
        signals: Arc<LearningSignalCache>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                examples,
                features,
                models,
                signals,
                level_settings,
                retrain_listeners: Mutex::new(Vec::new()),
                gate: Mutex::new(Gate {
                    level: AutomationLevel::Collecting,
                    snapshot: None,
                    snapshot_model_id: String::new(),
                    snapshot_trainable: -1,
                    snapshot_fingerprint: 0,
                    snapshot_settings: String::new(),
                    cached_model: None,
                    cached_model_id: None,
                    cached_prior: None,
                    cached_prior_model_id: None,
                    log: VecDeque::new(),
                    status_listeners: Vec::new(),
                    panel_listeners: Vec::new(),
                }),
            }),
        })
    }

    /// 再学習の要求を受け取る購読者を足す。学習例の除外・復帰で世代が変わるとき呼ぶ
    ///（監査 learn#7「除外時は影響を受ける世代を利用対象から外して再学習を予約し」）。
    pub fn on_retrain_requested(&self, listener: RetrainListener) {
        self.inner.retrain_listeners.lock().unwrap().push(listener);
    }

    /// 除外・復帰で世代が変わったあとに再学習を別スレッドで通知する。
    /// リスナー内の学習が例外・パニックでも呼び出し側へ伝えない（I5: fail-open）。
    fn fire_retrain_listeners(&self) {
        if self.inner.retrain_listeners.lock().unwrap().is_empty() {
            return;
        }
        let inner = self.inner.clone();
        let thread_inner = inner.clone();
        let spawned = std::thread::Builder::new()
            .name("cliptrim-learn-retrain".to_string())
            .spawn(move || {
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    let list = thread_inner.retrain_listeners.lock().unwrap();
                    for listener in list.iter() {
                        let _ = std::panic::catch_unwind(AssertUnwindSafe(listener));
                    }
                }));
            });
        if let Err(error) = spawned {
            write_log(
                &inner,
                &format!("learning: retrain 通知を起動できませんでした: {error}"),
            );
        }
    }

    /// `LearningStatus` の購読者を足す（C# `Changed +=`）。
    pub fn on_status_changed(&self, listener: StatusListener) {
        self.inner
            .gate
            .lock()
            .unwrap()
            .status_listeners
            .push(listener);
    }

    /// `LearningPanelView` の購読者を足す（C# `ILearningPanelProvider.Changed +=`）。
    pub fn on_panel_changed(&self, listener: PanelListener) {
        self.inner
            .gate
            .lock()
            .unwrap()
            .panel_listeners
            .push(listener);
    }

    /// 学習の状態が変わったことを購読者へ知らせる（モデルを採用した・巻き戻した・消去したとき）。
    /// 購読者の呼び出しはロックの外で行う（購読側が状態を読み返してもデッドロックしない）。
    /// パニックで抜けても RAII ガードで必ず購読者を戻すため購読者を失わない。
    pub fn notify_changed(&self) {
        struct RestoreStatus<'a> {
            gate: &'a Mutex<Gate>,
            listener: Option<StatusListener>,
        }
        impl Drop for RestoreStatus<'_> {
            fn drop(&mut self) {
                if let Some(listener) = self.listener.take() {
                    self.gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .status_listeners
                        .push(listener);
                }
            }
        }
        struct RestorePanel<'a> {
            gate: &'a Mutex<Gate>,
            listener: Option<PanelListener>,
        }
        impl Drop for RestorePanel<'_> {
            fn drop(&mut self) {
                if let Some(listener) = self.listener.take() {
                    self.gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .panel_listeners
                        .push(listener);
                }
            }
        }

        let status = self.current();
        let panel = self.panel();
        let status_count = self
            .inner
            .gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status_listeners
            .len();
        for _ in 0..status_count {
            let listener = {
                let mut gate = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
                if gate.status_listeners.is_empty() {
                    break;
                }
                gate.status_listeners.remove(0)
            };
            let guard = RestoreStatus {
                gate: &self.inner.gate,
                listener: Some(listener),
            };
            if let Some(f) = guard.listener.as_ref() {
                f(&status);
            }
        }
        let panel_count = self
            .inner
            .gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .panel_listeners
            .len();
        for _ in 0..panel_count {
            let listener = {
                let mut gate = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
                if gate.panel_listeners.is_empty() {
                    break;
                }
                gate.panel_listeners.remove(0)
            };
            let guard = RestorePanel {
                gate: &self.inner.gate,
                listener: Some(listener),
            };
            if let Some(f) = guard.listener.as_ref() {
                f(&panel);
            }
        }
    }

    /// 学習の状態（ヘッダーのチップと学習パネルに出す）。
    /// 読み取るたびに評価し直すが、**同じモデルの間は同じレベルを返す**。
    pub fn current(&self) -> LearningStatus {
        let mut gate = self.inner.gate.lock().unwrap();
        let model = current_model(&self.inner, &mut gate);
        let snapshot = build_snapshot(&self.inner, &mut gate, model.as_ref());
        LearningStatus {
            level: snapshot.level,
            example_count: snapshot.example_count,
            required_example_count: snapshot.required_example_count,
            model_id: model.as_ref().map(|m| m.model_id.clone()),
            last_evaluated_at_utc_ticks: model.as_ref().map(|m| m.created_at.utc_ticks()),
            summary: snapshot.headline.clone(),
        }
    }

    /// 学習パネルの 1 画面分（docs/auto-cut-learning-plan.md §7.3）。
    pub fn panel(&self) -> LearningPanelView {
        let mut gate = self.inner.gate.lock().unwrap();
        let model = current_model(&self.inner, &mut gate);
        build_snapshot(&self.inner, &mut gate, model.as_ref()).clone()
    }

    /// 現在の自動化レベル。
    pub fn level(&self) -> AutomationLevel {
        self.panel().level
    }

    /// 上限レベル（設定）。
    pub fn cap(&self) -> AutomationLevel {
        self.inner
            .level_settings
            .as_ref()
            .map(|s| s.current().cap)
            .unwrap_or(AutomationLevelSettings::default().cap)
    }

    /// この録画を学習から除外する（学習パネルの「この録画を学習から除外」。docs §6.5）。
    /// 記録は消さずに `excluded_from_training` を立てるだけ（後から戻せるようにする）。
    /// 特徴量も残す（I5・I7）。
    /// 戻り値: 実際に切り替えたとき `true`（学習例が無い・すでに除外済みのときは `false`）。
    pub fn exclude_from_training(&self, source_sha256: &str) -> bool {
        self.set_excluded_flag(source_sha256, true, "学習から除外")
    }

    /// この録画の除外を取り消す（学習パネルの「学習に戻す」）。
    pub fn include_in_training(&self, source_sha256: &str) -> bool {
        self.set_excluded_flag(source_sha256, false, "学習に戻す")
    }

    fn set_excluded_flag(&self, source_sha256: &str, excluded: bool, verb: &str) -> bool {
        if !is_usable_key(Some(source_sha256)) {
            return false;
        }
        let inner = self.inner.clone();
        let sha = source_sha256.to_string();
        let result = std::panic::catch_unwind(AssertUnwindSafe(move || {
            let changed_flag = std::sync::atomic::AtomicBool::new(false);
            let _ = inner.examples.update(&sha, &|current| match current {
                None => None,
                Some(e) if e.excluded_from_training == excluded => None,
                Some(e) => {
                    changed_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                    let mut next = e.clone();
                    next.excluded_from_training = excluded;
                    Some(next)
                }
            });
            changed_flag.load(std::sync::atomic::Ordering::Relaxed)
        }));
        match result {
            Ok(changed) => {
                if changed {
                    self.invalidate_learning_cache();
                    // 世代が変わるので再学習を予約する（監査 learn#7）。
                    // 再学習が済むまでは世代の有効例だけで位置分布を組み直す。
                    self.fire_retrain_listeners();
                }
                self.write(&format!(
                    "learning: {verb}: {} -> {}",
                    short_sha(source_sha256),
                    changed
                ));
                changed
            }
            Err(payload) => {
                let name = if excluded {
                    "exclude from training"
                } else {
                    "include in training"
                };
                self.write(&format!(
                    "learning: {name} failed: {}",
                    panic_message(&*payload)
                ));
                false
            }
        }
    }

    /// 録画を開いた直後に基礎信号の抽出を先回りで始める（C# `ILearningWarmUp.WarmUp`）。
    /// 待たずに戻り、失敗しても例外を出さない（I5）。
    pub fn warm_up(&self, index: &PacketIndex) {
        let result =
            std::panic::catch_unwind(AssertUnwindSafe(|| self.inner.signals.get_or_start(index)));
        let Ok(task) = result else {
            self.write("warm-up failed");
            return;
        };
        // 結果は使わない（キャッシュに載せるだけ）。失敗は観測してログへ。
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            if let Err(error) = task.wait() {
                write_log(&inner, &format!("warm-up failed: {error}"));
            }
        });
    }

    /// 提案を計算する。**呼び出し側を塞がない**：重い処理（音声デコードの待ち・
    /// 特徴の組み立て・採点）はすべて専用スレッド上で行い、未完了のハンドルをすぐ返す。
    ///
    /// `is_cancelled` が真になったら計算を中断して `SuggestionOutcome::Cancelled` で終わる
    /// （呼び出し側は時間切れを「計算できなかった」と区別して表示するため。計画書 §6.5）。
    /// それ以外の失敗は fail-open（I5）で、ログに残して `Done(None)` を返す。
    pub fn suggest(
        &self,
        index: &PacketIndex,
        is_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> SuggestionTask {
        let inner = self.inner.clone();
        let index = index.clone();
        SharedTask::spawn(
            move || Ok(suggest_core(&inner, &index, &*is_cancelled)),
            |_| {},
        )
    }

    /// `suggest` の中身を同じスレッドで走らせる（試験・同期呼び出し用）。
    pub fn suggest_blocking(
        &self,
        index: &PacketIndex,
        is_cancelled: &dyn Fn() -> bool,
    ) -> SuggestionOutcome {
        suggest_core(&self.inner, index, is_cancelled)
    }

    /// 学習データをすべて消す（学習パネルの「学習データを消去」）。
    pub fn forget_all(&self) {
        let inner = self.inner.clone();
        let result = std::panic::catch_unwind(AssertUnwindSafe(move || {
            inner.examples.forget_all();
            inner.features.forget_all();
            inner.models.forget_all();
            inner.signals.clear();
            {
                let mut gate = inner.gate.lock().unwrap();
                gate.cached_model = None;
                gate.cached_model_id = None;
                gate.cached_prior = None;
                gate.cached_prior_model_id = None;
                gate.snapshot = None;
                // 学習データが無くなったので、レベルも収集へ戻す（しきい値の判定をやり直す）。
                gate.level = AutomationLevel::Collecting;
            }
            write_log(&inner, "learning: 学習データを消去しました");
        }));
        if let Err(payload) = result {
            self.write(&format!(
                "learning forget failed: {}",
                panic_message(&*payload)
            ));
        }
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| self.notify_changed()));
    }

    /// 1 つ前のモデルへ戻す。
    pub fn rollback_model(&self) {
        let inner = self.inner.clone();
        let result = std::panic::catch_unwind(AssertUnwindSafe(move || {
            let Some(model_id) = inner.models.try_rollback() else {
                write_log(&inner, "learning: 戻せるモデルがありません");
                return;
            };
            {
                let mut gate = inner.gate.lock().unwrap();
                gate.cached_model = None;
                gate.cached_model_id = None;
                gate.cached_prior = None;
                gate.cached_prior_model_id = None;
                gate.snapshot = None;
            }
            write_log(&inner, &format!("learning: モデルを戻しました: {model_id}"));
        }));
        if let Err(payload) = result {
            self.write(&format!(
                "learning rollback failed: {}",
                panic_message(&*payload)
            ));
        }
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| self.notify_changed()));
    }

    /// 新しいモデルを採用したときに呼ぶ。キャッシュを捨てて次の `current` から
    /// 新しいモデルを使う（学習は別スレッドで走るので、画面の表示だけ更新する）。
    pub fn invalidate_model(&self) {
        {
            let mut gate = self.inner.gate.lock().unwrap();
            gate.cached_model = None;
            gate.cached_model_id = None;
            gate.cached_prior = None;
            gate.cached_prior_model_id = None;
            gate.snapshot = None;
        }
        self.notify_changed();
    }

    /// 内部のログ（診断用）。
    pub fn log_lines(&self) -> Vec<String> {
        self.inner
            .gate
            .lock()
            .unwrap()
            .log
            .iter()
            .cloned()
            .collect()
    }

    /// 学習に使うデータが変わったので、層 A のキャッシュを作り直させる。
    fn invalidate_learning_cache(&self) {
        {
            let mut gate = self.inner.gate.lock().unwrap();
            gate.cached_model = None;
            gate.cached_model_id = None;
            gate.cached_prior = None;
            gate.cached_prior_model_id = None;
            gate.snapshot = None;
        }
        self.notify_changed();
    }

    fn write(&self, message: &str) {
        write_log(&self.inner, message);
    }
}

fn suggest_core(
    inner: &Arc<Inner>,
    index: &PacketIndex,
    is_cancelled: &dyn Fn() -> bool,
) -> SuggestionOutcome {
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if is_cancelled() {
            return SuggestionOutcome::Cancelled;
        }

        let model = {
            let mut gate = inner.gate.lock().unwrap_or_else(|e| e.into_inner());
            current_model(inner, &mut gate)
        };
        if model.filter(|m| m.is_valid()).is_none() {
            write_log(inner, "suggestion: モデルが無いので提案しません");
            return SuggestionOutcome::Done(None);
        }

        let source = index.source().clone();
        // 抽出は共有の Task。取り消されるのは「待つこと」だけで、抽出は続けて次回に使い回す。
        let signals = match inner.signals.get_or_start(index).wait_cancel(is_cancelled) {
            WaitOutcome::Done(Ok(signals)) => signals,
            WaitOutcome::Done(Err(error)) => {
                write_log(inner, &format!("suggestion failed: {error}"));
                return SuggestionOutcome::Done(None);
            }
            WaitOutcome::Cancelled | WaitOutcome::Timeout => {
                return SuggestionOutcome::Cancelled;
            }
        };

        // 信号の抽出待ちの間にモデルが差し替わることがある。待った後に
        // モデルとレベルを同じスナップショットから取り直す。
        let (model, level) = {
            let mut gate = inner.gate.lock().unwrap_or_else(|e| e.into_inner());
            let Some(model_now) = current_model(inner, &mut gate).filter(|m| m.is_valid()) else {
                write_log_locked(&mut gate, "suggestion: モデルが無いので提案しません");
                return SuggestionOutcome::Done(None);
            };
            let level = build_snapshot(inner, &mut gate, Some(&model_now)).level;
            (model_now, level)
        };
        // 収集中なら特徴量構築・推論・復号を省いて早期終了する（信号キャッシュのウォームアップは完了済み）。
        if level == AutomationLevel::Collecting {
            write_log(inner, "suggestion: 収集中なので提案しません");
            return SuggestionOutcome::Done(None);
        }

        if signals.grid.count() == 0 {
            write_log(inner, "suggestion: セグメントが無いので提案しません");
            return SuggestionOutcome::Done(None);
        }

        let feature_vector = features::build(&signals);
        let core_model = convert::to_core_model(&model);
        let prior = prior_for(inner, &model);
        let seconds_per_tick = if signals.header.video_time_base_denominator > 0 {
            signals.header.video_time_base_numerator as f64
                / signals.header.video_time_base_denominator as f64
        } else {
            0.0
        };

        let probabilities = core_model.score(&feature_vector, &prior, seconds_per_tick);
        let decoded = learning::decode_ranges(&feature_vector, &probabilities, &core_model.decoder);
        // 画面に出す 1 件にそろえる（監査 learn#1。全候補を控えに入れると
        // 採用判定の件数一致が実態とずれる）。
        let ranges: Vec<_> = learning::select_primary(&decoded).into_iter().collect();
        let level = {
            let mut gate = inner.gate.lock().unwrap();
            let model_now = current_model(inner, &mut gate);
            if model_now.as_ref().map(|m| m.model_id.as_str()) != Some(model.model_id.as_str()) {
                write_log_locked(
                    &mut gate,
                    "suggestion: 計算中にモデルが更新されたため中止します",
                );
                return SuggestionOutcome::Cancelled;
            }
            // 空の結果も画面の控えを消すので、同じ世代のときだけ返す。
            if ranges.is_empty() {
                write_log_locked(&mut gate, "suggestion: 復号結果が空でした");
                return SuggestionOutcome::Done(None);
            }
            build_snapshot(inner, &mut gate, model_now.as_ref()).level
        };
        // 収集中（件数・再現率が昇格に足りない、または上限設定）なら提案を出さない
        //（AutomationLevel::Collecting「記録のみで提案は出さない」）。
        // 出すと初期の偏りが無修正保存を通して学習を強めてしまう。
        // 提案の控えも作られず、画面は設定の末尾秒数に戻る。
        if level == AutomationLevel::Collecting {
            write_log(inner, "suggestion: 収集中なので提案しません");
            return SuggestionOutcome::Done(None);
        }

        let suggestion_set = SuggestionSet {
            source,
            model_id: model.model_id.clone(),
            level,
            ranges: ranges
                .iter()
                .map(|range| SuggestedRange {
                    suggestion_id: Uuid::new_v4(),
                    start_pts: range.start_pts,
                    end_pts: range.end_pts_exclusive,
                    confidence: range.confidence,
                    reasons: core_model.reasons.clone(),
                })
                .collect(),
            segment_scores: probabilities.iter().map(|value| *value as f32).collect(),
            created_at_utc_ticks: Timestamp::now().utc_ticks(),
        };

        write_log(
            inner,
            &format!("suggestion: {} 件 / {}", ranges.len(), model.model_id),
        );
        SuggestionOutcome::Done(Some(Box::new(suggestion_set)))
    }));
    match result {
        Ok(outcome) => outcome,
        Err(payload) => {
            write_log(
                inner,
                &format!("suggestion failed: {}", panic_message(&*payload)),
            );
            SuggestionOutcome::Done(None)
        }
    }
}

fn current_model(inner: &Inner, gate: &mut Gate) -> Option<TrainedModel> {
    let latest_id = inner.models.current_model_id()?;
    if let (Some(cached), Some(cached_id)) = (&gate.cached_model, &gate.cached_model_id)
        && *cached_id == latest_id
    {
        return Some(cached.clone());
    }

    // 最新世代が破損・欠損・旧スキーマなら、世代履歴を遡って最初の有効モデルへフォールバックする。
    let mut chosen: Option<TrainedModel> = None;
    for candidate_id in inner.models.generations().into_iter().rev() {
        if let Some(loaded) = inner.models.try_load(&candidate_id)
            && loaded.is_valid()
        {
            chosen = Some(loaded);
            break;
        }
        write_log_locked(
            gate,
            &format!("learning: モデルを読めないため前世代を確認します: {candidate_id}"),
        );
    }

    gate.cached_model = chosen.clone();
    gate.cached_model_id = Some(latest_id);
    chosen
}

/// 層 A を組み立てる。モデルは層 A を持たないので、学習例と信号から毎回作る。
/// 学習例が 3 本未満なら `PositionPrior::empty`（＝学習不足）。
///
/// 監査 learn#7: 分布は採用モデルの世代（`source_sha256` の一覧）に固定する。
/// 現在の全対象例から組み直すと、不採用・巻き戻し・再起動で予測が変わり得た。
/// 世代内でも除外された例は使わない（除外条件を優先）。除外で世代の有効例が
/// 下限を割ると学習不足となり、再学習が済むまで通常の末尾範囲へ戻る。
fn prior_for(inner: &Arc<Inner>, model: &TrainedModel) -> PositionPrior {
    let anchor = convert::to_core_model(model).anchor;
    {
        let gate = inner.gate.lock().unwrap();
        if let (Some(prior), Some(cached_id)) = (&gate.cached_prior, &gate.cached_prior_model_id)
            && *cached_id == model.model_id
            && prior.example_count() >= learning::models::prior::MINIMUM_EXAMPLES
        {
            return prior.clone().with_preferred_anchor(anchor);
        }
    }

    // 世代に属する例だけを使う。世代に無い新しい例は採用済みモデルの予測を変えない。
    let generation: std::collections::HashSet<&str> =
        model.source_sha256.iter().map(|sha| sha.as_str()).collect();
    let mut examples_core = Vec::new();
    let mut signals = Vec::new();
    for example in inner.examples.load_all() {
        if !generation.contains(example.source_sha256.as_str()) {
            continue;
        }
        if !example.is_training_input() {
            continue;
        }
        let Some(signal) = inner.features.try_load(&example.source_sha256) else {
            continue;
        };
        examples_core.push(convert::to_core_example(&example));
        signals.push(signal);
    }

    if examples_core.is_empty() {
        return PositionPrior::empty();
    }

    let prior = PositionPrior::train(&examples_core, &signals).with_preferred_anchor(anchor);
    let mut gate = inner.gate.lock().unwrap();
    gate.cached_prior = Some(prior.clone());
    gate.cached_prior_model_id = Some(model.model_id.clone());
    prior
}

/// 現在の学習例とモデルの成績から、レベル判定と学習パネルの材料を作る。
/// 呼び出し側で `gate` のロックを取っていること。
///
/// 交差検証の成績（`TrainedModel.metrics`）は CV の値そのものを使う。
/// 直近 10 本の実績（無修正率・却下率・境界のずれ・見逃し）は保存記録から数える。
/// レベルの上げ下げは `evaluate` に任せる（1 段ずつ）。
fn build_snapshot(
    inner: &Inner,
    gate: &mut Gate,
    model: Option<&TrainedModel>,
) -> LearningPanelView {
    let model_id = model.map(|m| m.model_id.clone()).unwrap_or_default();
    let examples = inner.examples.load_all();
    let trainable = examples.iter().filter(|e| e.is_training_input()).count() as i64;
    let fingerprint = examples_fingerprint(&examples);
    let settings = inner
        .level_settings
        .as_ref()
        .map(|s| s.current())
        .unwrap_or_default();
    let settings_key = settings_key(&settings);

    // 同じモデル・同じ学習例（更新内容含む）・同じ設定なら、前回の判定をそのまま返す。
    // これをしないと「1 段ずつ」の意味が無くなり、画面の再読み込みだけでレベルが進む。
    if let Some(snapshot) = &gate.snapshot
        && gate.snapshot_model_id == model_id
        && gate.snapshot_trainable == trainable
        && gate.snapshot_fingerprint == fingerprint
        && gate.snapshot_settings == settings_key
    {
        return snapshot.clone();
    }

    let core_examples: Vec<learning::LearningExample> = examples
        .iter()
        .filter(|e| e.is_training_input())
        .map(convert::to_core_example)
        .collect();
    let assessment = learning::LevelAssessment::create(
        &core_examples,
        model.map(|m| m.metrics.clip_recall).unwrap_or(0.0),
        model
            .map(|m| m.metrics.boundary_error_median_segments)
            .unwrap_or(0.0),
        learning::RECENT_WINDOW,
    );

    let decision = learning::evaluate_automation_level(
        &assessment,
        settings.cap,
        Some(&settings.thresholds),
        Some(gate.level),
    );
    gate.level = decision.level;

    let recent = learning::summarize_recent_outcomes(&core_examples, learning::RECENT_WINDOW);
    let required = learning::required_examples_for(decision.level, Some(&settings.thresholds));
    let snapshot = learning::learning_panel_view(
        &decision,
        &assessment,
        recent,
        model.map(|m| m.model_id.clone()),
        required,
    );

    gate.snapshot = Some(snapshot.clone());
    gate.snapshot_model_id = model_id;
    gate.snapshot_trainable = trainable;
    gate.snapshot_fingerprint = fingerprint;
    gate.snapshot_settings = settings_key;
    snapshot
}

fn examples_fingerprint(examples: &[cliptrim_storage::learning_domain::LearningExample]) -> i64 {
    let mut hash: u64 = 14695981039346656037;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(1099511628211);
    };
    for example in examples.iter().filter(|e| e.is_training_input()) {
        mix(example.updated_at.utc_ticks() as u64);
        mix(example.commits.len() as u64);
        if let Some(last) = example.commits.last() {
            mix(last.manual_added as u64);
            for o in &last.outcomes {
                mix(o.start_shift_segments as u64);
                mix(o.end_shift_segments as u64);
            }
        }
    }
    hash as i64
}

/// 設定の違いで判定が変わるものだけを集めたキー（C# `SettingsKey`）。
fn settings_key(settings: &AutomationLevelSettings) -> String {
    let t = &settings.thresholds;
    format!(
        "{}|{}|{:.3}|{}|{:.3}|{:.3}|{:.3}|{}|{:.3}|{}",
        settings.cap as i32,
        t.suggest_examples,
        t.suggest_recall,
        t.draft_examples,
        t.draft_recall,
        t.draft_maximum_boundary_error,
        t.draft_maximum_rejection_rate,
        t.queue_examples,
        t.queue_minimum_unchanged_rate,
        t.queue_maximum_manual_added,
    )
}

fn write_log(inner: &Arc<Inner>, message: &str) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let mut gate = inner.gate.lock().unwrap();
        write_log_locked(&mut gate, message);
    }));
}

fn write_log_locked(gate: &mut Gate, message: &str) {
    gate.log.push_back(message.to_string());
    while gate.log.len() > MAXIMUM_LOG_LINES {
        gate.log.pop_front();
    }
}

fn short_sha(sha256: &str) -> &str {
    if sha256.len() <= 8 {
        sha256
    } else {
        &sha256[..8]
    }
}

pub(crate) fn panic_message(payload: &dyn std::any::Any) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}
