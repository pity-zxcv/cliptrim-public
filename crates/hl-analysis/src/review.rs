//! キル候補の確認状態と、その sidecar 永続化。
//! GUI と MCP が同じ cache 実体キーへ同じ形式で読み書きするための共有部分。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::AnalysisEvent;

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

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::Confirmed => "confirmed",
            Self::Hold => "hold",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unreviewed" | "Unreviewed" => Some(Self::Unreviewed),
            "confirmed" | "Confirmed" => Some(Self::Confirmed),
            "hold" | "Hold" => Some(Self::Hold),
            "rejected" | "Rejected" => Some(Self::Rejected),
            _ => None,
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
    /// 利用者が直した表示・編集用の時刻。time は検出/追加時の同一性キーとして残す。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrected_time: Option<f64>,
    /// 素材内で一意の安定キー（種別・検出行・検出時刻）。同時刻の別候補を
    /// 個別に確認できるようにする（監査 hl#19）。時刻補正しても変えない。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// 候補の安定キー。種別・検出レーン・検出時刻（ミリ秒）から作り、
/// 選択・確認メタ・下書きで共有する。
pub fn kill_candidate_key(kind: &str, lane: Option<i64>, time_seconds: f64) -> String {
    let lane_text = lane
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_string());
    format!(
        "{kind}:{lane_text}:{}ms",
        (time_seconds * 1000.0).round() as i64
    )
}

impl KillCandidateMeta {
    pub fn effective_time(&self) -> f64 {
        self.corrected_time.unwrap_or(self.time)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillReviewStore {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<KillCandidateMeta>,
}

impl KillReviewStore {
    fn find_index(&self, time: f64, kind: &str, manual: bool) -> Option<usize> {
        self.candidates.iter().rposition(|candidate| {
            candidate.kind == kind
                && candidate.manual == manual
                && (candidate.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        })
    }

    pub fn meta_for(&self, time: f64, kind: &str, manual: bool) -> Option<&KillCandidateMeta> {
        self.find_index(time, kind, manual)
            .map(|index| &self.candidates[index])
    }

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

    pub fn effective_time_for(&self, time: f64, kind: &str, manual: bool) -> f64 {
        self.meta_for(time, kind, manual)
            .map(KillCandidateMeta::effective_time)
            .unwrap_or(time)
    }

    pub fn set_status(&mut self, time: f64, kind: &str, manual: bool, status: KillReviewStatus) {
        if let Some(index) = self.find_index(time, kind, manual) {
            self.candidates[index].status = status;
            return;
        }
        self.candidates.push(KillCandidateMeta {
            time,
            kind: kind.to_string(),
            status,
            manual,
            corrected_time: None,
            key: None,
        });
    }

    /// 検出候補の時刻を同一性キーを保ったまま補正する。
    pub fn correct_time(&mut self, time: f64, kind: &str, manual: bool, corrected: f64) -> bool {
        if !corrected.is_finite() || corrected < 0.0 {
            return false;
        }
        if let Some(index) = self.find_index(time, kind, manual) {
            self.candidates[index].corrected_time = Some(corrected);
            return true;
        }
        self.candidates.push(KillCandidateMeta {
            time,
            kind: kind.to_string(),
            status: KillReviewStatus::Unreviewed,
            manual,
            corrected_time: Some(corrected),
            key: None,
        });
        true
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
            corrected_time: None,
            key: None,
        });
        true
    }

    /// 安定キーでの参照。キー一致を優先し、キー無しの旧メタは
    /// 時刻・種別の対応が一意のときだけ引き継ぐ（監査 hl#19）。
    pub fn meta_for_keyed(
        &self,
        key: &str,
        time: f64,
        kind: &str,
        manual: bool,
    ) -> Option<&KillCandidateMeta> {
        if let Some(found) = self
            .candidates
            .iter()
            .find(|c| c.key.as_deref() == Some(key))
        {
            return Some(found);
        }
        let mut legacy = self.candidates.iter().filter(|c| {
            c.key.is_none()
                && c.kind == kind
                && c.manual == manual
                && (c.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        });
        match (legacy.next(), legacy.next()) {
            (Some(found), None) => Some(found),
            _ => None,
        }
    }

    pub fn status_for_keyed(
        &self,
        key: &str,
        time: f64,
        kind: &str,
        manual: bool,
    ) -> KillReviewStatus {
        self.meta_for_keyed(key, time, kind, manual)
            .map(|c| c.status)
            .unwrap_or_default()
    }

    /// 安定キーでの状態更新。旧メタを引き継ぐときはキーを刻んで以後の
    /// 衝突を解消する。
    pub fn set_status_keyed(
        &mut self,
        key: &str,
        time: f64,
        kind: &str,
        manual: bool,
        status: KillReviewStatus,
    ) {
        if let Some(index) = self
            .candidates
            .iter()
            .position(|c| c.key.as_deref() == Some(key))
        {
            self.candidates[index].status = status;
            return;
        }
        let mut legacy_matches = self.candidates.iter().enumerate().filter(|(_, c)| {
            c.key.is_none()
                && c.kind == kind
                && c.manual == manual
                && (c.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        });
        let unique_legacy = match (legacy_matches.next(), legacy_matches.next()) {
            (Some((index, _)), None) => Some(index),
            _ => None,
        };
        if let Some(index) = unique_legacy {
            self.candidates[index].status = status;
            self.candidates[index].key = Some(key.to_string());
            return;
        }
        self.candidates.push(KillCandidateMeta {
            time,
            kind: kind.to_string(),
            status,
            manual,
            corrected_time: None,
            key: Some(key.to_string()),
        });
    }

    /// 安定キーでの時刻補正。同一性キー（time/key）は変えない。
    pub fn correct_time_keyed(
        &mut self,
        key: &str,
        time: f64,
        kind: &str,
        manual: bool,
        corrected: f64,
    ) -> bool {
        if !corrected.is_finite() || corrected < 0.0 {
            return false;
        }
        if let Some(index) = self
            .candidates
            .iter()
            .position(|c| c.key.as_deref() == Some(key))
        {
            self.candidates[index].corrected_time = Some(corrected);
            return true;
        }
        let mut legacy_matches = self.candidates.iter().enumerate().filter(|(_, c)| {
            c.key.is_none()
                && c.kind == kind
                && c.manual == manual
                && (c.time - time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        });
        let unique_legacy = match (legacy_matches.next(), legacy_matches.next()) {
            (Some((index, _)), None) => Some(index),
            _ => None,
        };
        if let Some(index) = unique_legacy {
            self.candidates[index].corrected_time = Some(corrected);
            self.candidates[index].key = Some(key.to_string());
            return true;
        }
        self.candidates.push(KillCandidateMeta {
            time,
            kind: kind.to_string(),
            status: KillReviewStatus::Unreviewed,
            manual,
            corrected_time: Some(corrected),
            key: Some(key.to_string()),
        });
        true
    }

    pub fn manual_candidates(&self) -> impl Iterator<Item = &KillCandidateMeta> {
        self.candidates.iter().filter(|candidate| candidate.manual)
    }
}

pub const KILL_CONFIRMED_KIND: &str = "killConfirmed";
pub const KILL_FEED_GROUP_TOLERANCE_SECONDS: f64 = 0.08;

#[derive(Clone, Debug)]
pub struct KillEventGroupSummary<'a> {
    pub representative: &'a AnalysisEvent,
    pub events: Vec<&'a AnalysisEvent>,
    pub own: bool,
    pub confirmed: bool,
    pub importance_confidence: f64,
    pub cluster_size: usize,
}

pub fn is_own_kill_event(event: &AnalysisEvent) -> bool {
    event.kind == "ownKillCandidate"
        || event
            .details
            .get("ownKill")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
}

fn lane(event: &AnalysisEvent) -> Option<i64> {
    event.details.get("lane").and_then(|value| value.as_i64())
}

fn same_feed_line(a: &AnalysisEvent, b: &AnalysisEvent) -> bool {
    if (a.time - b.time).abs() > KILL_FEED_GROUP_TOLERANCE_SECONDS {
        return false;
    }
    match (lane(a), lane(b)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

fn representative_rank(event: &AnalysisEvent) -> u8 {
    match event.kind.as_str() {
        "ownKillCandidate" => 3,
        "killFeedLineCandidate" => 2,
        KILL_CONFIRMED_KIND => 1,
        _ => 0,
    }
}

/// GUI の候補行と同じ規則で、kill feed/own/confirmed の重複イベントを 1 候補へ畳む。
/// MCP と GUI が同じ候補列を自動下書きへ渡すための共有関数。
pub fn summarize_kill_events<'a>(events: &[&'a AnalysisEvent]) -> Vec<KillEventGroupSummary<'a>> {
    let mut sorted = events.to_vec();
    sorted.sort_by(|a, b| {
        a.time
            .total_cmp(&b.time)
            .then(lane(a).cmp(&lane(b)))
            .then(a.kind.cmp(&b.kind))
    });
    let mut groups: Vec<Vec<&AnalysisEvent>> = Vec::new();
    for event in sorted {
        let mut matching = None;
        for (index, group) in groups.iter().enumerate().rev() {
            let first = group[0];
            if event.time - first.time > KILL_FEED_GROUP_TOLERANCE_SECONDS {
                break;
            }
            if same_feed_line(first, event) {
                matching = Some(index);
                break;
            }
        }
        if let Some(index) = matching {
            groups[index].push(event);
        } else {
            groups.push(vec![event]);
        }
    }

    let mut summaries = groups
        .into_iter()
        .map(|group| {
            let representative = group
                .iter()
                .copied()
                .max_by(|a, b| {
                    representative_rank(a)
                        .cmp(&representative_rank(b))
                        .then(a.confidence.total_cmp(&b.confidence))
                })
                .expect("kill event group is not empty");
            let own = group.iter().any(|event| is_own_kill_event(event));
            let confirmed = group.iter().any(|event| event.kind == KILL_CONFIRMED_KIND);
            let semantic_confidence = group
                .iter()
                .filter(|event| event.kind != "killFeedLineCandidate")
                .map(|event| event.confidence)
                .fold(0.0_f64, f64::max);
            let importance_confidence = if semantic_confidence > 0.0 {
                semantic_confidence
            } else {
                representative.confidence
            };
            KillEventGroupSummary {
                representative,
                events: group,
                own,
                confirmed,
                importance_confidence,
                cluster_size: usize::from(own),
            }
        })
        .collect::<Vec<_>>();

    let own_times = summaries
        .iter()
        .filter(|summary| summary.own)
        .map(|summary| summary.representative.time)
        .collect::<Vec<_>>();
    for summary in &mut summaries {
        if !summary.own {
            continue;
        }
        summary.cluster_size = contiguous_cluster(
            &own_times,
            summary.representative.time,
            KILL_CLUSTER_GAP_SECONDS,
        )
        .map(|(first, last)| last + 1 - first)
        .unwrap_or(1);
    }
    summaries
}

/// GUI の行状態解決と同じく、グループ内で最初に見つかった未確認以外を採用する。
pub fn review_status_for_group(
    store: &KillReviewStore,
    summary: &KillEventGroupSummary<'_>,
) -> KillReviewStatus {
    summary
        .events
        .iter()
        .map(|event| store.status_for(event.time, &event.kind))
        .find(|status| *status != KillReviewStatus::Unreviewed)
        .unwrap_or_else(|| {
            store.status_for(summary.representative.time, &summary.representative.kind)
        })
}

/// 時刻順の候補列から、選択候補を含む連続クラスタを返す。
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

/// 候補の確認状態だけを持つ利用者メタのパス。解析本文を書き換えない。
pub fn review_meta_path(cache_path: &Path) -> PathBuf {
    let stem = cache_path
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "analysis".to_string());
    cache_path.with_file_name(format!("{stem}.user.json"))
}

pub fn load_kill_review(cache_path: &Path) -> KillReviewStore {
    if cache_path.as_os_str().is_empty() {
        return KillReviewStore::default();
    }
    let path = review_meta_path(cache_path);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_kill_review(cache_path: &Path, store: &KillReviewStore) -> Result<()> {
    let path = review_meta_path(cache_path);
    let json = serde_json::to_string_pretty(store)?;
    // 一時ファイル作成・同期・置換・後始末は共有の実装に統一（監査 hl#20）。
    cliptrim_storage::atomic_json::write_bytes(&path, json.as_bytes())
        .with_context(|| format!("候補メタを置けません: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_keeps_identity_and_effective_time() {
        let mut store = KillReviewStore::default();
        store.set_status(10.0, "ownKillCandidate", false, KillReviewStatus::Confirmed);
        assert!(store.correct_time(10.0, "ownKillCandidate", false, 10.25));
        let meta = store.meta_for(10.0, "ownKillCandidate", false).unwrap();
        assert_eq!(meta.time, 10.0);
        assert_eq!(meta.effective_time(), 10.25);
        assert_eq!(
            store.status_for(10.0, "ownKillCandidate"),
            KillReviewStatus::Confirmed
        );
    }

    #[test]
    fn review_sidecar_roundtrip() {
        let dir = std::env::temp_dir().join(format!("hl-review-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("analysis-test.json");
        let mut store = KillReviewStore::default();
        store.upsert_manual(4.5);
        save_kill_review(&cache, &store).unwrap();
        assert_eq!(load_kill_review(&cache), store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod keyed_tests {
    use super::*;

    #[test]
    fn simultaneous_lanes_are_independent() {
        // 同時刻・同種別でも検出レーンが違えば別の候補（監査 hl#19）。
        let mut store = KillReviewStore::default();
        let key_a = kill_candidate_key("killFeedLineCandidate", Some(1), 10.0);
        let key_b = kill_candidate_key("killFeedLineCandidate", Some(2), 10.0);
        assert_ne!(key_a, key_b);
        store.set_status_keyed(
            &key_a,
            10.0,
            "killFeedLineCandidate",
            false,
            KillReviewStatus::Rejected,
        );
        assert_eq!(
            store.status_for_keyed(&key_a, 10.0, "killFeedLineCandidate", false),
            KillReviewStatus::Rejected
        );
        // もう一方は影響を受けない。
        assert_eq!(
            store.status_for_keyed(&key_b, 10.0, "killFeedLineCandidate", false),
            KillReviewStatus::Unreviewed
        );
    }

    #[test]
    fn legacy_meta_is_adopted_only_when_unique() {
        let mut store = KillReviewStore::default();
        // キー無しの旧メタが 1 件だけなら引き継ぎ、キーを刻む。
        store.set_status(10.0, "ownKillCandidate", false, KillReviewStatus::Confirmed);
        let key = kill_candidate_key("ownKillCandidate", Some(2), 10.0);
        assert_eq!(
            store.status_for_keyed(&key, 10.0, "ownKillCandidate", false),
            KillReviewStatus::Confirmed
        );
        store.set_status_keyed(
            &key,
            10.0,
            "ownKillCandidate",
            false,
            KillReviewStatus::Hold,
        );
        let stamped = store
            .candidates
            .iter()
            .find(|c| c.key.as_deref() == Some(key.as_str()));
        assert!(
            stamped.is_some(),
            "legacy meta should be stamped with the key"
        );
        assert_eq!(store.candidates.len(), 1);

        // 同じ時刻・種別の旧メタが 2 件あるときは対応が一意でないので引き継がない。
        let mut ambiguous = KillReviewStore::default();
        ambiguous.candidates.push(KillCandidateMeta {
            time: 10.0,
            kind: "killFeedLineCandidate".into(),
            status: KillReviewStatus::Confirmed,
            manual: false,
            corrected_time: None,
            key: None,
        });
        ambiguous.candidates.push(KillCandidateMeta {
            time: 10.0,
            kind: "killFeedLineCandidate".into(),
            status: KillReviewStatus::Rejected,
            manual: false,
            corrected_time: None,
            key: None,
        });
        let key2 = kill_candidate_key("killFeedLineCandidate", Some(1), 10.0);
        assert_eq!(
            ambiguous.status_for_keyed(&key2, 10.0, "killFeedLineCandidate", false),
            KillReviewStatus::Unreviewed
        );
    }

    #[test]
    fn corrected_time_keeps_the_same_key() {
        let mut store = KillReviewStore::default();
        let key = kill_candidate_key("ownKillCandidate", Some(1), 10.0);
        store.set_status_keyed(
            &key,
            10.0,
            "ownKillCandidate",
            false,
            KillReviewStatus::Confirmed,
        );
        assert!(store.correct_time_keyed(&key, 10.0, "ownKillCandidate", false, 10.4));
        let meta = store
            .meta_for_keyed(&key, 10.0, "ownKillCandidate", false)
            .unwrap();
        assert_eq!(meta.effective_time(), 10.4);
        // 補正後もキーは変わらない。
        assert_eq!(meta.key.as_deref(), Some(key.as_str()));
        assert_eq!(meta.time, 10.0);
    }
}
