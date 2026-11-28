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

/// サービスの内部状態（`SharedTask::spawn` の 'static クロージャへ渡せるよう Arc で共有する）。
struct Inner {
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    models: Arc<ModelStore>,
    /// 基礎信号の抽出（記録側と共有）。
    signals: Arc<LearningSignalCache>,
    level_settings: Option<Arc<dyn AutomationLevelSettingsSource>>,
    gate: Mutex<Gate>,
}

/// `_gate` で守る可変状態一式。
struct Gate {
    level: AutomationLevel,
    snapshot: Option<LearningPanelView>,
    snapshot_model_id: String,
    snapshot_trainable: i64,
    snapshot_settings: String,
    cached_model: Option<TrainedModel>,
    cached_model_id: Option<String>,
    /// 層 A の組み立てに使う学習例と信号（モデルと同じもの）。
    cached_prior: Option<PositionPrior>,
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
                gate: Mutex::new(Gate {
                    level: AutomationLevel::Collecting,
                    snapshot: None,
                    snapshot_model_id: String::new(),
                    snapshot_trainable: -1,
                    snapshot_settings: String::new(),
                    cached_model: None,
                    cached_model_id: None,
                    cached_prior: None,
                    log: VecDeque::new(),
                    status_listeners: Vec::new(),
                    panel_listeners: Vec::new(),
                }),
            }),
        })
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
    /// 購読者がパニックしたら呼び出し側へ伝播する（C# のイベントと同じ。トレーナー側で catch される）。
    pub fn notify_changed(&self) {
        let status = self.current();
        let panel = self.panel();
        // 通知開始時点の購読者にだけ送る（送信中に増えた分は次回の通知へ）。
        // 先頭から取り出して末尾へ戻す巡回にし、パニックで抜けても購読者を失わない。
        let status_count = self.inner.gate.lock().unwrap().status_listeners.len();
        for _ in 0..status_count {
            let listener = {
                let mut gate = self.inner.gate.lock().unwrap();
                if gate.status_listeners.is_empty() {
                    break;
                }
                gate.status_listeners.remove(0)
            };
            listener(&status);
            self.inner
                .gate
                .lock()
                .unwrap()
                .status_listeners
                .push(listener);
        }
        let panel_count = self.inner.gate.lock().unwrap().panel_listeners.len();
        for _ in 0..panel_count {
            let listener = {
                let mut gate = self.inner.gate.lock().unwrap();
                if gate.panel_listeners.is_empty() {
                    break;
                }
                gate.panel_listeners.remove(0)
            };
            listener(&panel);
            self.inner
                .gate
                .lock()
                .unwrap()
                .panel_listeners
                .push(listener);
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
        self.notify_changed();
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
        self.notify_changed();
    }

    /// 新しいモデルを採用したときに呼ぶ。キャッシュを捨てて次の `current` から
    /// 新しいモデルを使う（学習は別スレッドで走るので、画面の表示だけ更新する）。
    pub fn invalidate_model(&self) {
        {
            let mut gate = self.inner.gate.lock().unwrap();
            gate.cached_model = None;
            gate.cached_model_id = None;
            gate.cached_prior = None;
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
            let mut gate = inner.gate.lock().unwrap();
            current_model(inner, &mut gate)
        };
        let Some(model) = model.filter(|m| m.is_valid()) else {
            write_log(inner, "suggestion: モデルが無いので提案しません");
            return SuggestionOutcome::Done(None);
        };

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

        if signals.grid.count() == 0 {
            write_log(inner, "suggestion: セグメントが無いので提案しません");
            return SuggestionOutcome::Done(None);
        }

        let feature_vector = features::build(&signals);
        let core_model = convert::to_core_model(&model);
        let prior = prior_for(inner, core_model.anchor);
        let seconds_per_tick = if signals.header.video_time_base_denominator > 0 {
            signals.header.video_time_base_numerator as f64
                / signals.header.video_time_base_denominator as f64
        } else {
            0.0
        };

        let probabilities = core_model.score(&feature_vector, &prior, seconds_per_tick);
        let ranges = learning::decode_ranges(&feature_vector, &probabilities, &core_model.decoder);
        if ranges.is_empty() {
            write_log(inner, "suggestion: 復号結果が空でした");
            return SuggestionOutcome::Done(None);
        }

        let level = {
            let mut gate = inner.gate.lock().unwrap();
            let model_now = current_model(inner, &mut gate);
            build_snapshot(inner, &mut gate, model_now.as_ref()).level
        };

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
    let model_id = inner.models.current_model_id()?;
    if let (Some(cached), Some(cached_id)) = (&gate.cached_model, &gate.cached_model_id)
        && *cached_id == model_id
    {
        return Some(cached.clone());
    }

    let model = inner.models.try_load(&model_id);
    if model.is_none() {
        write_log_locked(gate, &format!("learning: モデルを読めません: {model_id}"));
    }

    gate.cached_model = model.clone();
    gate.cached_model_id = Some(model_id);
    model
}

/// 層 A を組み立てる。モデルは層 A を持たないので、学習例と信号から毎回作る。
/// 学習例が 3 本未満なら `PositionPrior::empty`（＝学習不足）。
fn prior_for(inner: &Arc<Inner>, anchor: learning::PositionAnchor) -> PositionPrior {
    {
        let gate = inner.gate.lock().unwrap();
        if let Some(prior) = &gate.cached_prior
            && prior.example_count() >= learning::models::prior::MINIMUM_EXAMPLES
        {
            return prior.clone().with_preferred_anchor(anchor);
        }
    }

    let mut examples_core = Vec::new();
    let mut signals = Vec::new();
    for example in inner.examples.load_all() {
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
    inner.gate.lock().unwrap().cached_prior = Some(prior.clone());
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
    let settings = inner
        .level_settings
        .as_ref()
        .map(|s| s.current())
        .unwrap_or_default();
    let settings_key = settings_key(&settings);

    // 同じモデル・同じ学習例・同じ設定なら、前回の判定をそのまま返す。
    // これをしないと「1 段ずつ」の意味が無くなり、画面の再読み込みだけでレベルが進む。
    if let Some(snapshot) = &gate.snapshot
        && gate.snapshot_model_id == model_id
        && gate.snapshot_trainable == trainable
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
    gate.snapshot_settings = settings_key;
    snapshot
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
