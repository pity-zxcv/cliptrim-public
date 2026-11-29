use hl_analysis::AnalysisEvent;

use crate::kill_review::KillReviewStatus;

pub(in crate::app) const KILL_CONFIRMED_KIND: &str = hl_analysis::KILL_CONFIRMED_KIND;
/// 自キルの黄色枠票がそろった候補と、利用者へ判断を委ねる候補を分ける帯。
/// 6 本評価では strong な TP が 0.84 以上、弱い TP が 0.73 以下に出たため、
/// 自動側へ寄せるのは 0.80 以上だけにする。検出側の採否ではなく表示帯。
pub(in crate::app) const HIGH_CONFIDENCE_OWN_KILL: f64 = 0.80;

pub(in crate::app) type KillEventGroupSummary<'a> = hl_analysis::KillEventGroupSummary<'a>;

pub(in crate::app) fn is_kill_row_event(event: &AnalysisEvent) -> bool {
    hl_analysis::is_kill_event(&event.kind) || event.kind == KILL_CONFIRMED_KIND
}

pub(in crate::app) fn summarize_kill_events<'a>(
    events: &[&'a AnalysisEvent],
) -> Vec<KillEventGroupSummary<'a>> {
    hl_analysis::summarize_kill_events(events)
}

pub(in crate::app) fn needs_review_lane(row: &KillCandidateRowLike) -> bool {
    !row.manual
        && row.own
        && row.status == KillReviewStatus::Unreviewed
        && row.confidence < HIGH_CONFIDENCE_OWN_KILL
}

/// UI 行のうち salvage 判定に必要な最小情報。rows モジュールの試験からは
/// GPUI 側の KillCandidateRow へ依存せずに同じ規則を検査する。
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct KillCandidateRowLike {
    pub own: bool,
    pub confidence: f64,
    pub status: KillReviewStatus,
    pub manual: bool,
}

pub(in crate::app) fn kill_sort_weight(summary: &KillEventGroupSummary<'_>) -> f64 {
    (summary.importance_confidence
        + if summary.own { 0.45 } else { 0.0 }
        + match summary.cluster_size {
            0 | 1 => 0.0,
            2 => 0.22,
            3 | 4 => 0.38,
            _ => 0.55,
        }
        + if summary.confirmed { 0.08 } else { 0.0 })
    .min(1.99)
}

pub(in crate::app) fn kill_row_label(manual: bool, own: bool, cluster_size: usize) -> &'static str {
    if manual {
        "手動"
    } else if own && cluster_size >= 5 {
        "エース"
    } else if own && cluster_size >= 2 {
        "連続"
    } else if own {
        "自分"
    } else {
        "キル"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(
        time: f64,
        kind: &str,
        lane: Option<i64>,
        confidence: f64,
        own_detail: bool,
    ) -> AnalysisEvent {
        let mut details = serde_json::Map::new();
        if let Some(lane) = lane {
            details.insert("lane".into(), lane.into());
        }
        if own_detail {
            details.insert("ownKill".into(), true.into());
        }
        AnalysisEvent {
            time,
            kind: kind.into(),
            confidence,
            evidence_frame_path: None,
            details,
        }
    }

    #[test]
    fn feed_own_and_confirmed_events_on_one_line_become_one_row() {
        let feed = event(10.0, "killFeedLineCandidate", Some(2), 0.94, false);
        let own = event(10.0, "ownKillCandidate", Some(2), 0.86, false);
        let confirmed = event(10.0, KILL_CONFIRMED_KIND, Some(2), 0.81, true);
        let events = [&feed, &own, &confirmed];
        let rows = summarize_kill_events(&events);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].own);
        assert!(rows[0].confirmed);
        assert_eq!(rows[0].representative.kind, "ownKillCandidate");
        assert_eq!(rows[0].cluster_size, 1);
    }

    #[test]
    fn simultaneous_rows_in_different_lanes_stay_separate() {
        let first = event(10.0, "killFeedLineCandidate", Some(1), 0.94, false);
        let second = event(10.0, "killFeedLineCandidate", Some(2), 0.94, false);
        let events = [&first, &second];
        assert_eq!(summarize_kill_events(&events).len(), 2);
    }

    #[test]
    fn close_events_on_the_same_lane_become_one_row() {
        let first = event(10.0, "killFeedLineCandidate", Some(2), 0.94, false);
        let second = event(10.07, "killFeedLineCandidate", Some(2), 0.91, false);
        let events = [&first, &second];
        assert_eq!(summarize_kill_events(&events).len(), 1);
    }

    #[test]
    fn own_multi_kill_weight_outranks_single_own_and_other_rows() {
        let other = event(10.0, "killFeedLineCandidate", Some(1), 0.94, false);
        let single_own = event(20.0, "ownKillCandidate", Some(1), 0.9, false);
        let multi_a = event(30.0, "ownKillCandidate", Some(1), 0.9, false);
        let multi_b = event(32.0, "ownKillCandidate", Some(2), 0.9, false);
        let events = [&other, &single_own, &multi_a, &multi_b];
        let rows = summarize_kill_events(&events);
        let weight = |time: f64| {
            rows.iter()
                .find(|row| row.representative.time == time)
                .map(kill_sort_weight)
                .unwrap()
        };
        assert!(weight(30.0) > weight(20.0));
        assert!(weight(20.0) > weight(10.0));
        assert_eq!(
            rows.iter()
                .find(|row| row.representative.time == 30.0)
                .unwrap()
                .cluster_size,
            2
        );
    }

    #[test]
    fn mid_confidence_unreviewed_own_rows_use_review_lane() {
        let row = KillCandidateRowLike {
            own: true,
            confidence: HIGH_CONFIDENCE_OWN_KILL - 0.01,
            status: KillReviewStatus::Unreviewed,
            manual: false,
        };
        assert!(needs_review_lane(&row));
        assert!(!needs_review_lane(&KillCandidateRowLike {
            confidence: HIGH_CONFIDENCE_OWN_KILL,
            ..row
        }));
        assert!(!needs_review_lane(&KillCandidateRowLike {
            status: KillReviewStatus::Confirmed,
            ..row
        }));
        assert!(!needs_review_lane(&KillCandidateRowLike {
            own: false,
            ..row
        }));
        assert!(!needs_review_lane(&KillCandidateRowLike {
            manual: true,
            ..row
        }));
    }

    #[test]
    fn labels_expose_own_multi_and_ace_rows() {
        assert_eq!(kill_row_label(false, false, 0), "キル");
        assert_eq!(kill_row_label(false, true, 1), "自分");
        assert_eq!(kill_row_label(false, true, 2), "連続");
        assert_eq!(kill_row_label(false, true, 5), "エース");
        assert_eq!(kill_row_label(true, true, 1), "手動");
    }
}
