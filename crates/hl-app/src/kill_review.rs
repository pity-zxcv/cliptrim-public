//! キル候補の確認状態と近接クラスタ判定。GPUI へ依存しないので、
//! キャッシュメタの保存形式と編集操作の両方から同じ規則を使う。

use serde::{Deserialize, Serialize};

pub const KILL_REVIEW_TIME_TOLERANCE_SECONDS: f64 = 0.02;
pub const KILL_CLUSTER_GAP_SECONDS: f64 = 5.0;
pub const MANUAL_KILL_KIND: &str = "manualKill";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KillReviewStatus {
    #[default]
    Unreviewed,
    Confirmed,
    Hold,
    Rejected,
}

impl KillReviewStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unreviewed => "未確認",
            Self::Confirmed => "確認済み",
            Self::Hold => "保留",
            Self::Rejected => "却下",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillCandidateMeta {
    pub time: f64,
    pub kind: String,
    pub status: KillReviewStatus,
    #[serde(default)]
    pub manual: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillReviewStore {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<KillCandidateMeta>,
}

impl KillReviewStore {
    pub fn status_for(&self, time: f64, kind: &str) -> KillReviewStatus {
        self.candidates
            .iter()
            .rev()
            .find(|candidate| {
                candidate.kind == kind
                    && (candidate.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
            })
            .map(|candidate| candidate.status)
            .unwrap_or_default()
    }

    pub fn set_status(&mut self, time: f64, kind: &str, manual: bool, status: KillReviewStatus) {
        if let Some(candidate) = self.candidates.iter_mut().find(|candidate| {
            candidate.kind == kind
                && candidate.manual == manual
                && (candidate.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        }) {
            candidate.time = time;
            candidate.status = status;
            return;
        }
        self.candidates.push(KillCandidateMeta {
            time,
            kind: kind.to_string(),
            status,
            manual,
        });
    }

    /// 手動候補を足す。同じ時刻の手動候補が既にあるときは追加せず false。
    pub fn upsert_manual(&mut self, time: f64) -> bool {
        if self.candidates.iter().any(|candidate| {
            candidate.manual && (candidate.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        }) {
            return false;
        }
        self.candidates.push(KillCandidateMeta {
            time,
            kind: MANUAL_KILL_KIND.to_string(),
            status: KillReviewStatus::Unreviewed,
            manual: true,
        });
        true
    }

    pub fn manual_candidates(&self) -> impl Iterator<Item = &KillCandidateMeta> {
        self.candidates.iter().filter(|candidate| candidate.manual)
    }
}

/// 時刻順の候補列から、選択候補を含む連続クラスタを返す。
/// 戻り値は inclusive な index 範囲。gap を超える切れ目ではクラスタを分ける。
pub fn contiguous_cluster(
    sorted_times: &[f64],
    selected_time: f64,
    gap_seconds: f64,
) -> Option<(usize, usize)> {
    if sorted_times.is_empty() || gap_seconds < 0.0 {
        return None;
    }
    let selected = sorted_times
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (**a - selected_time)
                .abs()
                .total_cmp(&(**b - selected_time).abs())
        })?
        .0;
    let mut first = selected;
    while first > 0 && sorted_times[first] - sorted_times[first - 1] <= gap_seconds {
        first -= 1;
    }
    let mut last = selected;
    while last + 1 < sorted_times.len()
        && sorted_times[last + 1] - sorted_times[last] <= gap_seconds
    {
        last += 1;
    }
    Some((first, last))
}
