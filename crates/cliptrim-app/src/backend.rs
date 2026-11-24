//! 画面が使う backend の口（docs/rust-rewrite-plan.md §3、design/mock/index.html v3）。
//!
//! backend はアプリと同じプロセス内で直接呼ぶ（サイドカーは作らない）。
//! trait は async ではない。時間のかかる処理は「`start_*` が即座に `JobId` を返し、
//! 進み具合は [`Backend::job_status`] / 完了は [`Backend::drain_events`] で受け取る」
//! 形にして UI を止めない設計にする。
//!
//! design/mock/index.html（v3）の各画面が必要とする情報はすべてこの口から取れる:
//! - サイドバー（リプレイ一覧・状態・提案長さ・残した範囲・検証済み印）→
//!   [`Backend::list_recordings`]
//! - 録画を開く（長さ・ストリーム・適格性）→ [`Backend::open_recording`]
//! - タイムライン（索引・サムネイル帯・ホバー・波形）→ `start_index` / `index` /
//!   `start_thumbnails` / `thumbnails` / `thumbnail_at` / `start_waveform` / `waveform`
//! - 提案と確認（提案範囲・理由）→ `start_suggestion` / `suggestion`
//! - 保存（段階・クリップ番号・進捗）→ `start_export` / `export_state`
//! - 片付け（検証済み・空く容量・枠外の盛り上がり）→ `verification` /
//!   `deletable_recordings` / `delete_source`
//! - 学習パネル（レベル・本数・残す長さの分布・採用率）→ [`Backend::learning`]
//! - 設定（プレビュー音量・残す秒数・保存先）→ [`Backend::settings`] と各 setter

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cliptrim_core::{
    AutomationLevel, CutRange, EligibilityResult, ExportProgress, LearningStatus, MediaTime,
    PacketIndex, SourceIdentity, Timestamp,
};
use thiserror::Error;

/// backend の失敗。UI は code でなく message をそのまま出してよい
/// （fail-open の学習系は失敗しても例外にせず呼び出し側へ Option/状態で返す）。
#[derive(Debug, Error)]
pub enum BackendError {
    #[error("録画が見つかりません: {0}")]
    NotFound(String),
    #[error("録画がまだ書き込み中です: {0}")]
    StillWriting(String),
    #[error("対象外の録画です: {0}")]
    Unsupported(String),
    #[error("保存の前提を満たしていません: {0}")]
    ExportRejected(String),
    #[error("削除の前提を満たしていません: {0}")]
    RemovalRejected(String),
    #[error("録画フォルダーが未設定です")]
    NoRecordingsDir,
    #[error("そのジョブはありません: {0:?}")]
    UnknownJob(JobId),
    #[error("I/O に失敗しました: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Core(#[from] cliptrim_core::ClipTrimError),
    #[error("{0}")]
    Other(String),
}

pub type BackendResult<T> = std::result::Result<T, BackendError>;

/// 時間のかかる処理の識別子。`start_*` が発行し、状態の問い合わせ・キャンセルに使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

/// ジョブの進行。`start_*` の直後から問い合わせられる。
#[derive(Debug, Clone, PartialEq)]
pub enum JobStatus {
    /// まだ始まっていない。
    Queued,
    /// 実行中。`fraction` は 0.0〜1.0（分からなければ None）。
    Running {
        fraction: Option<f64>,
        message: Option<String>,
    },
    /// 完了。結果は各 `start_*` に対応する getter から取る。
    Completed,
    /// 失敗。学習系の失敗はここに来ず、呼び出し側には「無い」として返る（fail-open）。
    Failed {
        message: String,
    },
    Cancelled,
}

impl JobStatus {
    pub fn is_done(&self) -> bool {
        matches!(
            self,
            JobStatus::Completed | JobStatus::Failed { .. } | JobStatus::Cancelled
        )
    }
}

/// backend から UI への通知。`drain_events` で取り出す。
/// どのイベントでも「再取得して描き直せば正しくなる」だけを保証し、
/// ペイロードは差分更新のヒントに過ぎない。
#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    /// 録画一覧が変わった（追加・録画完了・状態変化）。
    RecordingsChanged,
    /// 索引が完成して `index` で取れるようになった。
    IndexReady { path: PathBuf },
    /// サムネイルが増えた（`thumbnails` の再取得で見える）。
    ThumbnailsChanged { path: PathBuf },
    /// 波形ができた。
    WaveformReady { path: PathBuf },
    /// 提案が出た・取り下げられた。
    SuggestionChanged { path: PathBuf },
    /// 保存の進行が変わった（`export_state` を見る）。
    ExportChanged { path: PathBuf },
    /// 強検証の状態が変わった（`verification` を見る）。
    VerificationChanged { path: PathBuf },
    /// 学習の状態が変わった（`learning` を見る）。
    LearningChanged,
    /// 設定が変わった（`settings` を見る）。
    SettingsChanged,
    /// ジョブの状態が変わった（`job_status` を見る）。
    JobChanged { job: JobId },
}

/// 録画キューの 1 件の状態（C# `QueueItemState` と同じ区分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordingState {
    /// 未処理。
    Unprocessed,
    /// 録画中（ファイルがまだ書き込まれている）。開けない。
    Recording,
    /// 先回りで索引・提案を計算中。
    Preparing,
    /// 提案が出ている（開けば確認できる）。
    Suggested,
    /// いま開いている。
    Editing,
    /// 保存を実行中（裏で続く）。
    Exporting,
    /// 保存済み（元動画は保持）。
    Saved,
    /// 元動画を削除済み。
    Deleted,
    /// 保存に失敗した・一部だけ保存できた。
    Failed,
}

/// 録画キューの 1 件（サイドバーの行。design/mock の `RECS` 相当）。
#[derive(Debug, Clone)]
pub struct RecordingItem {
    /// フルパス（開くときのキー）。
    pub path: PathBuf,
    /// 表示名。
    pub file_name: String,
    pub size: i64,
    pub last_write_time: Timestamp,
    /// ファイルがまだ書き込まれている（録画中）。
    pub is_writing: bool,
    pub state: RecordingState,
    /// 録画の長さ。probe 前は None。
    pub duration: Option<MediaTime>,
    /// 行のサムネイル（1 枚）。未取得は None。
    pub thumbnail: Option<ThumbnailImage>,
    /// 学習済みモデルの提案（「提案 0:48」の表示に使う）。
    /// 提案が無い・まだ計算していない・失敗（fail-open）はすべて None。
    pub suggestion: Option<SuggestedSummary>,
    /// 保存済みの録画が残した範囲（行の「残す」帯と片付け画面に使う）。
    pub saved_ranges: Vec<TimeRange>,
    /// 保存後の強検証が済んだ（片付け対象）。
    pub verified: bool,
}

/// 提案の一覧表示用の最小情報。
#[derive(Debug, Clone)]
pub struct SuggestedSummary {
    /// 提案する範囲（基本 1 つ）。
    pub ranges: Vec<TimeRange>,
    /// 理由の短い文（「いつもの切り方に近い」など）。
    pub label: String,
}

/// 画面上の「残す範囲」。time_base は各録画の映像 time_base。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRange {
    pub start: MediaTime,
    /// 排他。
    pub end: MediaTime,
}

/// サムネイル 1 枚。RGBA8 のピクセル列。
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbnailImage {
    pub width: u32,
    pub height: u32,
    /// RGBA8（4 bytes/px、行はパディングなし）。
    pub rgba: Arc<[u8]>,
}

/// タイムラインのサムネイル帯の 1 枚（時刻つき）。
#[derive(Debug, Clone)]
pub struct TimelineThumbnail {
    /// この画像が表す時刻（要求した時刻と実際に復号した時刻はずれうる）。
    pub at: MediaTime,
    pub image: ThumbnailImage,
}

/// 音声波形。0.0〜1.0 のピーク列。
#[derive(Debug, Clone)]
pub struct WaveformData {
    pub peaks: Arc<[f32]>,
}

/// 録画を開いた直後の軽い情報（probe 相当。索引より先に画面へ出せるもの）。
#[derive(Debug, Clone)]
pub struct RecordingSummary {
    pub identity: SourceIdentity,
    /// 録画の長さ（表示・タイムラインの基準）。
    pub duration: MediaTime,
    /// 映像の見た目情報（ツールバーの「2560×1440 240fps」に使う）。
    pub video: VideoSummary,
    /// 音声トラックの数。
    pub audio_track_count: usize,
    /// 保存可否。Blocking があれば保存できない旨を出す。
    pub eligibility: EligibilityResult,
    /// 録画中のファイルを開いた（読み取りはできるが索引は不安定）。
    pub is_writing: bool,
}

#[derive(Debug, Clone)]
pub struct VideoSummary {
    pub width: u32,
    pub height: u32,
    /// 「240fps」のような表示用文字列（映像の平均フレームレート）。
    pub frame_rate_label: String,
    pub codec_label: String,
}

/// 録画 1 本への提案（`start_suggestion` の結果。`SuggestionSet` の画面向け形）。
#[derive(Debug, Clone)]
pub struct SuggestionView {
    /// 提案する残す範囲（基本 1 つ）。端点は安全境界の上にある。
    pub ranges: Vec<SuggestedRangeView>,
    /// 提案を出したときの自動化レベル。
    pub level: AutomationLevel,
    /// 提案を作ったモデル。無し（層Aのみ）なら None。
    pub model_id: Option<String>,
    /// セグメントごとの「残す」確率（スコア帯の表示に使う。無ければ空）。
    pub segment_scores: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct SuggestedRangeView {
    pub suggestion_id: uuid::Uuid,
    pub range: TimeRange,
    /// 0.0〜1.0。
    pub confidence: f64,
    /// 理由の短い文（「いつもの切り方に近い」など）。
    pub label: String,
}

/// 保存の要求。計画（`ExportPlan`）への組み立ては backend が行う。
/// 提案由来のクリップは `review == Approved` のものだけが保存対象になる
/// （未確認は backend が拒否する。不変条件 I2、fail-closed）。
#[derive(Debug, Clone)]
pub struct ExportRequest {
    pub source: PathBuf,
    /// 保存する範囲（`ClipSet` の完成したクリップ）。
    pub clips: Vec<CutRange>,
    pub output_dir: PathBuf,
    /// 学習の記録に使ってよいか。範囲が 2 つ以上の録画は切り方がふだんと違うので false
    /// （docs/rust-rewrite-plan.md §1。U1 で追加）。
    pub use_for_learning: bool,
}

/// 保存実行の状態（`export_state` の戻り値）。
#[derive(Debug, Clone)]
pub struct ExportState {
    pub running: bool,
    pub progress: ExportProgress,
    /// 終了した実行の結果（成功・失敗を問わず）。
    pub result: Option<ExportOutcome>,
}

/// 保存実行の終了時の結果。
#[derive(Debug, Clone)]
pub struct ExportOutcome {
    pub cancelled: bool,
    pub clips: Vec<ExportedClip>,
}

#[derive(Debug, Clone)]
pub struct ExportedClip {
    pub range_id: uuid::Uuid,
    pub output_path: PathBuf,
    pub succeeded: bool,
    pub size: i64,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

impl ExportOutcome {
    pub fn all_succeeded(&self) -> bool {
        !self.clips.is_empty() && self.clips.iter().all(|c| c.succeeded)
    }
}

/// 強検証（保存済み出力の全復号確認）の状態。片付け画面の「確認中…」に対応。
#[derive(Debug, Clone, PartialEq)]
pub enum VerificationState {
    /// まだ走っていない。
    None,
    Running {
        fraction: Option<f64>,
    },
    /// 確認済み。元動画を削除してよい状態（確認の操作は別途必要。fail-closed）。
    Ready,
    Failed {
        message: String,
    },
}

/// 片付け画面の 1 行（保存済みで、元動画の削除を検討する対象）。
#[derive(Debug, Clone)]
pub struct DeletableRecording {
    pub path: PathBuf,
    pub file_name: String,
    /// 残した範囲（ミニタイムラインの枠に使う）。
    pub saved_ranges: Vec<TimeRange>,
    /// 削除で空く容量（元サイズ − 残した分）。
    pub freed_bytes: i64,
    /// 強検証の状態。`Ready` だけが削除できる。
    pub verification: VerificationState,
    /// 枠の外にある盛り上がり（「見る」「不要」の確認が要る候補）。
    pub attention: Vec<AttentionFlag>,
}

/// 枠外の盛り上がり 1 件（片付け画面の「枠の外に盛り上がり 1 か所」）。
#[derive(Debug, Clone)]
pub struct AttentionFlag {
    /// その場面の時刻（「見る」で再生位置へ飛ぶ）。
    pub at: MediaTime,
    /// 説明（「銃声が続く」など）。
    pub label: String,
    /// 利用者が「不要」と判断した。削除ブロックの解除に使う。
    pub dismissed: bool,
}

/// 学習パネルに出す情報（`LearningStatus` に画面向け項目を足したもの）。
#[derive(Debug, Clone)]
pub struct LearningInfo {
    pub status: LearningStatus,
    /// 残す長さの分布（棒グラフ。空なら未集計）。
    pub keep_length_histogram: Vec<u32>,
    /// 提案をそのまま保存した割合（0.0〜1.0）。分からなければ None。
    pub accepted_ratio: Option<f64>,
    /// 残す長さの「たいてい」の幅（秒。学習パネルの「たいてい 40〜55 秒」）。
    /// 分からなければ None（U1 で追加）。
    pub typical_keep_seconds: Option<(u32, u32)>,
}

/// 端末内に保存する小さな設定。録画をまたいで覚える（mock の `cliptrim.volume`）。
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    /// プレビューの音量 0〜100。
    pub preview_volume_percent: u8,
    /// 消音。
    pub preview_muted: bool,
    /// 「末尾から N 秒を残す」の N（秒）。既定 30。
    pub keep_last_seconds: u32,
    /// 最後に選んだ保存先。未設定なら「元動画と同じフォルダーの Clips」。
    pub last_output_dir: Option<PathBuf>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            preview_volume_percent: 40,
            preview_muted: false,
            keep_last_seconds: 30,
            last_output_dir: None,
        }
    }
}

/// 画面が使う backend の口。実装は `FakeBackend`（試験・U1）と、
/// media/storage/cli を組み立てる本物の backend（U2）の 2 つを予定する。
///
/// メソッドはすべてブロックしない。時間のかかる処理は `start_*` が `JobId` を即返しし、
/// 進行は `job_status`・完了は `drain_events` で受け取る。getter 系（`index` / `suggestion`
/// など）は「まだ無い」を None で返す。
pub trait Backend {
    // ---- 録画フォルダー ----

    /// いま見ている録画フォルダー。未選択なら None（空画面）。
    fn recordings_dir(&self) -> Option<PathBuf>;

    /// 録画フォルダーを切り替える。一覧は即再取得してよい。
    fn set_recordings_dir(&self, dir: PathBuf) -> BackendResult<()>;

    /// 録画一覧（`RecordingState` つき）。再取得はこの呼び出しの都度行う。
    fn list_recordings(&self) -> BackendResult<Vec<RecordingItem>>;

    // ---- 録画を開く ----

    /// 録画を開く。probe 相当の軽い情報を返す。
    /// 索引・提案・サムネイル・波形は別途 `start_*` で取る（呼ばなくても開ける）。
    /// 録画中のファイルは `StillWriting` で拒否する。
    fn open_recording(&self, path: &Path) -> BackendResult<RecordingSummary>;

    // ---- 索引・サムネイル・波形（時間がかかるのでジョブ）----

    /// パケット索引の構築を始める。既に索引があれば Completed のジョブを返してよい。
    fn start_index(&self, path: &Path) -> JobId;

    /// 完成した索引。無ければ None。
    fn index(&self, path: &Path) -> Option<Arc<PacketIndex>>;

    /// サムネイル帯の生成を始める（安全境界のフレームをまとめて）。
    fn start_thumbnails(&self, path: &Path) -> JobId;

    /// できている分だけのサムネイル（時刻順）。
    fn thumbnails(&self, path: &Path) -> Vec<TimelineThumbnail>;

    /// ホバー用の任意時刻のサムネイル。帯に無い位置は生成を始めて None を返してよい
    /// （出来たら `ThumbnailsChanged` で知らせる）。
    fn thumbnail_at(&self, path: &Path, at: MediaTime) -> Option<ThumbnailImage>;

    /// 波形の生成を始める。
    fn start_waveform(&self, path: &Path) -> JobId;

    /// 完成した波形。無ければ None。
    fn waveform(&self, path: &Path) -> Option<WaveformData>;

    // ---- 提案 ----

    /// 提案の計算を始める。学習は fail-open: 失敗・不足・タイムアウトは
    /// `Failed` ではなく「提案無し」として扱う。
    fn start_suggestion(&self, path: &Path) -> JobId;

    /// 出ている提案。無ければ None（「提案なし」と「計算中」は
    /// `job_status` で区別する）。
    fn suggestion(&self, path: &Path) -> Option<SuggestionView>;

    // ---- 保存 ----

    /// 保存を始める。未確認の提案クリップが含まれる等、前提を満たさなければ
    /// `ExportRejected` で即拒否する（fail-closed）。
    fn start_export(&self, request: &ExportRequest) -> BackendResult<JobId>;

    /// その録画の保存実行の状態。走っていなければ `running == false`。
    fn export_state(&self, path: &Path) -> ExportState;

    // ---- 検証（強検証）----

    /// 強検証を始める（保存済み出力の全復号確認）。低優先度でよい。
    fn start_verification(&self, path: &Path) -> JobId;

    /// 強検証の状態。`Ready` でなければ元動画は削除できない（fail-closed）。
    fn verification(&self, path: &Path) -> VerificationState;

    // ---- 元録画の削除（片付け）----

    /// 削除を検討できる録画の一覧（保存済みのもの）。
    fn deletable_recordings(&self) -> Vec<DeletableRecording>;

    /// 元動画を削除する。強検証 `Ready` と利用者の確認が揃っていなければ
    /// `RemovalRejected` で即拒否する（不変条件 I1/I4、fail-closed）。
    fn delete_source(&self, path: &Path) -> BackendResult<JobId>;

    /// 枠の外の盛り上がりを「不要」と記録する（片付け画面の確認ゲート。U1 で追加）。
    /// `at` が一致する `AttentionFlag` の `dismissed` を立てる。知らない録画・時刻は無視。
    fn dismiss_attention(&self, path: &Path, at: MediaTime);

    // ---- 学習 ----

    /// 学習の状態（ヘッダーのチップと学習パネル）。
    fn learning(&self) -> LearningInfo;

    // ---- 設定 ----

    /// 現在の設定のスナップショット。
    fn settings(&self) -> AppSettings;

    /// プレビューの音量・消音（録画をまたいで覚える）。
    fn set_preview_volume(&self, volume_percent: u8, muted: bool);

    /// 「末尾から N 秒を残す」の N。
    fn set_keep_last_seconds(&self, seconds: u32);

    /// 保存先の記憶。
    fn set_last_output_dir(&self, dir: Option<PathBuf>);

    // ---- ジョブ・通知 ----

    /// ジョブの進行。知らない ID は `UnknownJob` ではなく `JobStatus::Cancelled` でもよい。
    fn job_status(&self, job: JobId) -> JobStatus;

    /// ジョブを取り消す。終了済みは無視。
    fn cancel_job(&self, job: JobId);

    /// 積まれた通知をすべて取り出す（取り出した分は消える）。
    /// UI はタイマーかイベント駆動で定期的に呼ぶ。
    fn drain_events(&self) -> Vec<BackendEvent>;
}
