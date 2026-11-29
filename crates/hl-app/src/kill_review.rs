//! GUI/MCP 共通のキル候補確認状態。実体は hl-analysis::review。

pub use hl_analysis::{
    KILL_CLUSTER_GAP_SECONDS, KILL_REVIEW_TIME_TOLERANCE_SECONDS, KillCandidateMeta,
    KillReviewStatus, KillReviewStore, MANUAL_KILL_KIND, contiguous_cluster,
};
