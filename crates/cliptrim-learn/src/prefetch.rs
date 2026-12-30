//! 未処理の録画の索引・基礎信号・提案を、1 本ずつ直列に先回り計算する係
//! （C# `PrefetchCoordinator`。docs/auto-cut-learning-plan.md §10 M5・自動化レベル 3「連続確認」）。
//!
//! - 編集中の録画（アクティブ）は対象から外し、先回りは常に「次に開くかもしれない録画」だけを
//!   1 本ずつ処理する。対象がアクティブになった・レベルが下がったときは、その本の計算を取りやめる。
//! - 失敗しても開く・編集・保存を止めない（不変条件 I5）。先回りで作った索引は `try_take`
//!   で 1 回だけ引き渡し、開いた録画では索引を作り直さない。
//! - 先回りするのはアクティブな録画の次から `MAXIMUM_PREFETCH_TARGETS` 本まで。
//!   結果は `MAXIMUM_CACHED_RESULTS` 件までキャッシュし、古いものから追い出す。

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cliptrim_core::abstractions::RecordingListItem;
use cliptrim_core::index::PacketIndex;
use cliptrim_core::learning::{AutomationLevel, SuggestionSet};

use crate::shared_task::TaskFailure;
use crate::suggestion::{LearningSuggestionService, SuggestionOutcome};

/// 先回りする対象の上限（アクティブな録画の次からこの本数だけ）。
pub const MAXIMUM_PREFETCH_TARGETS: usize = 5;

/// 結果キャッシュの上限。古いものから追い出す。
pub const MAXIMUM_CACHED_RESULTS: usize = 6;

/// 先回り計算の結果。開いたときに索引と提案をそのまま使う。
#[derive(Debug, Clone)]
pub struct PrefetchResult {
    /// 対象の録画。
    pub path: String,
    /// 作れた索引（失敗・未対応なら None）。
    pub index: Option<PacketIndex>,
    /// 計算済みの提案（提案が無い・失敗・レベル未満なら None）。
    pub suggestion: Option<SuggestionSet>,
    /// この動画が無劣化保存に未対応だと分かった理由（開いたとき作り直さず、そのまま伝える）。
    pub blocking_detail: Option<String>,
    /// 索引が作れなかった理由（開いたときに作り直す可能性を残すため、表示はしない）。
    pub failure: Option<String>,
}

/// 索引の結果（対応可否込みの口。`IValidatedPacketIndexer` 相当）。
pub enum PrefetchIndexOutcome {
    /// 索引が作れた。
    Index(PacketIndex),
    /// 無劣化保存に未対応（人に見せる理由）。
    Blocked(String),
}

/// 索引を作る本体。第 2 引数は中断判定（この本が対象から外れたら真になる）。
pub type PrefetchIndexer =
    Arc<dyn Fn(&str, &dyn Fn() -> bool) -> Result<PrefetchIndexOutcome, TaskFailure> + Send + Sync>;

/// 完了通知の投げ先（C# `IUiDispatcher.Post`）。クロージャを UI スレッドへ投げる。
pub type UiDispatcher = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// `on_item_ready` の購読者。
type ItemReadyListener = Box<dyn Fn(&PrefetchResult) + Send + Sync>;

struct State {
    /// 結果キャッシュ（キーはパスの小文字正規化）。
    results: HashMap<String, PrefetchResult>,
    /// キャッシュの新旧（先頭が最も古い）。`results` と対になる。
    recency: Vec<String>,
    /// 計算済みの録画（追い出し済みを含む）。重複して先回りしないための記録。
    completed: HashSet<String>,
    paths: VecDeque<String>,
    in_flight: Option<String>,
    in_flight_cancel: Option<Arc<AtomicBool>>,
    worker_running: bool,
    level: AutomationLevel,
    disposed: bool,
}

pub struct PrefetchCoordinator {
    indexer: PrefetchIndexer,
    suggestion: Option<Arc<LearningSuggestionService>>,
    ui: UiDispatcher,
    state: Arc<Mutex<State>>,
    lifetime_cancel: Arc<AtomicBool>,
    item_ready: Arc<Mutex<Vec<ItemReadyListener>>>,
}

/// パスの比較キー（C# `StringComparer.OrdinalIgnoreCase` 相当。実ファイルが存在する場合は
/// サイズと更新時刻も組み込んで同名差し替えによるキャッシュ汚染を防ぐ）。
fn path_key(path: &str) -> String {
    let normalized = path.to_lowercase().replace('/', "\\");
    if let Ok(meta) = std::fs::metadata(path) {
        let len = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{normalized}|{len}|{mtime}")
    } else {
        normalized
    }
}

impl PrefetchCoordinator {
    pub fn new(
        indexer: PrefetchIndexer,
        suggestion: Option<Arc<LearningSuggestionService>>,
        ui: UiDispatcher,
    ) -> Arc<Self> {
        Arc::new(Self {
            indexer,
            suggestion,
            ui,
            state: Arc::new(Mutex::new(State {
                results: HashMap::new(),
                recency: Vec::new(),
                completed: HashSet::new(),
                paths: VecDeque::new(),
                in_flight: None,
                in_flight_cancel: None,
                worker_running: false,
                level: AutomationLevel::Collecting,
                disposed: false,
            })),
            lifetime_cancel: Arc::new(AtomicBool::new(false)),
            item_ready: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// 1 本の先回りが終わったときの購読者（UI スレッドへ Post して投げる。録画キューの更新用）。
    pub fn on_item_ready(&self, listener: Box<dyn Fn(&PrefetchResult) + Send + Sync>) {
        self.item_ready.lock().unwrap().push(listener);
    }

    /// 対象が変わったか。録画一覧・開いている録画・自動化レベルの変化で呼ぶ。
    pub fn update(
        self: &Arc<Self>,
        recordings: &[RecordingListItem],
        active_path: Option<&str>,
        level: AutomationLevel,
    ) {
        let mut stale: Option<Arc<AtomicBool>> = None;
        let spawned = {
            let mut state = self.state.lock().unwrap();
            if state.disposed {
                return;
            }
            state.level = level;
            state.paths.clear();

            if level >= AutomationLevel::Queue {
                // アクティブな録画の次から順に、上限本数だけ先回りする。
                for item in order_for_prefetch(recordings, active_path) {
                    if state.paths.len() >= MAXIMUM_PREFETCH_TARGETS {
                        break;
                    }
                    if item.is_writing {
                        continue;
                    }
                    let key = path_key(&item.path);
                    if state.completed.contains(&key) {
                        continue;
                    }
                    if state.in_flight.as_deref() == Some(key.as_str()) {
                        continue;
                    }
                    state.paths.push_back(item.path.clone());
                }
            }

            // 実行中の先回りがアクティブになった・レベルが下がったなら、その本だけ取りやめる。
            if let (Some(in_flight), Some(cancel)) = (&state.in_flight, &state.in_flight_cancel)
                && (level < AutomationLevel::Queue
                    || active_path.is_some_and(|p| path_key(p) == *in_flight))
            {
                stale = Some(cancel.clone());
            }

            self.ensure_worker_locked(&mut state)
        };

        if let Some(stale) = stale {
            stale.store(true, Ordering::Release);
        }
        if spawned {
            self.spawn_worker();
        }
    }

    /// 先回りの結果を取り出す（録画を開いたとき 1 回だけ。取り出した結果は捨てる）。
    pub fn try_take(&self, path: &str) -> Option<PrefetchResult> {
        let key = path_key(path);
        let mut state = self.state.lock().unwrap();
        let result = state.results.remove(&key)?;
        state.recency.retain(|k| *k != key);
        Some(result)
    }

    /// 先回りの結果を覗く（キュー表示用。取り出さない）。
    pub fn try_peek(&self, path: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .results
            .contains_key(&path_key(path))
    }

    /// その録画の先回りが進行中か。
    pub fn is_in_flight(&self, path: &str) -> bool {
        self.state.lock().unwrap().in_flight.as_deref() == Some(path_key(path).as_str())
    }

    /// その録画の先回りを消す（元動画の削除など）。
    pub fn forget(&self, path: &str) {
        let key = path_key(path);
        let mut state = self.state.lock().unwrap();
        state.results.remove(&key);
        state.recency.retain(|k| *k != key);
        state.completed.remove(&key);
    }

    /// キャッシュ中の結果件数（ヘッドレス検証用）。
    pub fn cached_result_count(&self) -> usize {
        self.state.lock().unwrap().results.len()
    }

    /// 投入待ち・実行中を含む未処理件数（ヘッドレス検証用）。
    pub fn pending_count(&self) -> usize {
        let state = self.state.lock().unwrap();
        state.paths.len() + usize::from(state.in_flight.is_some())
    }

    /// 実行中の計算を取りやめ、キューを畳む（C# `Dispose`）。
    pub fn shutdown(&self) {
        let in_flight_cancel = {
            let mut state = self.state.lock().unwrap();
            if state.disposed {
                return;
            }
            state.disposed = true;
            state.paths.clear();
            state.results.clear();
            state.recency.clear();
            state.completed.clear();
            state.in_flight_cancel.take()
        };
        if let Some(cancel) = in_flight_cancel {
            cancel.store(true, Ordering::Release);
        }
        self.lifetime_cancel.store(true, Ordering::Release);
    }

    /// _gate 保有中に呼ぶ。ワーカーが動いていなければ起動する。
    /// 戻り値は「起動が必要か」。実際の spawn はロックを外してから行う。
    fn ensure_worker_locked(&self, state: &mut State) -> bool {
        if state.disposed || state.worker_running {
            return false;
        }
        state.worker_running = true;
        true
    }

    fn spawn_worker(self: &Arc<Self>) {
        let this = self.clone();
        std::thread::spawn(move || this.work_loop());
    }

    fn work_loop(self: &Arc<Self>) {
        loop {
            let (path, item_cancel) = {
                let mut state = self.state.lock().unwrap();
                if state.disposed || state.level < AutomationLevel::Queue || state.paths.is_empty()
                {
                    // 終了判定とフラグの解除を同じロックで行う（終了直前の Update を取りこぼさない）。
                    state.worker_running = false;
                    return;
                }
                let path = state.paths.pop_front().unwrap();
                let cancel = Arc::new(AtomicBool::new(false));
                state.in_flight = Some(path_key(&path));
                state.in_flight_cancel = Some(cancel.clone());
                (path, cancel)
            };

            let result = self.build_result(&path, &item_cancel);
            self.store_result(&path, result.clone());
            self.publish(result);

            {
                let mut state = self.state.lock().unwrap();
                state.in_flight = None;
                state.in_flight_cancel = None;
            }
        }
    }

    fn build_result(&self, path: &str, item_cancel: &Arc<AtomicBool>) -> PrefetchResult {
        let lifetime = self.lifetime_cancel.clone();
        let item = item_cancel.clone();
        let cancelled = move || lifetime.load(Ordering::Acquire) || item.load(Ordering::Acquire);

        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let index = match (self.indexer)(path, &cancelled) {
                Ok(PrefetchIndexOutcome::Index(index)) => index,
                Ok(PrefetchIndexOutcome::Blocked(detail)) => {
                    return PrefetchResult {
                        path: path.to_string(),
                        index: None,
                        suggestion: None,
                        blocking_detail: Some(detail),
                        failure: None,
                    };
                }
                Err(error) => {
                    return PrefetchResult {
                        path: path.to_string(),
                        index: None,
                        suggestion: None,
                        blocking_detail: None,
                        failure: Some(error.message),
                    };
                }
            };

            if cancelled() {
                return PrefetchResult {
                    path: path.to_string(),
                    index: None,
                    suggestion: None,
                    blocking_detail: None,
                    failure: None,
                };
            }

            // 基礎信号の抽出も先回りで始める（保存・削除に間に合わせる。LearningRecorder と共有）。
            if let Some(service) = &self.suggestion {
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| service.warm_up(&index)));
            }

            let mut suggestion = None;
            if let Some(service) = &self.suggestion {
                match service.suggest_blocking(&index, &cancelled) {
                    SuggestionOutcome::Done(set) => suggestion = set.map(|s| *s),
                    SuggestionOutcome::Cancelled => {
                        return PrefetchResult {
                            path: path.to_string(),
                            index: None,
                            suggestion: None,
                            blocking_detail: None,
                            failure: None,
                        };
                    }
                }
            }

            PrefetchResult {
                path: path.to_string(),
                index: Some(index),
                suggestion,
                blocking_detail: None,
                failure: None,
            }
        }));

        outcome.unwrap_or_else(|_| PrefetchResult {
            path: path.to_string(),
            index: None,
            suggestion: None,
            blocking_detail: None,
            failure: Some("panic".to_string()),
        })
    }

    fn store_result(&self, path: &str, result: PrefetchResult) {
        let mut state = self.state.lock().unwrap();
        if result.index.is_none() && result.blocking_detail.is_none() && result.failure.is_none() {
            return;
        }
        let key = path_key(path);
        state.results.insert(key.clone(), result);
        state.completed.insert(key.clone());
        state.recency.retain(|k| *k != key);
        state.recency.push(key);
        while state.recency.len() > MAXIMUM_CACHED_RESULTS {
            let oldest = state.recency.remove(0);
            state.results.remove(&oldest);
        }
    }

    fn publish(&self, result: PrefetchResult) {
        // C# はイベントを UI ディスパッチャーへ Post する。購読者の列挙は
        // ディスパッチされた先で行う（ワーカースレッドで呼ばない）。
        let result = Arc::new(result);
        let ready = self.item_ready.clone();
        (self.ui)(Box::new(move || {
            for listener in ready.lock().unwrap().iter() {
                listener(&result);
            }
        }));
    }
}

/// アクティブな録画の次から順に列挙する（末尾まで行ったら先頭へ折り返す）。
fn order_for_prefetch<'a>(
    recordings: &'a [RecordingListItem],
    active_path: Option<&'a str>,
) -> impl Iterator<Item = &'a RecordingListItem> {
    let start = active_path
        .and_then(|active| {
            recordings
                .iter()
                .position(|r| path_key(&r.path) == path_key(active))
                .map(|i| i + 1)
        })
        .unwrap_or(0);
    let active_key = active_path.map(path_key);
    (0..recordings.len()).filter_map(move |n| {
        let item = &recordings[(start + n) % recordings.len()];
        if Some(path_key(&item.path)) == active_key {
            None
        } else {
            Some(item)
        }
    })
}
