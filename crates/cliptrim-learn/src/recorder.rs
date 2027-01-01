//! 保存結果を学習記録として残す（C# `LearningRecorder`。docs/auto-cut-learning-plan.md §3・§4.3）。
//!
//! - **学習の失敗で保存を止めない**（不変条件 I5）。`record_commit` は例外を投げず、
//!   失敗はログへ流すだけにする。
//! - 保存に成功した `ExportPlan` の `video_in_pts / video_out_pts_exclusive` が
//!   そのまま誤差ゼロの正解ラベルになる。ラベル付けの作業は要らない。
//! - 特徴量の抽出はバックグラウンドで行い、**ラベル（学習例）は先に書く**。
//!   元動画は後から削除されるので、抽出手順を待たせてラベルまで失うことを避ける。
//! - **範囲が 2 つ以上の保存は学習例にしない**（ui-spec v4 の規則。
//!   除外理由 `MultipleRanges` を `exclusions.json` に残す）。
//! - スキップした保存（保存なしの確認）は記録しない。
//! - 学習データは `learning/` の下だけに書く（不変条件 I7）。`cache/` には一切書かない。

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::identity::SourceIdentity;
use cliptrim_core::index::PacketIndex;
use cliptrim_core::learning::{FEATURE_SCHEMA_VERSION, MATCH_IOU};
use cliptrim_core::progress::ExportRunResult;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{
    ExclusionReason, LearningCommit, LearningExample, LearningOutcome, LearningOutcomeResult,
    LearningProfile, LearningRange, LearningSuggestion,
};
use cliptrim_storage::learning_metrics_store::{LearningMetricEligibility, LearningMetricsStore};
use cliptrim_storage::learning_store::{LearningExampleStore, is_usable_key};
use cliptrim_storage::paths::ClipTrimPaths;
use uuid::Uuid;

use crate::metrics;
use crate::shared_task::{SharedTask, TaskFailure, WaitOutcome};
use crate::signal_cache::LearningSignalCache;

/// 削除前の待ち時間の上限（計画書 §3・§4.2 の「最大 10 秒」）。
pub const FEATURE_PERSIST_TIMEOUT: Duration = Duration::from_secs(10);

/// 索引の作り方。`None` なら特徴量の抽出をしない（ラベルの記録だけ行う）。
/// 保存済みのディスクキャッシュを使う実装を渡す想定（C# `indexFactory`）。
pub type IndexFactory = Arc<dyn Fn(&str) -> Option<PacketIndex> + Send + Sync>;

/// 提案との差分の計算に使う、画面へ出した提案一式。
/// 提案の時点では SHA-256 が未確定のことがあるため、実体キーで持つ。
#[derive(Debug, Clone)]
pub struct PendingSuggestion {
    pub model_id: String,
    /// `AutomationLevel` の enum 名（"Suggest" など。C# `Level.ToString()`）。
    pub level: String,
    /// 提案範囲。
    pub ranges: Vec<PendingSuggestedRange>,
}

/// 提案した範囲 1 件。
#[derive(Debug, Clone, Copy)]
pub struct PendingSuggestedRange {
    pub suggestion_id: Uuid,
    pub start_pts: i64,
    pub end_pts: i64,
}

/// 特徴の抽出タスクのハンドル。
pub type PendingTask = SharedTask<()>;

/// 学習例が増えたので再学習してほしい、という通知の購読者。
pub type RetrainListener = Box<dyn Fn() + Send + Sync>;

/// ログの出力先（失敗の理由を残す）。
pub type LogFn = Box<dyn Fn(&str) + Send + Sync>;

/// `AutomationLevel` の enum 名（C# `level.ToString()`）。
pub fn level_enum_name(level: cliptrim_core::learning::AutomationLevel) -> String {
    match level {
        cliptrim_core::learning::AutomationLevel::Collecting => "Collecting",
        cliptrim_core::learning::AutomationLevel::Suggest => "Suggest",
        cliptrim_core::learning::AutomationLevel::Draft => "Draft",
        cliptrim_core::learning::AutomationLevel::Queue => "Queue",
    }
    .to_string()
}

/// `SuggestionSet`（core）から控えを作る。
pub fn pending_suggestion_of(set: &cliptrim_core::learning::SuggestionSet) -> PendingSuggestion {
    PendingSuggestion {
        model_id: set.model_id.clone(),
        level: level_enum_name(set.level),
        ranges: set
            .ranges
            .iter()
            .map(|range| PendingSuggestedRange {
                suggestion_id: range.suggestion_id,
                start_pts: range.start_pts,
                end_pts: range.end_pts,
            })
            .collect(),
    }
}

type Log = Arc<Mutex<Option<LogFn>>>;

fn write_log(log: &Log, message: &str) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if let Some(callback) = log.lock().unwrap().as_ref() {
            callback(message);
        }
    }));
}

/// 保存結果を学習記録として残す。
pub struct LearningRecorder {
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    /// 基礎信号の抽出（提案サービスと共有。開いた直後のウォームアップ結果をここで再利用する）。
    signal_cache: Arc<LearningSignalCache>,
    /// 索引の作り方。None なら特徴量の抽出をしない（ラベルの記録だけ行う）。
    index_factory: Option<IndexFactory>,
    /// 録画の SHA-256 → 走っている抽出処理。削除前の待ち合わせに使う。
    pending: Arc<Mutex<HashMap<String, PendingTask>>>,
    /// 学習の効果を見る記録。作成に失敗しても学習例の記録は続ける（I5）。
    metrics: Option<Arc<LearningMetricsStore>>,
    /// 保存時の計画ファイル（過去の指標を復元するときだけ読む）。
    plans_directory: std::path::PathBuf,
    /// 録画の実体キー（パス・サイズ・更新時刻）→ 直近に画面へ出した提案一式。
    suggestions: Mutex<HashMap<String, PendingSuggestion>>,
    log: Log,
    retrain_listeners: Arc<Mutex<Vec<RetrainListener>>>,
}

impl LearningRecorder {
    /// - `paths`: 保存領域。
    /// - `index_factory`: 索引の作り方。None なら特徴の抽出は行わない。
    /// - `signal_cache`: 基礎信号の抽出キャッシュ。提案サービスと同じものを渡すと
    ///   開いた直後に始めた抽出を保存時に再利用する（二重抽出の防止）。
    pub fn new(
        paths: ClipTrimPaths,
        index_factory: Option<IndexFactory>,
        signal_cache: Arc<LearningSignalCache>,
    ) -> std::io::Result<Arc<Self>> {
        let examples = LearningExampleStore::new(paths.clone())?;
        let features = FeatureStore::new(paths.clone())?;
        let metrics = LearningMetricsStore::new(paths.clone()).ok().map(Arc::new);
        let plans_directory = paths.base_directory().join("app").join("plans");
        let recorder = Arc::new(Self {
            examples: Arc::new(examples),
            features: Arc::new(features),
            metrics,
            plans_directory,
            signal_cache,
            index_factory,
            pending: Arc::new(Mutex::new(HashMap::new())),
            suggestions: Mutex::new(HashMap::new()),
            log: Arc::new(Mutex::new(None)),
            retrain_listeners: Arc::new(Mutex::new(Vec::new())),
        });
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| recorder.restore_metrics()));
        Ok(recorder)
    }

    /// 試験・組み立て用: 既存のストアを共有して作る。
    pub fn with_stores(
        examples: Arc<LearningExampleStore>,
        features: Arc<FeatureStore>,
        paths: ClipTrimPaths,
        index_factory: Option<IndexFactory>,
        signal_cache: Arc<LearningSignalCache>,
    ) -> Arc<Self> {
        let metrics = LearningMetricsStore::new(paths.clone()).ok().map(Arc::new);
        let plans_directory = paths.base_directory().join("app").join("plans");
        let recorder = Arc::new(Self {
            examples,
            features,
            metrics,
            plans_directory,
            signal_cache,
            index_factory,
            pending: Arc::new(Mutex::new(HashMap::new())),
            suggestions: Mutex::new(HashMap::new()),
            log: Arc::new(Mutex::new(None)),
            retrain_listeners: Arc::new(Mutex::new(Vec::new())),
        });
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| recorder.restore_metrics()));
        recorder
    }

    /// ログの出力先を設定する。
    pub fn set_log(&self, log: LogFn) {
        *self.log.lock().unwrap() = Some(log);
    }

    /// 再学習の要求を受け取る購読者を足す（計画書 §5.5）。
    /// 保存のスレッドで学習を走らせないため、購読側がバックグラウンドで処理する。
    /// 購読者がいなければ何もしない（学習は fail-open）。
    pub fn on_retrain_requested(&self, listener: RetrainListener) {
        self.retrain_listeners.lock().unwrap().push(listener);
    }

    pub fn examples(&self) -> &Arc<LearningExampleStore> {
        &self.examples
    }

    pub fn features(&self) -> &Arc<FeatureStore> {
        &self.features
    }

    /// 直近の学習効果（記録が無ければ None）。失敗は空集計に倒さず None にする。
    pub fn effectiveness(&self, window: usize) -> Option<metrics::LearningEffectivenessSummary> {
        let metrics = self.metrics.as_ref()?;
        let summary = metrics::effectiveness_summary(&metrics.load_all(), window);
        (summary.sample_count > 0).then_some(summary)
    }

    /// 画面へ出した提案一式を控える（提案との差分を保存時に計算するため）。
    /// 提案が無い（学習不足・失敗）ときは `None` を渡すと、次の保存は「提案なし」として記録される。
    pub fn note_suggestion(&self, source: &SourceIdentity, suggestion: Option<PendingSuggestion>) {
        self.note_for_key(LearningSignalCache::key_of(source), suggestion)
    }
    pub fn note_index_suggestion(
        &self,
        index: &cliptrim_core::PacketIndex,
        suggestion: PendingSuggestion,
    ) {
        self.note_for_key(index.recording_key(), Some(suggestion))
    }
    /// 画面に提案を出さない結論になったとき、以前の控えを実体キーで消す。
    pub fn clear_index_suggestion(&self, index: &cliptrim_core::PacketIndex) {
        self.note_for_key(index.recording_key(), None)
    }
    /// モデル更新などで全録画の提案控えを無効にする。
    pub fn clear_pending_suggestions(&self) {
        self.clear_pending_suggestions_except(None);
    }

    /// モデル更新などで提案控えを無効にする。現在表示中の録画キーだけは残せる。
    pub fn clear_pending_suggestions_except(&self, keep_key: Option<&str>) {
        let mut map = self.suggestions.lock().unwrap_or_else(|e| e.into_inner());
        match keep_key {
            Some(keep) => map.retain(|k, _| k == keep),
            None => map.clear(),
        }
    }
    fn note_for_key(&self, key: String, suggestion: Option<PendingSuggestion>) {
        const MAX_PENDING_SUGGESTIONS: usize = 256;
        let mut map = self.suggestions.lock().unwrap_or_else(|e| e.into_inner());
        match suggestion {
            None => {
                map.remove(&key);
            }
            Some(suggestion) => {
                if !map.contains_key(&key)
                    && map.len() >= MAX_PENDING_SUGGESTIONS
                    && let Some(evict) = map.keys().next().cloned()
                {
                    map.remove(&evict);
                }
                map.insert(key, suggestion);
            }
        }
    }

    /// この録画の提案を控えているか（テスト・診断用）。
    pub fn has_pending_suggestion(&self, source: &SourceIdentity) -> bool {
        self.suggestions
            .lock()
            .unwrap()
            .contains_key(&LearningSignalCache::key_of(source))
    }

    /// この録画を学習の記録対象から外す・戻す（ui-spec の学習除外ボタン）。
    /// 実体キーで learning/exclusions.json へ残し、`record_commit` がそれを見て記録を止める。
    /// 既存の学習例があれば対象フラグも合わせる。失敗しても編集・保存を止めない（I5）。
    pub fn set_training_excluded(&self, source: &SourceIdentity, excluded: bool) {
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            self.examples
                .set_source_excluded(&LearningSignalCache::key_of(source), excluded);
            if is_usable_key(Some(&source.sha256)) {
                let _ = self
                    .examples
                    .update(&source.sha256, &|current| match current {
                        None => None,
                        Some(c) if c.excluded_from_training == excluded => None,
                        Some(c) => {
                            let mut next = c.clone();
                            next.excluded_from_training = excluded;
                            Some(next)
                        }
                    });
            }
            format!(
                "learning: 記録対象{}: {}",
                if excluded { "外" } else { "内" },
                source.canonical_path
            )
        }));
        match result {
            Ok(message) => {
                self.write_owned(&message);
                self.fire_retrain_listeners();
            }
            Err(_) => self.write_owned("learning: set training excluded failed"),
        }
    }

    /// この録画が学習の記録対象外か。
    /// 読めなくても「対象内」に倒す（除外の失敗で編集を止めない。I5）。
    pub fn is_training_excluded(&self, source: &SourceIdentity) -> bool {
        std::panic::catch_unwind(AssertUnwindSafe(|| {
            self.examples
                .is_source_excluded(&LearningSignalCache::key_of(source))
        }))
        .unwrap_or(false)
    }

    /// 保存が全成功したときに呼ぶ。保存範囲を学習例へ足し、提案との差分を残す。
    /// 失敗しても例外を投げない（I5）。
    pub fn record_commit(&self, plan: &ExportPlan, run: &ExportRunResult) {
        self.record_commit_with_time_base(plan, run, None);
    }

    /// 保存結果に対応する映像の時間基準を、特徴抽出の成否によらず残す。
    pub fn record_commit_with_time_base(
        &self,
        plan: &ExportPlan,
        run: &ExportRunResult,
        video_tb: Option<cliptrim_core::TimeBase>,
    ) {
        if !run.completed_plan(plan) {
            // 1 件でも失敗したら「保存できた範囲」を確定できない。学習例にしない（計画書 §4.3）。
            return;
        }

        if !is_usable_key(Some(&plan.source.sha256)) {
            self.write_owned("record commit: 元動画の SHA-256 が未確定のため学習例を作りません");
            return;
        }

        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let ranges = kept_ranges_of(plan);
            if ranges.is_empty() {
                return;
            }

            let suggestion = self
                .suggestions
                .lock()
                .unwrap()
                .remove(&LearningSignalCache::key_of(&plan.source));
            // この製品で同じ録画の学習例が既にあるときの保存は
            // 「もう一度保存し直す」の経路だけなので、存在をもって訂正と定める
            // （監査 learn#8）。
            let is_resave = self.examples.try_load(&plan.source.sha256).is_some();
            let commit = build_commit(plan, &ranges, suggestion.as_ref(), is_resave);
            let eligibility = if ranges.len() >= 2 {
                LearningMetricEligibility::MultipleRanges
            } else if self.is_training_excluded(&plan.source) {
                LearningMetricEligibility::ManualExclusion
            } else {
                LearningMetricEligibility::Included
            };
            if std::panic::catch_unwind(AssertUnwindSafe(|| {
                self.record_metric(plan, &ranges, &commit, eligibility);
            }))
            .is_err()
            {
                self.write_owned("learning metrics record failed: panic");
            }

            if ranges.len() >= 2 {
                // 範囲が 2 つ以上の保存は学習例にしない（ui-spec v4 の規則）。
                // 癖の違う録画を平均して学ぶと普通の録画の提案が悪くなるため。
                // 以前 1 範囲で作った例や、修正前に残った例も学習入力から外す。
                self.examples.set_source_excluded_reason(
                    &LearningSignalCache::key_of(&plan.source),
                    Some(ExclusionReason::MultipleRanges),
                );
                if let Err(error) = self.examples.update(&plan.source.sha256, &|current| {
                    current.and_then(|c| {
                        (!c.excluded_from_training).then(|| LearningExample {
                            excluded_from_training: true,
                            ..c.clone()
                        })
                    })
                }) {
                    self.write_owned(&format!(
                        "record commit: existing example exclusion failed: {error}"
                    ));
                }
                self.write_owned(
                    "record commit: 範囲が 2 つ以上のため学習例にしません（MultipleRanges）",
                );
                // 既存の例を学習入力から外したので再学習を予約する
                //（監査 learn#7。通知なしだと除外が世代へ反映されない）。
                self.fire_retrain_listeners();
                return;
            }

            if self.is_training_excluded(&plan.source) {
                self.write_owned("record commit: 学習の記録対象外のため学習例を作りません");
                return;
            }

            let tick = video_tb.map(|tb| tb.numerator() as f64 / tb.denominator() as f64);
            self.record_example(plan, &ranges, commit, tick);
            self.write_owned(&format!(
                "record commit: plan={} ranges={} suggestion={}",
                plan.plan_id,
                ranges.len(),
                suggestion.is_some()
            ));

            // 学習の再実行は特徴量の保存と端点ずれの埋め直しが終わってから始める
            // （計画書 §5.5）。先に通知すると特徴未保存の新しい例を学習が読み飛ばし、
            // モデル更新が 1 本分遅れる。学習の失敗で保存は止めない（I5）。
            if let Some(task) = self.schedule_feature_extraction(&plan.source) {
                self.notify_retrain_when_features_ready(&plan.source, task);
            }
        }));
    }

    /// 元動画の削除直前に呼ぶ。特徴量の書き込み完了を最大 10 秒待ち、
    /// 間に合わなければ特徴なしのまま削除を続けさせる（I5: 学習は fail-open）。
    pub fn ensure_features_persisted(&self, source: &SourceIdentity) {
        if !is_usable_key(Some(&source.sha256)) {
            return;
        }
        // 記録対象外の録画には特徴を残す必要がない（削除の前に待たせない）。
        if self.is_training_excluded(source) {
            return;
        }

        let pending = {
            let pending_map = self.pending.lock().unwrap();
            pending_map.get(&source.sha256.to_lowercase()).cloned()
        };
        let pending = match pending {
            Some(task) => task,
            None => match self.schedule_feature_extraction(source) {
                Some(task) => task,
                None => return,
            },
        };

        if !matches!(
            pending.wait_timeout(FEATURE_PERSIST_TIMEOUT),
            WaitOutcome::Done(_)
        ) {
            // 10 秒で終わらなかった。学習例は残っているので、特徴なしとして削除を続ける。
            self.write_owned(&format!(
                "features missing (timeout {}s): {}…",
                FEATURE_PERSIST_TIMEOUT.as_secs(),
                short_sha(&source.sha256, 16)
            ));
        }
    }

    /// 待っている抽出処理を取り出す（テスト・診断用）。
    pub fn pending_feature_task(&self, source_sha256: &str) -> Option<PendingTask> {
        self.pending
            .lock()
            .unwrap()
            .get(&source_sha256.to_lowercase())
            .cloned()
    }

    /// その録画の学習例が学習に使える状態か。
    pub fn is_trainable(&self, source_sha256: &str) -> bool {
        match self.examples.try_load(source_sha256) {
            Some(example) => example.is_training_input() && self.features.exists(source_sha256),
            None => false,
        }
    }

    // ---- 内部 ----

    /// 既存の学習例から、一意に分かる過去分を指標へ復元する。
    /// 復元の失敗は無視する（学習は fail-open）。
    fn restore_metrics(&self) {
        let Some(metrics) = &self.metrics else {
            return;
        };
        let examples = self.examples.load_all();
        if examples.is_empty() {
            return;
        }
        let features = self.features.clone();
        let plans_directory = self.plans_directory.clone();
        let restored = metrics::restore_missing_metrics(
            metrics,
            &examples,
            |sha| {
                features.try_load(sha).map(|signals| {
                    (
                        signals.header.video_end_pts,
                        signals.header.seconds_per_tick(),
                    )
                })
            },
            |plan_id| metrics::plan_ranges_in(&plans_directory, plan_id),
        );
        if restored > 0 {
            self.write_owned(&format!(
                "learning metrics: 過去の保存から {restored} 件を復元しました"
            ));
        }
    }

    /// 保存 1 件分の指標を残す。失敗しても保存・学習例の記録は止めない（I5）。
    fn record_metric(
        &self,
        plan: &ExportPlan,
        ranges: &[LearningRange],
        commit: &LearningCommit,
        eligibility: LearningMetricEligibility,
    ) {
        let Some(metrics) = &self.metrics else {
            return;
        };
        let file_name = Path::new(&plan.source.canonical_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (video_end_pts, seconds_per_tick) = self.video_timing(&plan.source);
        let entry = metrics::metric_entry_of(
            &plan.plan_id,
            commit.committed_at,
            commit
                .suggestion
                .as_ref()
                .map(|suggestion| suggestion.ranges.clone())
                .unwrap_or_default(),
            ranges.to_vec(),
            eligibility,
            commit
                .suggestion
                .as_ref()
                .map(|suggestion| suggestion.model_id.clone()),
            metrics::MetricVideoTiming {
                video_end_pts,
                seconds_per_tick,
            },
        );
        if let Err(error) = metrics.record(
            &LearningSignalCache::key_of(&plan.source),
            &plan.source.sha256,
            &file_name,
            entry,
        ) {
            self.write_owned(&format!("learning metrics record failed: {error}"));
        }
    }

    /// 端点ずれとプリセット推定に使う映像終端・実際の time_base。
    /// 既存の特徴・完成済みの抽出・索引を使い、分からなければ time_base だけは
    /// 後方互換の 1/15360 に倒す（end が分からない過去分は推測で埋めない）。
    fn video_timing(&self, source: &SourceIdentity) -> (Option<i64>, Option<f64>) {
        if let Some(signals) = self.features.try_load(&source.sha256) {
            return (
                Some(signals.header.video_end_pts),
                Some(signals.header.seconds_per_tick()),
            );
        }
        if let Some(task) = self.signal_cache.try_get(source)
            && task.is_ready()
            && let Ok(signals) = task.wait()
        {
            return (
                Some(signals.header.video_end_pts),
                Some(signals.header.seconds_per_tick()),
            );
        }
        self.index_factory
            .as_ref()
            .and_then(|factory| factory(&source.canonical_path))
            .filter(|index| index.recording_key() == source.key_of())
            .map(|index| {
                let time_base = index.video().time_base();
                (
                    Some(index.video_end().ticks()),
                    Some(time_base.numerator() as f64 / time_base.denominator() as f64),
                )
            })
            .unwrap_or((None, None))
    }

    fn record_example(
        &self,
        plan: &ExportPlan,
        ranges: &[LearningRange],
        commit: LearningCommit,
        seconds_per_tick: Option<f64>,
    ) {
        let source = &plan.source;
        let file_name = Path::new(&source.canonical_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let directory = Path::new(&source.canonical_path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let profile_key = LearningProfile::create_key(Some(&directory), Some(&file_name));
        let ranges_owned: Vec<LearningRange> = ranges.to_vec();
        let result = self.examples.update(&source.sha256, &|current| {
            let now = DateTimeOffset::utc_now();
            match current {
                None => Some(LearningExample {
                    source_sha256: source.sha256.clone(),
                    file_name: file_name.clone(),
                    directory: directory.clone(),
                    profile_key: profile_key.clone(),
                    feature_schema_version: FEATURE_SCHEMA_VERSION,
                    seconds_per_tick,
                    kept_ranges: ranges_owned.clone(),
                    commits: vec![commit.clone()],
                    excluded_from_training: false,
                    first_recorded_at: now,
                    updated_at: now,
                }),
                Some(current) => {
                    // 監査 learn#8: 単一範囲の訂正が明確な場合（開き直しの保存で、
                    // 新しい範囲も既存の教師も 1 つ）に限り、教師は直近の確定範囲に
                    // 置き換わる。それ以外（追加保存・複数範囲）は従来どおり和集合。
                    // 履歴は各コミットの ranges に残る。
                    // 重ならない範囲の保存は訂正ではなく追加なので和集合のまま
                    // （既存の不変条件「追加保存は範囲を増やす」を保つ）。
                    let correction = commit.is_resave
                        && ranges_owned.len() == 1
                        && current.kept_ranges.len() == 1
                        && ranges_owned[0].start_pts < current.kept_ranges[0].end_pts
                        && current.kept_ranges[0].start_pts < ranges_owned[0].end_pts;
                    let merged = if correction {
                        ranges_owned.clone()
                    } else {
                        let mut merged = current.kept_ranges.clone();
                        for range in &ranges_owned {
                            merged = LearningExample::merge(&merged, *range);
                        }
                        merged
                    };
                    let mut commits = current.commits.clone();
                    commits.push(commit.clone());
                    let became_multiple = merged.len() >= 2;
                    let mut next = current.clone();
                    next.seconds_per_tick = seconds_per_tick.or(current.seconds_per_tick);
                    next.kept_ranges = merged;
                    next.commits = commits;
                    if became_multiple {
                        next.excluded_from_training = true;
                    }
                    next.updated_at = now;
                    Some(next)
                }
            }
        });
        if let Err(error) = result {
            self.write_owned(&format!("record example failed: {error}"));
        } else if let Some(saved) = self.examples.try_load(&source.sha256)
            && saved.kept_ranges.len() >= 2
        {
            self.examples
                .set_source_excluded(&LearningSignalCache::key_of(source), true);
        }
    }

    /// バックグラウンドで基礎信号を作って features へ書き、端点ずれを全コミットへ埋め直す。
    /// 同じ録画で二重に走らせない。特徴が既にあれば読み直してずれの埋め直しだけを行う
    /// （2 回目以降の保存にもずれを記録する）。
    fn schedule_feature_extraction(&self, source: &SourceIdentity) -> Option<PendingTask> {
        // 索引・ウォームアップ・保存済みの特徴のどれも無いなら何もできない。
        if self.index_factory.is_none()
            && self.signal_cache.try_get(source).is_none()
            && !self.features.exists(&source.sha256)
        {
            return None;
        }

        let sha_key = source.sha256.to_lowercase();
        let mut pending_map = self.pending.lock().unwrap();
        if let Some(existing) = pending_map.get(&sha_key) {
            return Some(existing.clone());
        }

        let source = source.clone();
        let features = self.features.clone();
        let examples = self.examples.clone();
        let signal_cache = self.signal_cache.clone();
        let index_factory = self.index_factory.clone();
        let pending_weak = Arc::downgrade(&self.pending);
        let log = self.log.clone();
        let sha_for_cleanup = sha_key.clone();
        let task: PendingTask = SharedTask::spawn(
            move || {
                // 保存済みの特徴があれば抽出をやり直さない（元動画が消えていてもずれを埋め直せる）。
                let mut signals = features.try_load(&source.sha256);

                // 開いた直後に始めた抽出があれば、それを待って使う（音声の再デコードをしない）。
                if signals.is_none()
                    && let Some(warmed) = signal_cache.try_get(&source)
                {
                    match warmed.wait() {
                        Ok(value) => signals = Some((*value).clone()),
                        Err(error) => {
                            write_log(
                                &log,
                                &format!(
                                    "learning: warm-up の結果を使えないため抽出し直します: {error}"
                                ),
                            );
                        }
                    }
                }

                if signals.is_none() {
                    let index = index_factory
                        .as_ref()
                        .and_then(|factory| factory(&source.canonical_path));
                    let Some(index) = index else {
                        write_log(
                            &log,
                            &format!(
                                "features: 索引を作れなかったため抽出しません: {}",
                                Path::new(&source.canonical_path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            ),
                        );
                        return Ok(());
                    };

                    if index.recording_key() != source.key_of() {
                        write_log(&log, "features: 録画が差し替わったため抽出しません");
                        return Ok(());
                    }
                    match signal_cache.get_or_start(&index).wait() {
                        Ok(value) => signals = Some((*value).clone()),
                        Err(error) => return Err(error),
                    }
                }

                let signals = signals.unwrap();
                if features.try_load(&source.sha256).is_none() {
                    features.save(&source.sha256, &signals).map_err(|error| {
                        TaskFailure::new(format!("features save failed: {error}"))
                    })?;
                    write_log(
                        &log,
                        &format!(
                            "features saved: {}… segments={} audio={} bytes={}",
                            short_sha(&source.sha256, 16),
                            signals.grid.count(),
                            signals.audio.len(),
                            features.get_total_bytes()
                        ),
                    );
                }

                // 通常経路では抽出タスクの完了（削除前の待機）までにずれも入るようにする。
                // 既に完了した抽出を共有する連続保存では、再学習待ち側でもう一度冪等に埋め直す。
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    refine_outcome_shifts(
                        &examples,
                        &source.sha256,
                        &signals.grid,
                        signals.header.seconds_per_tick(),
                        &log,
                    );
                }));
                Ok(())
            },
            move |_outcome| {
                if let Some(pending) = pending_weak.upgrade() {
                    pending.lock().unwrap().remove(&sha_for_cleanup);
                }
            },
        );
        pending_map.insert(sha_key, task.clone());
        Some(task)
    }

    /// 特徴量タスクの完了を待ち、特徴がディスクへあり端点ずれの埋め直しまで終えてから
    /// 既存例の除外など、特徴の新規抽出を待たずに必要な再学習を別スレッドで通知する。
    /// 学習の失敗で保存・除外を止めない（I5）。
    fn fire_retrain_listeners(&self) {
        let listeners = self.retrain_listeners.clone();
        let spawned = std::thread::Builder::new()
            .name("cliptrim-learn-retrain".to_string())
            .spawn(move || {
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    let listeners = listeners.lock().unwrap();
                    for listener in listeners.iter() {
                        let _ = std::panic::catch_unwind(AssertUnwindSafe(listener));
                    }
                }));
            });
        if let Err(error) = spawned {
            self.write_owned(&format!(
                "learning: retrain 通知を起動できませんでした: {error}"
            ));
        }
    }

    /// 再学習を要求する。同じ抽出を共有する連続した保存でも、保存ごとにここで待つため
    /// 「通知だけが先に走る」レースにならない。
    fn notify_retrain_when_features_ready(&self, source: &SourceIdentity, task: PendingTask) {
        let source = source.clone();
        let features = self.features.clone();
        let examples = self.examples.clone();
        let listeners = self.retrain_listeners.clone();
        let log = self.log.clone();
        let spawned = std::thread::Builder::new()
            .name("cliptrim-learn-retrain".to_string())
            .spawn(move || {
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    if task.wait().is_err() {
                        return;
                    }
                    let Some(signals) = features.try_load(&source.sha256) else {
                        return;
                    };
                    // ずれの埋め直しは学習の付属情報なので、失敗しても再学習自体は進める。
                    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        refine_outcome_shifts(
                            &examples,
                            &source.sha256,
                            &signals.grid,
                            signals.header.seconds_per_tick(),
                            &log,
                        );
                    }));
                    let listeners = listeners.lock().unwrap();
                    for listener in listeners.iter() {
                        let _ = std::panic::catch_unwind(AssertUnwindSafe(listener));
                    }
                }));
            });
        if let Err(error) = spawned {
            self.write_owned(&format!(
                "learning: retrain waiter を起動できませんでした: {error}"
            ));
        }
    }

    /// ログを 1 行出す。ログの失敗で記録・保存を止めない（学習は fail-open。不変条件 I5）。
    fn write_owned(&self, message: &str) {
        write_log(&self.log, message);
    }
}

fn short_sha(sha256: &str, length: usize) -> &str {
    if sha256.len() <= length {
        sha256
    } else {
        &sha256[..length]
    }
}

fn kept_ranges_of(plan: &ExportPlan) -> Vec<LearningRange> {
    plan.clips
        .iter()
        .filter(|clip| clip.video_out_pts_exclusive > clip.video_in_pts)
        .map(|clip| LearningRange::new(clip.video_in_pts, clip.video_out_pts_exclusive))
        .collect()
}

/// 提案と最終範囲を IoU ≥ 0.5 で対応付ける（計画書 §4.3）。
fn build_commit(
    plan: &ExportPlan,
    ranges: &[LearningRange],
    suggestion: Option<&PendingSuggestion>,
    is_resave: bool,
) -> LearningCommit {
    let mut outcomes = Vec::new();
    let mut matched = vec![false; ranges.len()];
    if let Some(suggestion) = suggestion {
        for proposed in &suggestion.ranges {
            let target = LearningRange::new(proposed.start_pts, proposed.end_pts);
            let mut best = -1i32;
            let mut best_iou = 0.0f64;
            for (i, range) in ranges.iter().enumerate() {
                if matched[i] {
                    continue;
                }
                let iou = LearningRange::iou(&target, range);
                if iou > best_iou {
                    best_iou = iou;
                    best = i as i32;
                }
            }

            if best < 0 || best_iou < MATCH_IOU {
                outcomes.push(LearningOutcome {
                    suggestion_id: proposed.suggestion_id,
                    result: LearningOutcomeResult::Rejected,
                    start_shift_segments: 0,
                    end_shift_segments: 0,
                });
                continue;
            }

            matched[best as usize] = true;
            let chosen = ranges[best as usize];
            let exact = chosen.start_pts == target.start_pts && chosen.end_pts == target.end_pts;
            outcomes.push(LearningOutcome {
                suggestion_id: proposed.suggestion_id,
                result: if exact {
                    LearningOutcomeResult::Accepted
                } else {
                    LearningOutcomeResult::Edited
                },
                start_shift_segments: 0,
                end_shift_segments: 0,
            });
        }
    }

    let manual_added = matched.iter().filter(|m| !**m).count() as i32;
    LearningCommit {
        plan_id: plan.plan_id.clone(),
        committed_at: DateTimeOffset::utc_now(),
        suggestion: suggestion.map(|s| LearningSuggestion {
            model_id: s.model_id.clone(),
            level: s.level.clone(),
            ranges: s
                .ranges
                .iter()
                .map(|r| LearningRange::new(r.start_pts, r.end_pts))
                .collect(),
        }),
        outcomes,
        manual_added,
        // ずれはこの保存時点の範囲で固定する（監査 learn#8）。和集合へ寄せない。
        ranges: ranges.to_vec(),
        is_resave,
    }
}

/// セグメント境界が分かったので、記録済みの保存のずれ（セグメント数）を埋め直す。
/// 保存時点では境界集合が無いことがあるため、後から追記する（ラベルは既に残っている）。
fn refine_outcome_shifts(
    examples: &LearningExampleStore,
    source_sha256: &str,
    grid: &cliptrim_core::learning::SegmentGrid,
    seconds_per_tick: f64,
    log: &Log,
) {
    let result = examples.update(source_sha256, &|current| {
        let current = current?;
        if current.commits.is_empty() {
            return None;
        }

        let mut changed = false;
        let mut commits = Vec::with_capacity(current.commits.len());
        for commit in &current.commits {
            let Some(suggestion) = &commit.suggestion else {
                commits.push(commit.clone());
                continue;
            };
            if commit.outcomes.is_empty() {
                commits.push(commit.clone());
                continue;
            }

            // 保存された範囲（kept_ranges）のうち、提案に対応したものの端点のずれを数える。
            // suggestion.ranges と outcomes は build_commit で同じ順に並ぶので、
            // 各 outcome には「自分の提案 range」を使う。
            let mut outcomes = Vec::with_capacity(commit.outcomes.len());
            for (i, outcome) in commit.outcomes.iter().enumerate() {
                if outcome.result == LearningOutcomeResult::Rejected || i >= suggestion.ranges.len()
                {
                    outcomes.push(outcome.clone());
                    continue;
                }

                let proposed_range = suggestion.ranges[i];
                let proposed_start = grid.point_index(proposed_range.start_pts);
                let proposed_end = grid.point_index(proposed_range.end_pts);
                if proposed_start < 0 || proposed_end < 0 {
                    outcomes.push(outcome.clone());
                    continue;
                }

                // ずれはその保存時点の範囲で固定する（監査 learn#8）。
                // 後からの短縮・拡張で過去の提案にずれが付いたり消えたりしない。
                // 範囲を持たない旧形式の記録は和集合で復元する（復元可能な分だけ使う）。
                let final_ranges: &[LearningRange] = if commit.ranges.is_empty() {
                    &current.kept_ranges
                } else {
                    &commit.ranges
                };
                let final_range = final_ranges
                    .iter()
                    .map(|range| (range, LearningRange::iou(range, &proposed_range)))
                    .filter(|(_, iou)| *iou >= MATCH_IOU)
                    .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|(range, _)| *range);
                let Some(final_range) = final_range else {
                    outcomes.push(outcome.clone());
                    continue;
                };

                let final_start = grid.point_index(final_range.start_pts);
                let final_end = grid.point_index(final_range.end_pts);
                let mut refined = outcome.clone();
                refined.start_shift_segments = if final_start >= 0 {
                    (final_start - proposed_start) as i32
                } else {
                    0
                };
                refined.end_shift_segments = if final_end >= 0 {
                    (final_end - proposed_end) as i32
                } else {
                    0
                };
                if refined.start_shift_segments != outcome.start_shift_segments
                    || refined.end_shift_segments != outcome.end_shift_segments
                {
                    changed = true;
                }
                outcomes.push(refined);
            }

            let mut next_commit = commit.clone();
            next_commit.outcomes = outcomes;
            commits.push(next_commit);
        }

        let fill_tick = current.seconds_per_tick.is_none()
            && seconds_per_tick.is_finite()
            && seconds_per_tick > 0.0;
        if !changed && !fill_tick {
            return None;
        }
        let mut next = current.clone();
        if fill_tick {
            next.seconds_per_tick = Some(seconds_per_tick);
        }
        next.commits = commits;
        Some(next)
    });
    if let Err(error) = result {
        write_log(
            log,
            &format!("learning: refine outcome shifts failed: {error}"),
        );
    }
}
