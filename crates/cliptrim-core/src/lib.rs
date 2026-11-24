//! cliptrim-core: 範囲・時刻（有理数）・パケット索引の要素・安全境界・録画の実体キー・
//! 範囲編集（I/O・吸着・分割・履歴）・保存計画・容量見積もり・保存名・検証の判定型。
//!
//! C# の `src/ClipTrim.Core`（学習を除く）に対応。UI・OS・メディアに依存しない
//! （docs/rust-rewrite-plan.md §3）。学習（特徴量・IRLS・GBDT・Viterbi）は R1b、
//! サービス契約（interface）と実行ロジックは media/storage 側の R3/R4 の仕事。
//!
//! serde の形は C# の JSON と互換にする（technical-spec §4: 64bit 整数は文字列、
//! time_base は "num/den"、列挙は名前、null は省略、セッション DTO は PascalCase）。
//!
//! C# の `checked(...)`・`ArgumentException` 系の例外は panic で再現する
//! （`checked_add().expect()` / `assert!`）。例外を戻り値にしないのは
//! C# の呼び出し契約を写すため。

pub mod abstractions;
pub mod boundary;
pub mod capacity;
pub mod editing;
pub mod editor;
pub mod eligibility;
pub mod error;
pub mod export_plan;
pub mod identity;
pub mod index;
pub mod learning;
pub mod naming;
pub mod packets;
pub mod planning;
pub mod progress;
pub mod selector;
pub mod serde_util;
pub mod streams;
pub mod time;
pub mod verification;

pub use abstractions::{
    PacketIndexBuildOutcome, PlaybackDiagnostics, PlaybackPosition, PlaybackState, ProbeResult,
    RecordingListItem, ThumbnailBatchItem, ThumbnailBatchProgress, ThumbnailRequest,
    ThumbnailResult, WaveformData, WindowChromeState,
};
pub use boundary::SafeBoundarySet;
pub use capacity::{
    CapacityEstimator, ClipEstimate, Estimate, MANAGEMENT_PER_CLIP, MANAGEMENT_RATIO,
    WORKING_MINIMUM, WORKING_RATIO,
};
pub use editing::{
    ClipOrigin, ClipRangeSnapshot, ClipSet, CutRange, EditNotification, EditNotificationCode,
    EditResult, ReviewState,
};
pub use editor::{ClipListEditor, UNDO_LIMIT};
pub use eligibility::{EligibilityIssue, EligibilityResult, EligibilitySeverity};
pub use error::{ClipTrimError, Result};
pub use export_plan::{
    AudioTrackSelection, ExportClip, ExportPlan, ExportPlanBuilder, ExportPlanOptions,
    VideoSelection,
};
pub use identity::{SourceIdentity, Timestamp};
pub use index::PacketIndex;
pub use learning::{
    AutomationLevel, BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals,
    LearningStatus, SegmentGrid, SuggestedRange, SuggestionSet,
};
pub use naming::{ClipNaming, MAX_CLIP_NAME_LENGTH, MAX_FILE_NAME_LENGTH};
pub use packets::{PacketEntry, PacketFlags, PacketTrack};
pub use planning::CutPlanner;
pub use progress::{
    EditingSessionState, ExportClipProgress, ExportClipResult, ExportProgress, ExportRunResult,
    ExportStage, IndexProgress, SourceRemovalResult, StorageStatus, StrongVerificationState,
};
pub use streams::{AudioStreamInfo, StreamDescriptor, StreamKind, VideoStreamInfo};
pub use time::{MediaTime, TimeBase, format_clock, gcd, lcm, rescale};
pub use verification::{
    OutputReceipt, VerificationCheck, VerificationCheckCode, VerificationLevel, VerificationReport,
};
