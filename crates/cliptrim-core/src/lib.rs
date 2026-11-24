//! cliptrim-core: 範囲・時刻（有理数）・パケット索引の要素・安全境界・録画の実体キー。
//!
//! C# の `src/ClipTrim.Core` に対応。UI・OS・メディアに依存しない
//! （docs/rust-rewrite-plan.md §3）。R0 では共有型だけを置く。
//! 保存計画（CutPlanner/ExportPlanBuilder）・学習（特徴量・IRLS・GBDT・Viterbi）・
//! 自動化ポリシーは R1 の仕事。
//!
//! serde の形は C# の JSON と互換にする（technical-spec §4: 64bit 整数は文字列、
//! time_base は "num/den"、列挙は名前、null は省略、セッション DTO は PascalCase）。

pub mod boundary;
pub mod editing;
pub mod eligibility;
pub mod error;
pub mod identity;
pub mod index;
pub mod learning;
pub mod packets;
pub mod progress;
pub mod serde_util;
pub mod streams;
pub mod time;

pub use boundary::SafeBoundarySet;
pub use editing::{
    ClipOrigin, ClipRangeSnapshot, ClipSet, CutRange, EditNotification, EditNotificationCode,
    EditResult, ReviewState,
};
pub use eligibility::{EligibilityIssue, EligibilityResult, EligibilitySeverity};
pub use error::{ClipTrimError, Result};
pub use identity::{SourceIdentity, Timestamp};
pub use index::PacketIndex;
pub use learning::{AutomationLevel, LearningStatus, SuggestedRange, SuggestionSet};
pub use packets::{PacketEntry, PacketFlags, PacketTrack};
pub use progress::{
    ExportClipProgress, ExportProgress, ExportStage, IndexProgress, SourceRemovalResult,
    StorageStatus, StrongVerificationState,
};
pub use streams::{AudioStreamInfo, StreamDescriptor, StreamKind, VideoStreamInfo};
pub use time::{MediaTime, TimeBase, format_clock, gcd, lcm, rescale};
