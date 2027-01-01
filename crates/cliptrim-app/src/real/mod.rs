//! 本物の Backend（U2）。media / storage / learn / pipeline の既存部品を組み立てるだけで、
//! 計算そのもの（索引・保存計画・保存・検証・強検証・削除ゲート・学習）は書き直さない。
//!
//! # スレッド
//!
//! `Backend` の口はすべてブロックしない（`start_*` は JobId を即返す）。時間のかかる処理は
//! 専用スレッドで動かし、結果は共有の状態（[`State`]）に置いて [`BackendEvent`] を積む。
//! 通知を積むたびに画面の起こし口（`set_waker`）を呼び、画面はそれで起きて `drain_events` で
//! 受け取る（待機中は見回らない）。
//!
//! - 開いた録画: 索引（ネイティブ → だめなら ffprobe）・帯のサムネイル（キーフレームだけを
//!   1 回の ffmpeg で）・吹き出しのサムネイル（ホバー位置の近傍だけ）・波形（symphonia）・提案（学習）
//! - 裏の作業: フォルダーの変更通知（書き込み中だけ短い再確認。保険の再走査は低頻度）・
//!   一覧の長さ（probe）・行のサムネイル・次の録画の提案の先回り（`PrefetchCoordinator` の考え方。上限 3 本）
//! - 保存: 1 本ずつ（SHA-256 → 計画 → ffmpeg `-c copy` → 標準検証 → receipt）。成功したら
//!   学習に記録（範囲 1 つのときだけ。fail-open）し、強検証の列に積む
//! - 強検証: 1 本ずつ（`ReceiptVerificationService`。receipt を Strong に引き上げてから Ready）
//! - 削除: `ExportServices::remove_source`（receipt・出力・元の実体を照合し直す。fail-closed）
//!
//! # データ
//!
//! `%LOCALAPPDATA%\ClipTrim`（`CLIPTRIM_DATA_DIR` で差し替え）。C# 版のセッション・receipt・
//! 学習データをそのまま読む。画面専用の控え（保存済みの印・計画・盛り上がり）は `app\`。

mod attention;
mod ledger;
mod media;
mod preanalysis;
mod recycle;
mod save;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use cliptrim_core::{
    EligibilityResult, MediaTime, PacketIndex, SourceIdentity, TimeBase, Timestamp,
};
use cliptrim_learn::recorder::{IndexFactory, LearningRecorder};
use cliptrim_learn::shared_task::TaskFailure;
use cliptrim_learn::signal_cache::LearningSignalCache;
use cliptrim_learn::suggestion::{
    AutomationLevelSettings, AutomationLevelSettingsSource, LearningSuggestionService,
};
use cliptrim_learn::trainer::LearningTrainer;
use cliptrim_media::CancelToken;
use cliptrim_media::analysis::BaseSignalExtractor;
use cliptrim_media::imaging::FfmpegThumbnailService;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_pipeline::ExportServices;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::settings::AppSettingsStore;

use crate::backend::*;
pub use attention::{Candidate, find as find_attention};
use ledger::Ledger;

/// 一覧の 1 件（フォルダーを読んだ結果）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Listed {
    pub path: PathBuf,
    pub file_name: String,
    pub size: i64,
    pub last_write: Timestamp,
    pub is_writing: bool,
}

/// 開く前に分かる軽い情報（probe）。
#[derive(Debug, Clone)]
pub(crate) struct Probed {
    pub identity: SourceIdentity,
    pub time_base: TimeBase,
    pub duration_ticks: i64,
    pub video: VideoSummary,
    pub audio_track_count: usize,
    pub eligibility: EligibilityResult,
}

impl Probed {
    pub fn duration(&self) -> MediaTime {
        MediaTime::new(self.duration_ticks, self.time_base)
    }
}

/// 録画 1 本の素材のキャッシュ（大きさ・更新時刻が変わったら捨てる）。
#[derive(Default)]
pub(crate) struct MediaEntry {
    pub key: (i64, i64),
    pub probe: Option<Probed>,
    pub probe_failed: bool,
    pub index: Option<Arc<PacketIndex>>,
    /// 索引から分かった保存可否（probe の判定に索引の事実を足したもの）。
    pub index_eligibility: Option<EligibilityResult>,
    pub index_failed: Option<String>,
    pub index_running: bool,
    pub strip: Vec<TimelineThumbnail>,
    pub strip_running: bool,
    /// 帯の作成が終わった（空で終わったときも立つ・取り直さない）。
    pub strip_done: bool,
    /// 帯の作成に失敗した（索引が無いなど）。可視のたびに再試行しない。
    pub strip_failed: bool,
    /// 吹き出しのサムネイル（安全境界の映像 tick → 画像）。
    pub hover: BTreeMap<i64, ThumbnailImage>,
    /// 近傍の吹き出しを裏で作っているときの中心（安全境界の映像 tick）。
    pub hover_center: Option<i64>,
    /// いまホバーしている・最後に要求された位置（安全境界の映像 tick）。
    pub hover_focus: Option<i64>,
    pub hover_running: bool,
    pub row_thumb: Option<ThumbnailImage>,
    pub row_thumb_tried: bool,
    /// 退避済みの行の絵を取り直している最中。
    pub row_thumb_running: bool,
    /// 退避済みの再取得を最後に試した時刻（失敗しても可視のたびに走らないように）。
    pub row_thumb_refetched_at: Option<std::time::Instant>,
    pub wave: Option<WaveformData>,
    pub wave_running: bool,
    pub suggestion: Option<SuggestionView>,
    /// 提案の計算が終わった（無しで終わったときも true）。
    pub sug_done: bool,
    pub sug_running: bool,
}

pub(crate) struct JobEntry {
    pub status: JobStatus,
    pub cancel: Option<CancelToken>,
}

/// 強検証の状態（録画ごと）。`Ready` の根拠となった計画と照合世代を控え、
/// 削除 worker が同じ対象だけを消せるようにする。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VerifyEntry {
    pub state: VerificationState,
    pub plan_id: Option<String>,
    pub generation: Option<u64>,
}

#[derive(Default)]
pub(crate) struct State {
    pub dir: Option<PathBuf>,
    pub listing: Vec<Listed>,
    /// 一覧を読んだときのフォルダーの軽い指紋。
    pub listing_sig: u64,
    /// 直近の一覧の読み取りに失敗した（監査 ux#7。本当に空なときと区別する）。
    pub listing_error: bool,
    pub media: HashMap<PathBuf, MediaEntry>,
    pub current: Option<PathBuf>,
    pub skipped: HashMap<PathBuf, (i64, i64)>,
    /// この起動の間にごみ箱へ移した録画（元に戻すため）。
    pub trashed: HashMap<PathBuf, recycle::Trashed>,
    pub failed: HashMap<PathBuf, (i64, i64)>,
    pub exporting: HashMap<PathBuf, ExportState>,
    pub removing: HashSet<PathBuf>,
    /// 保存中に同名の別録画が見つかっても、一覧で保存中と表示しない。
    pub export_keys: HashMap<PathBuf, (i64, i64)>,
    pub verify: HashMap<PathBuf, VerifyEntry>,
    pub jobs: HashMap<u64, JobEntry>,
    /// 直前の保存で分かった保存先の問題（空き不足など）。保存先を変えるか保存できたら消す。
    pub output_problem: Option<String>,
    /// 保存した直後の実行結果（強検証・削除に使う。再起動後は控えから組み立てる）。
    pub runs: HashMap<PathBuf, cliptrim_core::ExportRunResult>,
    /// 提案の先回りを済ませた・試みた録画。
    pub prefetched: HashSet<(PathBuf, i64, i64)>,
    /// 画像キャッシュを最後に使った順（古い → 新しい）。現行と直近以外はバイト上限で退避する。
    pub image_recent: VecDeque<PathBuf>,
    /// パケット索引を最後に使った順（古い → 新しい）。現行と直近以外は推定バイト上限で退避する。
    pub index_recent: VecDeque<PathBuf>,
}

/// 学習（無ければ提案なし・記録なしで動く。fail-open）。
pub(crate) struct Learning {
    pub examples: Arc<LearningExampleStore>,
    pub service: Arc<LearningSuggestionService>,
    pub recorder: Arc<LearningRecorder>,
    pub trainer: Arc<LearningTrainer>,
}

/// `AppSettingsStore` を設定と自動化レベルで 1 つだけ共有する
/// （`cliptrim_learn::settings::AppSettingsAutomationLevels` はストアを所有するので、
/// 2 つ作ると互いの保存で上書きし合う）。読むだけの口。
struct SharedLevels(Arc<AppSettingsStore>);

impl AutomationLevelSettingsSource for SharedLevels {
    fn current(&self) -> AutomationLevelSettings {
        use cliptrim_core::learning::AutomationLevel;
        AutomationLevelSettings {
            cap: match self.0.automation_level_cap() {
                1 => AutomationLevel::Suggest,
                2 => AutomationLevel::Draft,
                3 => AutomationLevel::Queue,
                _ => AutomationLevel::Collecting,
            },
            thresholds: cliptrim_learn::convert::to_core_thresholds(self.0.automation_thresholds()),
        }
    }
}

/// 学習情報の集計キャッシュの状態。
#[derive(Default)]
pub(crate) struct LearningInfoState {
    /// 直近の集計。古くても返す（画面が空にならないように）。
    pub snapshot: Option<crate::backend::LearningInfo>,
    /// 集計を裏で走らせている。
    pub computing: bool,
    /// 集計後に学習データが変わった（再集計が要る）。
    pub dirty: bool,
}

pub(crate) struct Shared {
    pub paths: ClipTrimPaths,
    pub settings: Arc<AppSettingsStore>,
    pub locator: Arc<MediaToolLocator>,
    pub services: Option<ExportServices>,
    pub thumbs: FfmpegThumbnailService,
    pub learning: std::sync::OnceLock<Learning>,
    /// 学習情報（画面表示・提案の典型秒数）の集計キャッシュ。
    /// 全件読みは裏スレッドで世代ごとに 1 回だけ行い、UI スレッドでは待たない。
    pub learning_info: Mutex<LearningInfoState>,
    pub ledger: Ledger,
    /// 索引の実装作り。試験では待たせて回数と世代を見る。
    pub index_builder: media::IndexBuilder,
    /// フォルダー監視スレッドを止めたり張り替えたりする合図。
    pub watch_control: Arc<media::WatchControl>,
    pub st: Mutex<State>,
    events: Mutex<VecDeque<BackendEvent>>,
    /// 通知を積んだら呼ぶ画面の起こし口。
    waker: Mutex<Option<Waker>>,
    next_job: AtomicU64,
    pub shutdown: AtomicBool,
    /// 裏の作業を起こす（フォルダーが変わった・一覧が変わった）。
    pub wake: (Mutex<bool>, Condvar),
    /// 強検証の列（1 本ずつ）。
    pub verify_queue: (Mutex<VecDeque<save::VerificationTarget>>, Condvar),
    /// 実行中の強検証（ごみ箱移動・再保存時に中止して元動画ハンドルを解放する）。
    pub active_verify: Mutex<Option<save::ActiveVerify>>,
    /// 保存を 1 本ずつ直列化するゲート（空き容量判定と診断値の競合を防ぐ）。
    pub export_gate: Mutex<()>,
    /// 保存済みクリップのハイライト事前解析（任意機能）。
    pub preanalysis: preanalysis::HighlightPreanalysis,
    settings_dirty: AtomicBool,
    settings_gen: AtomicU64,
    settings_saved: AtomicU64,
    /// 提案のモデル世代。再学習・レベル変更のたびに進め、古い計算結果を捨てる。
    pub suggestion_epoch: AtomicU64,
}

impl Shared {
    pub fn emit(&self, e: BackendEvent) {
        self.events.lock().unwrap().push_back(e);
        let waker = self.waker.lock().unwrap().clone();
        if let Some(w) = waker {
            w();
        }
    }

    pub fn new_job(&self, cancel: Option<CancelToken>) -> JobId {
        let id = self.next_job.fetch_add(1, Ordering::SeqCst) + 1;
        self.st.lock().unwrap().jobs.insert(
            id,
            JobEntry {
                status: JobStatus::Queued,
                cancel,
            },
        );
        self.emit(BackendEvent::JobChanged { job: JobId(id) });
        JobId(id)
    }

    /// 既に終わったジョブ（結果は既にある）。
    pub fn done_job(&self) -> JobId {
        let job = self.new_job(None);
        self.set_job(job, JobStatus::Completed);
        job
    }

    pub fn set_job(&self, job: JobId, status: JobStatus) {
        if let Some(j) = self.st.lock().unwrap().jobs.get_mut(&job.0) {
            if matches!(j.status, JobStatus::Cancelled) {
                return;
            }
            j.status = status;
        }
        self.emit(BackendEvent::JobChanged { job });
    }

    pub fn wake_worker(&self) {
        let (lock, cv) = &self.wake;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    /// 一覧の 1 件（パスで）。
    pub fn listed(&self, path: &Path) -> Option<Listed> {
        self.st
            .lock()
            .unwrap()
            .listing
            .iter()
            .find(|l| l.path == path)
            .cloned()
    }

    /// その録画のキャッシュ（大きさ・更新時刻が変わっていたら作り直す）を触る。
    /// ファイル I/O はロックの外で行い、遅いドライブでも画面スレッドを塞がない。
    pub fn with_media<R>(&self, path: &Path, f: impl FnOnce(&mut MediaEntry) -> R) -> R {
        let key = file_key(path);
        let mut st = self.st.lock().unwrap();
        let entry = st.media.entry(path.to_path_buf()).or_default();
        if entry.key != key {
            *entry = MediaEntry {
                key,
                ..MediaEntry::default()
            };
        }
        f(entry)
    }

    /// 指定した実体キーの世代がまだ生きているときだけキャッシュを触る。
    /// 走り終わった古いジョブが、差し替え後の世代へ結果を書かないための口。
    pub fn with_media_if_key<R>(
        &self,
        path: &Path,
        key: (i64, i64),
        f: impl FnOnce(&mut MediaEntry) -> R,
    ) -> Option<R> {
        if file_key(path) != key {
            return None;
        }
        let mut st = self.st.lock().unwrap();
        let entry = st.media.get_mut(path)?;
        if entry.key != key {
            return None;
        }
        Some(f(entry))
    }

    pub fn index_of(&self, path: &Path) -> Option<Arc<PacketIndex>> {
        self.with_media(path, |m| m.index.clone())
    }

    fn mark_settings_dirty(self: &Arc<Self>) {
        // 音量のスライダーは 1 秒に何十回も来る。まとめて 300ms 後に 1 回だけ書く。
        // 世代番号で管理し、書き込み完了後にだけ保存済み印を更新する（終了直前の変更を失わない）。
        self.settings_gen.fetch_add(1, Ordering::SeqCst);
        if self.settings_dirty.swap(true, Ordering::SeqCst) {
            return;
        }
        let s = self.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let target_gen = s.settings_gen.load(Ordering::SeqCst);
                s.settings.save();
                s.settings_saved.store(target_gen, Ordering::SeqCst);
                if s.settings_gen.load(Ordering::SeqCst) == target_gen {
                    s.settings_dirty.store(false, Ordering::SeqCst);
                    // 印を落とした直前に新しい変更が入った場合だけもう一度回す。
                    if s.settings_gen.load(Ordering::SeqCst) != target_gen
                        && !s.settings_dirty.swap(true, Ordering::SeqCst)
                    {
                        continue;
                    }
                    break;
                }
            }
        });
    }
}

/// ファイルの大きさと更新時刻（キャッシュと控えの照合に使う。不変条件 4 の実体キーと同じ材料）。
pub(crate) fn file_key(path: &Path) -> (i64, i64) {
    match std::fs::metadata(path) {
        Ok(m) => (
            m.len() as i64,
            m.modified()
                .map(|t| Timestamp::from_system_time(t).utc_ticks())
                .unwrap_or(0),
        ),
        Err(_) => (-1, -1),
    }
}

/// 本物の Backend。
pub struct RealBackend {
    s: Arc<Shared>,
}

/// 起動時の組み立ての結果（ログ・確認用）。
#[derive(Debug, Clone)]
pub struct RealBackendInfo {
    pub data_dir: PathBuf,
    pub learning: bool,
    pub ffmpeg: Option<String>,
}

impl RealBackend {
    /// `%LOCALAPPDATA%\ClipTrim`（`CLIPTRIM_DATA_DIR`）で組み立てる。
    pub fn open_default() -> Self {
        Self::open(ClipTrimPaths::new())
    }

    pub fn open(paths: ClipTrimPaths) -> Self {
        let _ = paths.ensure_directories();
        recycle::recover_interrupted(&paths.base_directory().join("app").join("recycle-pending"));
        let settings = Arc::new(AppSettingsStore::new(paths.clone()));
        let locator = Arc::new(MediaToolLocator::create_default());
        let services = ExportServices::with_parts(
            paths.clone(),
            locator.clone(),
            Arc::new(cliptrim_media::export::OutputVerifier::new(
                MediaToolLocator::create_default(),
            )),
            Some(&paths.cache_directory().join("temp").to_string_lossy()),
        )
        .map_err(|e| eprintln!("保存の組み立てに失敗しました: {e}"))
        .ok();
        let thumbs = FfmpegThumbnailService::with(
            Some(locator.clone()),
            Some(paths.cache_directory().join("thumb")),
            None,
        );
        let ledger = Ledger::open(&paths);
        let shared = Arc::new(Shared {
            learning: std::sync::OnceLock::new(),
            learning_info: Mutex::new(LearningInfoState::default()),
            paths: paths.clone(),
            settings: settings.clone(),
            locator,
            services,
            thumbs,
            ledger,
            index_builder: media::default_index_builder(),
            watch_control: Arc::new(media::WatchControl::new()),
            st: Mutex::new(State::default()),
            events: Mutex::new(VecDeque::new()),
            waker: Mutex::new(None),
            next_job: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            wake: (Mutex::new(false), Condvar::new()),
            verify_queue: (Mutex::new(VecDeque::new()), Condvar::new()),
            active_verify: Mutex::new(None),
            export_gate: Mutex::new(()),
            preanalysis: preanalysis::HighlightPreanalysis::production(
                crate::ui_prefs::load().highlight_preanalysis,
            ),
            settings_dirty: AtomicBool::new(false),
            settings_gen: AtomicU64::new(0),
            settings_saved: AtomicU64::new(0),
            suggestion_epoch: AtomicU64::new(0),
        });
        if shared.ledger.load_problem().is_some() {
            shared.emit(BackendEvent::Notice {
                message: "保存履歴を読めませんでした・履歴は書き込みません".to_string(),
            });
        }
        // 学習は Shared ができてから（記録係の索引の作り方が Shared のキャッシュを使う）。
        if let Some(l) = build_learning(&paths, &settings, &shared) {
            let _ = shared.learning.set(l);
        }
        if let Some(l) = shared.learning.get() {
            let recorder = l.recorder.clone();
            let weak = Arc::downgrade(&shared);
            l.service.on_status_changed(Box::new(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.learning_info
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .dirty = true;
                    {
                        let mut st = s.st.lock().unwrap_or_else(|e| e.into_inner());
                        s.suggestion_epoch.fetch_add(1, Ordering::SeqCst);
                        st.prefetched.clear();
                        let current_path = st.current.clone();
                        let mut keep_key: Option<String> = None;
                        for (path, entry) in st.media.iter_mut() {
                            // すでに画面に表示中の提案は、確認中の録画を閉じるまで控えごと維持する。
                            if current_path.as_deref() == Some(path.as_path())
                                && entry.suggestion.is_some()
                            {
                                keep_key =
                                    entry.index.as_ref().map(|idx| idx.recording_key()).or_else(
                                        || {
                                            entry
                                                .probe
                                                .as_ref()
                                                .map(|p| LearningSignalCache::key_of(&p.identity))
                                        },
                                    );
                                continue;
                            }
                            entry.suggestion = None;
                            entry.sug_done = false;
                        }
                        recorder.clear_pending_suggestions_except(keep_key.as_deref());
                    }
                    s.wake_worker();
                    s.emit(BackendEvent::LearningChanged);
                    s.emit(BackendEvent::RecordingsChanged);
                }
            }));
            let weak = Arc::downgrade(&shared);
            let trainer = l.trainer.clone();
            l.recorder.on_retrain_requested(Box::new(move || {
                let trainer = trainer.clone();
                let weak = weak.clone();
                std::thread::spawn(move || {
                    trainer.train_once(&|| false);
                    if let Some(s) = weak.upgrade() {
                        s.learning_info.lock().unwrap().dirty = true;
                        s.emit(BackendEvent::LearningChanged);
                    }
                });
            }));
            // 学習例の除外・復帰でも再学習を予約する（監査 learn#7）。
            let weak = Arc::downgrade(&shared);
            let trainer = l.trainer.clone();
            l.service.on_retrain_requested(Box::new(move || {
                let trainer = trainer.clone();
                let weak = weak.clone();
                std::thread::spawn(move || {
                    trainer.train_once(&|| false);
                    if let Some(s) = weak.upgrade() {
                        s.learning_info.lock().unwrap().dirty = true;
                        s.emit(BackendEvent::LearningChanged);
                    }
                });
            }));
        }
        // 停電等で残った未使用の保存リース（.cliptrim-active-*.lock）を起動時に掃除する。
        if let Some(out_dir) = shared.settings.last_output_directory() {
            cliptrim_storage::transaction::ExportTransactionFactory::cleanup_stale_leases(&out_dir);
        }
        // 前回のフォルダー。
        if let Some(dir) = shared
            .settings
            .last_recordings_directory()
            .map(PathBuf::from)
            && dir.is_dir()
        {
            shared.st.lock().unwrap().dir = Some(dir);
        }
        media::spawn_background(&shared);
        save::spawn_verifier(&shared);
        Self { s: shared }
    }

    pub fn info(&self) -> RealBackendInfo {
        RealBackendInfo {
            data_dir: self.s.paths.base_directory().clone(),
            learning: self.s.learning.get().is_some(),
            // 起動ログに要るのはパスだけ。バージョン確認（外部プロセス）は
            // 初回描画の前に待たない（必要な経路が個別に解決する）。
            ffmpeg: self
                .s
                .locator
                .find_executable(cliptrim_media::MediaToolKind::Ffmpeg)
                .map(|p| p.to_string_lossy().into_owned()),
        }
    }

    /// 裏の作業を止める（試験の後片付け）。
    pub fn shutdown(&self) {
        self.s.shutdown.store(true, Ordering::SeqCst);
        self.s.wake_worker();
        self.s.watch_control.signal();
        self.s.verify_queue.1.notify_all();
        self.s.preanalysis.shutdown();
        if let Some(l) = self.s.learning.get() {
            l.trainer.shutdown_now();
        }
    }
}

impl Drop for RealBackend {
    fn drop(&mut self) {
        self.shutdown();
        if self.s.settings_dirty.load(Ordering::SeqCst)
            || self.s.settings_saved.load(Ordering::SeqCst)
                != self.s.settings_gen.load(Ordering::SeqCst)
        {
            self.s.settings.save();
        }
    }
}

fn build_learning(
    paths: &ClipTrimPaths,
    settings: &Arc<AppSettingsStore>,
    shared: &Arc<Shared>,
) -> Option<Learning> {
    let examples = Arc::new(LearningExampleStore::new(paths.clone()).ok()?);
    let features = Arc::new(FeatureStore::new(paths.clone()).ok()?);
    let models = Arc::new(ModelStore::new(paths.clone()).ok()?);
    let extractor = Arc::new(BaseSignalExtractor::with_native());
    let signals = Arc::new(LearningSignalCache::new(Arc::new(move |index| {
        extractor
            .extract(index, None, CancelToken::none())
            .map_err(|e| TaskFailure::new(e.to_string()))
    })));
    let service = LearningSuggestionService::new(
        examples.clone(),
        features.clone(),
        models.clone(),
        Some(Arc::new(SharedLevels(settings.clone()))),
        signals.clone(),
    );
    let weak = Arc::downgrade(shared);
    let index_factory: IndexFactory = Arc::new(move |path: &str| {
        let s = weak.upgrade()?;
        let p = Path::new(path);
        s.index_of(p)
            .map(|i| (*i).clone())
            .or_else(|| media::build_index(p).ok().map(|(i, _)| i))
    });
    let recorder = LearningRecorder::with_stores(
        examples.clone(),
        features.clone(),
        paths.clone(),
        Some(index_factory),
        signals,
    );
    let invalidate = service.clone();
    let trainer = Arc::new(LearningTrainer::new(
        examples.clone(),
        features,
        models,
        Some(Arc::new(move || invalidate.invalidate_model())),
    ));
    Some(Learning {
        examples,
        service,
        recorder,
        trainer,
    })
}

/// サムネイルの画素列を画面で使う形にする。ffmpeg と GPUI はどちらも BGRA なので色順は変えない。
pub(crate) fn thumbnail_image_of(r: &cliptrim_core::ThumbnailResult) -> Option<ThumbnailImage> {
    if r.is_empty() {
        return None;
    }
    Some(ThumbnailImage {
        width: r.width as u32,
        height: r.height as u32,
        bgra: r.bgra_pixels.as_slice().into(),
    })
}

/// 学習が無効・未取得のときの空。
fn empty_learning_info() -> LearningInfo {
    LearningInfo {
        enabled: false,
        status: cliptrim_core::LearningStatus {
            level: cliptrim_core::AutomationLevel::Collecting,
            example_count: 0,
            required_example_count: 0,
            model_id: None,
            last_evaluated_at_utc_ticks: None,
            summary: String::new(),
        },
        keep_length_histogram: Vec::new(),
        accepted_ratio: None,
        typical_keep_seconds: None,
        histogram_bounds_seconds: None,
        effectiveness: None,
    }
}

/// 学習情報の集計（裏スレッド用。全件の JSON 読み込みはここにだけ乗る）。
fn compute_learning_info(l: &Learning) -> LearningInfo {
    let examples = l.examples.load_all();
    let s = cliptrim_learn::status::learning_summary(&l.service, &examples);
    let effectiveness = l
        .recorder
        .effectiveness(cliptrim_learn::metrics::EFFECTIVENESS_WINDOW);
    LearningInfo {
        enabled: true,
        status: s.status,
        keep_length_histogram: s.keep_length_histogram,
        accepted_ratio: s.accepted_ratio,
        typical_keep_seconds: s.typical_keep_seconds,
        histogram_bounds_seconds: s.histogram_bounds_seconds,
        effectiveness,
    }
}

/// 集計してキャッシュに入れる。集計中に学習データが変わっていたらもう一周する。
/// 終わったら LearningChanged を出して画面に取り込ませる。
fn learning_info_compute_loop(s: &Arc<Shared>) {
    loop {
        let info = s.learning.get().map(compute_learning_info);
        let mut st = s.learning_info.lock().unwrap();
        if let Some(info) = info {
            st.snapshot = Some(info);
        }
        let dirtied = st.dirty;
        st.dirty = false;
        if !dirtied {
            st.computing = false;
            break;
        }
        drop(st);
    }
    s.emit(BackendEvent::LearningChanged);
}

impl Backend for RealBackend {
    fn recordings_dir(&self) -> Option<PathBuf> {
        self.s.st.lock().unwrap().dir.clone()
    }

    fn set_recordings_dir(&self, dir: PathBuf) -> BackendResult<()> {
        if !dir.is_dir() {
            return Err(BackendError::NotFound(dir.display().to_string()));
        }
        {
            let mut st = self.s.st.lock().unwrap();
            st.dir = Some(dir.clone());
            st.listing.clear();
            st.current = None;
            st.skipped.clear();
            st.prefetched.clear();
            st.output_problem = None;
        }
        self.s
            .settings
            .set_last_recordings_directory(Some(&dir.to_string_lossy()));
        self.s.settings.save();
        media::refresh_listing(&self.s);
        self.s.watch_control.signal();
        self.s.wake_worker();
        self.s.emit(BackendEvent::RecordingsChanged);
        self.s.emit(BackendEvent::SettingsChanged);
        Ok(())
    }

    fn list_recordings(&self) -> BackendResult<Vec<RecordingItem>> {
        if self.s.st.lock().unwrap().dir.is_none() {
            return Err(BackendError::NoRecordingsDir);
        }
        if self.s.st.lock().unwrap().listing.is_empty() {
            media::refresh_listing(&self.s);
        }
        Ok(media::items(&self.s))
    }

    fn listing_failed(&self) -> bool {
        self.s.st.lock().unwrap().listing_error
    }

    fn open_recording(&self, path: &Path) -> BackendResult<RecordingSummary> {
        media::open(&self.s, path)
    }

    fn start_index(&self, path: &Path) -> JobId {
        media::start_index(&self.s, path)
    }

    fn index(&self, path: &Path) -> Option<Arc<PacketIndex>> {
        self.s.index_of(path)
    }

    fn start_thumbnails(&self, path: &Path) -> JobId {
        media::start_thumbnails(&self.s, path)
    }

    fn request_row_thumb(&self, path: &Path) {
        media::request_row_thumb(&self.s, path);
    }

    fn thumbnails(&self, path: &Path) -> Vec<TimelineThumbnail> {
        self.s.with_media(path, |m| m.strip.clone())
    }

    fn thumbnail_at(&self, path: &Path, at: MediaTime) -> Option<ThumbnailImage> {
        media::thumbnail_at(&self.s, path, at)
    }

    fn start_waveform(&self, path: &Path) -> JobId {
        media::start_waveform(&self.s, path)
    }

    fn waveform(&self, path: &Path) -> Option<WaveformData> {
        self.s.with_media(path, |m| m.wave.clone())
    }

    fn start_suggestion(&self, path: &Path) -> JobId {
        media::start_suggestion(&self.s, path)
    }

    fn suggestion(&self, path: &Path) -> Option<SuggestionView> {
        self.s.with_media(path, |m| m.suggestion.clone())
    }

    fn estimate_kept_bytes(&self, path: &Path, ranges: &[TimeRange]) -> Option<KeptEstimate> {
        let index = self.s.index_of(path)?;
        let size = file_key(path).0;
        Some(crate::estimate::kept_estimate(&index, size, ranges))
    }

    fn output_dir(&self) -> Option<OutputDirInfo> {
        save::output_dir(&self.s)
    }

    fn start_export(&self, request: &ExportRequest) -> BackendResult<JobId> {
        save::start_export(&self.s, request)
    }

    fn skip_recording(&self, path: &Path) {
        let Some(l) = self.s.listed(path) else { return };
        self.s
            .st
            .lock()
            .unwrap()
            .skipped
            .insert(l.path, (l.size, l.last_write.utc_ticks()));
        self.s.emit(BackendEvent::RecordingsChanged);
    }

    fn unskip_recording(&self, path: &Path) {
        self.s.st.lock().unwrap().skipped.remove(path);
        self.s.emit(BackendEvent::RecordingsChanged);
    }

    fn export_state(&self, path: &Path) -> ExportState {
        self.s
            .st
            .lock()
            .unwrap()
            .exporting
            .get(path)
            .cloned()
            .unwrap_or(ExportState {
                running: false,
                progress: cliptrim_core::ExportProgress::preparing(None),
                result: None,
            })
    }

    fn start_verification(&self, path: &Path) -> JobId {
        save::enqueue_verification(&self.s, path);
        self.s.done_job()
    }

    fn verification(&self, path: &Path) -> VerificationState {
        save::verification_of(&self.s, path)
    }

    fn deletable_recordings(&self) -> Vec<DeletableRecording> {
        save::deletable(&self.s)
    }

    fn delete_source(
        &self,
        path: &Path,
        confirmation: &RemovalConfirmation,
    ) -> BackendResult<JobId> {
        save::delete_source(&self.s, path, confirmation)
    }

    fn trash_source(&self, source: &SourceIdentity) -> BackendResult<JobId> {
        save::trash_source(&self.s, source)
    }

    fn restore_trashed(&self, path: &Path) -> BackendResult<()> {
        save::restore_trashed(&self.s, path)
    }

    fn dismiss_attention(&self, path: &Path, at: MediaTime) {
        match self.s.ledger.update(path, |r| {
            let tb = TimeBase::new(r.time_base.0, r.time_base.1).unwrap_or(TimeBase::SECONDS);
            for a in r.attention.iter_mut() {
                if (tb.to_seconds(a.at) - at.seconds()).abs() < 1e-3 {
                    a.dismissed = true;
                }
            }
        }) {
            Ok(Some(_)) => self.s.emit(BackendEvent::RecordingsChanged),
            Ok(None) => {}
            Err(error) => {
                eprintln!("保存履歴を書けませんでした: {error}");
                self.s.emit(BackendEvent::Notice {
                    message: "保存履歴を書けませんでした".to_string(),
                });
            }
        }
    }

    fn learning(&self) -> LearningInfo {
        if self.s.learning.get().is_none() {
            return empty_learning_info();
        }
        // 新しい集計があればそれを返す。古い・無いときは裏で集計を始め、
        // 直近（無ければ未取得の空）を返す。全件読みを UI スレッドで待たない。
        let mut st = self.s.learning_info.lock().unwrap();
        if !st.dirty
            && let Some(snap) = &st.snapshot
        {
            return snap.clone();
        }
        if !st.computing {
            st.computing = true;
            let s2 = self.s.clone();
            if std::thread::Builder::new()
                .name("learning-info".into())
                .spawn(move || learning_info_compute_loop(&s2))
                .is_err()
            {
                st.computing = false;
            }
        }
        // 集計がまだ無いだけのときも enabled は true（開放済みかは集計に寄らない）。
        // 空の集計値は裏の集計が終わり次第 LearningChanged で追いつく。
        st.snapshot.clone().unwrap_or_else(|| LearningInfo {
            enabled: true,
            ..empty_learning_info()
        })
    }

    fn settings(&self) -> AppSettings {
        let st = &self.s.settings;
        AppSettings {
            preview_volume_percent: st
                .preview_volume_setting()
                .map(|v| (v * 100.0).round().clamp(0.0, 100.0) as u8)
                .unwrap_or(40),
            preview_muted: st.preview_muted(),
            keep_last_seconds: st.keep_last_seconds().max(1) as u32,
            last_output_dir: st.last_output_directory().map(PathBuf::from),
            theme_dark: crate::ui_prefs::load().theme_dark,
            glass: crate::ui_prefs::load().glass,
            highlight_preanalysis_enabled: crate::ui_prefs::load().highlight_preanalysis,
        }
    }

    fn set_preview_volume(&self, volume_percent: u8, muted: bool) {
        self.s
            .settings
            .set_preview_volume(volume_percent.min(100) as f64 / 100.0);
        self.s.settings.set_preview_muted(muted);
        self.s.mark_settings_dirty();
    }

    fn set_keep_last_seconds(&self, seconds: u32) {
        self.s.settings.set_keep_last_seconds(seconds as i32);
        self.s.settings.save();
        self.s.emit(BackendEvent::SettingsChanged);
    }

    fn set_last_output_dir(&self, dir: Option<PathBuf>) {
        let text = dir.as_ref().map(|d| d.to_string_lossy().into_owned());
        self.s.settings.set_last_output_directory(text.as_deref());
        self.s.settings.save();
        self.s.st.lock().unwrap().output_problem = None;
        self.s.emit(BackendEvent::SettingsChanged);
    }

    fn set_theme_dark(&self, dark: Option<bool>) {
        crate::ui_prefs::set_theme_dark(dark);
        self.s.emit(BackendEvent::SettingsChanged);
    }

    fn set_glass(&self, enabled: bool) {
        crate::ui_prefs::set_glass(enabled);
        self.s.emit(BackendEvent::SettingsChanged);
    }

    fn set_highlight_preanalysis_enabled(&self, enabled: bool) {
        crate::ui_prefs::set_highlight_preanalysis(enabled);
        self.s.preanalysis.set_enabled(enabled);
        self.s.emit(BackendEvent::SettingsChanged);
    }

    fn set_confirmation_playback_active(&self, active: bool) {
        self.s.preanalysis.set_confirmation_playback_active(active);
    }

    fn job_status(&self, job: JobId) -> JobStatus {
        self.s
            .st
            .lock()
            .unwrap()
            .jobs
            .get(&job.0)
            .map(|j| j.status.clone())
            .unwrap_or(JobStatus::Cancelled)
    }

    fn cancel_job(&self, job: JobId) {
        let mut st = self.s.st.lock().unwrap();
        if let Some(j) = st.jobs.get_mut(&job.0)
            && !j.status.is_done()
        {
            if let Some(c) = &j.cancel {
                c.cancel();
            }
            j.status = JobStatus::Cancelled;
        }
        drop(st);
        self.s.emit(BackendEvent::JobChanged { job });
    }

    fn set_waker(&self, waker: Waker) {
        let pending = !self.s.events.lock().unwrap().is_empty();
        *self.s.waker.lock().unwrap() = Some(waker.clone());
        if pending {
            waker();
        }
    }

    fn drain_events(&self) -> Vec<BackendEvent> {
        let mut q = self.s.events.lock().unwrap();
        // 同じ通知が続いたら 1 つにまとめる（再取得すれば正しくなるという約束なので）。
        let mut out: Vec<BackendEvent> = Vec::with_capacity(q.len());
        for e in q.drain(..) {
            if !out.contains(&e) || !matches!(e, BackendEvent::RecordingsChanged) {
                out.push(e);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_image_keeps_bgra_byte_order() {
        let result = cliptrim_core::ThumbnailResult {
            bgra_pixels: vec![10, 20, 30, 255],
            width: 1,
            height: 1,
        };
        let image = thumbnail_image_of(&result).expect("thumbnail");
        assert_eq!(image.bgra.as_ref(), [10, 20, 30, 255]);
        assert_eq!((image.width, image.height), (1, 1));
    }

    #[test]
    fn empty_thumbnail_result_has_no_image() {
        assert!(thumbnail_image_of(&cliptrim_core::ThumbnailResult::empty()).is_none());
    }
}
