use serde::{Deserialize, Serialize};

use crate::model::AnalysisEvent;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedLabelDocument {
    pub schema_version: u32,
    pub media_file: String,
    pub media_root: String,
    pub events: Vec<KillfeedLabel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedLabel {
    pub time: f64,
    pub kind: String,
    #[serde(default)]
    pub certainty: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedEvaluationSetDocument {
    pub schema_version: u32,
    pub sets: Vec<KillfeedEvaluationSet>,
}

impl KillfeedEvaluationSetDocument {
    pub fn set(&self, name: &str) -> Option<&KillfeedEvaluationSet> {
        self.sets.iter().find(|set| set.name == name)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedEvaluationSet {
    pub name: String,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectionMetric {
    pub truth_count: usize,
    pub predicted_count: usize,
    pub true_positives: usize,
    pub false_positives: usize,
    pub false_negatives: usize,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    pub mean_time_error_seconds: f64,
    pub median_time_error_seconds: f64,
    pub max_time_error_seconds: f64,
    pub mean_signed_time_error_seconds: f64,
    #[serde(skip)]
    pub signed_time_errors_seconds: Vec<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedEvaluation {
    pub media_file: String,
    pub tolerance_seconds: f64,
    pub all_rows: DetectionMetric,
    pub own_kills: DetectionMetric,
    pub uncertain_row_count: usize,
    pub unscored_row_predictions: usize,
    pub unscored_own_kill_predictions: usize,
}

pub fn evaluate_killfeed(
    labels: &KillfeedLabelDocument,
    predictions: &[AnalysisEvent],
    tolerance_seconds: f64,
) -> KillfeedEvaluation {
    let all_truth = labels
        .events
        .iter()
        .filter(|label| !is_uncertain(label))
        .collect::<Vec<_>>();
    let uncertain_truth = labels
        .events
        .iter()
        .filter(|label| is_uncertain(label))
        .collect::<Vec<_>>();
    let all_predictions = predictions
        .iter()
        .filter(|event| event.kind == "killFeedLineCandidate")
        .collect::<Vec<_>>();
    let (all_predictions, unscored_row_predictions) =
        discard_uncertain_matches(&uncertain_truth, &all_predictions, tolerance_seconds);
    let own_truth = all_truth
        .iter()
        .copied()
        .filter(|label| label.kind == "ownKill")
        .collect::<Vec<_>>();
    let own_predictions = predictions
        .iter()
        .filter(|event| event.kind == "ownKillCandidate")
        .collect::<Vec<_>>();
    let (own_predictions, unscored_own_kill_predictions) =
        discard_uncertain_matches(&uncertain_truth, &own_predictions, tolerance_seconds);
    KillfeedEvaluation {
        media_file: labels.media_file.clone(),
        tolerance_seconds,
        all_rows: match_metric(&all_truth, &all_predictions, tolerance_seconds),
        own_kills: match_metric(&own_truth, &own_predictions, tolerance_seconds),
        uncertain_row_count: uncertain_truth.len(),
        unscored_row_predictions,
        unscored_own_kill_predictions,
    }
}

fn is_uncertain(label: &KillfeedLabel) -> bool {
    label.certainty.eq_ignore_ascii_case("uncertain")
}

fn discard_uncertain_matches<'a>(
    uncertain_truth: &[&KillfeedLabel],
    predictions: &[&'a AnalysisEvent],
    tolerance_seconds: f64,
) -> (Vec<&'a AnalysisEvent>, usize) {
    if uncertain_truth.is_empty() {
        return (predictions.to_vec(), 0);
    }
    let mut scored = Vec::new();
    let mut discarded = 0usize;
    for prediction in predictions {
        if uncertain_truth
            .iter()
            .any(|label| (prediction.time - label.time).abs() <= tolerance_seconds)
        {
            discarded += 1;
        } else {
            scored.push(*prediction);
        }
    }
    (scored, discarded)
}

fn match_metric(
    truth: &[&KillfeedLabel],
    predictions: &[&AnalysisEvent],
    tolerance_seconds: f64,
) -> DetectionMetric {
    let mut sorted_truth = truth.to_vec();
    sorted_truth.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut sorted_predictions = predictions.to_vec();
    sorted_predictions.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut used = vec![false; sorted_truth.len()];
    let mut true_positives = 0usize;
    let mut signed_time_errors = Vec::new();
    for prediction in &sorted_predictions {
        let mut best = None;
        let mut best_error = f64::INFINITY;
        for (index, label) in sorted_truth.iter().enumerate() {
            if used[index] {
                continue;
            }
            let error = (prediction.time - label.time).abs();
            if error <= tolerance_seconds && error < best_error {
                best = Some(index);
                best_error = error;
            }
        }
        if let Some(index) = best {
            used[index] = true;
            true_positives += 1;
            signed_time_errors.push(prediction.time - sorted_truth[index].time);
        }
    }
    let false_positives = sorted_predictions.len() - true_positives;
    let false_negatives = sorted_truth.len() - true_positives;
    let precision = if sorted_predictions.is_empty() {
        0.0
    } else {
        true_positives as f64 / sorted_predictions.len() as f64
    };
    let recall = if sorted_truth.is_empty() {
        0.0
    } else {
        true_positives as f64 / sorted_truth.len() as f64
    };
    let f1 = if precision + recall > 0.0 {
        2.0 * precision * recall / (precision + recall)
    } else {
        0.0
    };
    let mut metric = DetectionMetric {
        truth_count: sorted_truth.len(),
        predicted_count: sorted_predictions.len(),
        true_positives,
        false_positives,
        false_negatives,
        precision,
        recall,
        f1,
        mean_time_error_seconds: 0.0,
        median_time_error_seconds: 0.0,
        max_time_error_seconds: 0.0,
        mean_signed_time_error_seconds: 0.0,
        signed_time_errors_seconds: signed_time_errors,
    };
    finalize_time_errors(&mut metric);
    metric
}

fn finalize_time_errors(metric: &mut DetectionMetric) {
    if metric.signed_time_errors_seconds.is_empty() {
        return;
    }
    let count = metric.signed_time_errors_seconds.len() as f64;
    metric.mean_signed_time_error_seconds =
        metric.signed_time_errors_seconds.iter().sum::<f64>() / count;
    let mut absolute = metric
        .signed_time_errors_seconds
        .iter()
        .map(|value| value.abs())
        .collect::<Vec<_>>();
    absolute.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    metric.mean_time_error_seconds = absolute.iter().sum::<f64>() / count;
    metric.median_time_error_seconds = if absolute.len() % 2 == 1 {
        absolute[absolute.len() / 2]
    } else {
        (absolute[absolute.len() / 2 - 1] + absolute[absolute.len() / 2]) * 0.5
    };
    metric.max_time_error_seconds = absolute.last().copied().unwrap_or(0.0);
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioLabelDocument {
    pub schema_version: u32,
    pub media_file: String,
    pub media_root: String,
    #[serde(default)]
    pub label_method: String,
    #[serde(default)]
    pub evaluation_windows: Vec<AudioEvaluationWindow>,
    pub events: Vec<AudioLabel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioEvaluationWindow {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioLabel {
    pub time: f64,
    pub kind: String,
    #[serde(default)]
    pub certainty: String,
    #[serde(default)]
    pub audibility: Option<String>,
    #[serde(default)]
    pub hit_type: Option<String>,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioEventEvaluation {
    pub media_file: String,
    pub tolerance_seconds: f64,
    pub fire: DetectionMetric,
    pub hit: DetectionMetric,
    pub kill_confirm: DetectionMetric,
    pub masked_hit_recall: f64,
    pub masked_hit_count: usize,
    pub masked_hit_matches: usize,
    pub unmasked_hit_recall: f64,
    pub unmasked_hit_count: usize,
    pub unmasked_hit_matches: usize,
}

pub fn evaluate_audio_events(
    labels: &AudioLabelDocument,
    predictions: &[AnalysisEvent],
    tolerance_seconds: f64,
) -> AudioEventEvaluation {
    let in_window = |time: f64| {
        labels.evaluation_windows.is_empty()
            || labels
                .evaluation_windows
                .iter()
                .any(|window| time >= window.start && time <= window.end)
    };
    let truth = labels
        .events
        .iter()
        .filter(|label| in_window(label.time))
        .collect::<Vec<_>>();
    let acoustic_predictions = predictions
        .iter()
        .filter(|event| {
            in_window(event.time)
                && matches!(
                    event.kind.as_str(),
                    "fireCandidate" | "hitCandidate" | "killConfirmSoundCandidate"
                )
                && (event.kind == "fireCandidate" || event.confidence >= 0.50)
        })
        .collect::<Vec<_>>();
    let for_kind = |truth_kind: &str, prediction_kind: &str| {
        let truth_times = truth
            .iter()
            .filter(|label| label.kind == truth_kind)
            .map(|label| label.time)
            .collect::<Vec<_>>();
        let prediction_times = acoustic_predictions
            .iter()
            .filter(|event| event.kind == prediction_kind)
            .map(|event| event.time)
            .collect::<Vec<_>>();
        match_times(&truth_times, &prediction_times, tolerance_seconds)
    };
    let fire = for_kind("fire", "fireCandidate");
    let hit = for_kind("hit", "hitCandidate");
    let kill_confirm = for_kind("killConfirm", "killConfirmSoundCandidate");

    let hit_prediction_times = acoustic_predictions
        .iter()
        .filter(|event| event.kind == "hitCandidate")
        .map(|event| event.time)
        .collect::<Vec<_>>();
    let mut masked_count = 0usize;
    let mut masked_matches = 0usize;
    let mut unmasked_count = 0usize;
    let mut unmasked_matches = 0usize;
    for label in truth.iter().filter(|label| label.kind == "hit") {
        let matched = hit_prediction_times
            .iter()
            .any(|time| (time - label.time).abs() <= tolerance_seconds);
        if label.audibility.as_deref() == Some("maskedByFire") {
            masked_count += 1;
            masked_matches += usize::from(matched);
        } else {
            unmasked_count += 1;
            unmasked_matches += usize::from(matched);
        }
    }
    AudioEventEvaluation {
        media_file: labels.media_file.clone(),
        tolerance_seconds,
        fire,
        hit,
        kill_confirm,
        masked_hit_recall: ratio(masked_matches, masked_count),
        masked_hit_count: masked_count,
        masked_hit_matches: masked_matches,
        unmasked_hit_recall: ratio(unmasked_matches, unmasked_count),
        unmasked_hit_count: unmasked_count,
        unmasked_hit_matches: unmasked_matches,
    }
}

fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64
    }
}

fn match_times(truth: &[f64], predictions: &[f64], tolerance_seconds: f64) -> DetectionMetric {
    let mut sorted_truth = truth.to_vec();
    sorted_truth.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut sorted_predictions = predictions.to_vec();
    sorted_predictions.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut used = vec![false; sorted_truth.len()];
    let mut true_positives = 0usize;
    let mut signed_time_errors = Vec::new();
    for prediction in &sorted_predictions {
        let mut best = None;
        let mut best_error = f64::INFINITY;
        for (index, label) in sorted_truth.iter().enumerate() {
            if used[index] {
                continue;
            }
            let error = (*prediction - *label).abs();
            if error <= tolerance_seconds && error < best_error {
                best = Some(index);
                best_error = error;
            }
        }
        if let Some(index) = best {
            used[index] = true;
            true_positives += 1;
            signed_time_errors.push(*prediction - sorted_truth[index]);
        }
    }
    let false_positives = sorted_predictions.len() - true_positives;
    let false_negatives = sorted_truth.len() - true_positives;
    let precision = ratio(true_positives, sorted_predictions.len());
    let recall = ratio(true_positives, sorted_truth.len());
    let f1 = if precision + recall > 0.0 {
        2.0 * precision * recall / (precision + recall)
    } else {
        0.0
    };
    let mut metric = DetectionMetric {
        truth_count: sorted_truth.len(),
        predicted_count: sorted_predictions.len(),
        true_positives,
        false_positives,
        false_negatives,
        precision,
        recall,
        f1,
        mean_time_error_seconds: 0.0,
        median_time_error_seconds: 0.0,
        max_time_error_seconds: 0.0,
        mean_signed_time_error_seconds: 0.0,
        signed_time_errors_seconds: signed_time_errors,
    };
    finalize_time_errors(&mut metric);
    metric
}

pub fn summarize_audio_evaluations(evaluations: &[AudioEventEvaluation]) -> AudioEventEvaluation {
    fn sum_metric(metrics: Vec<DetectionMetric>) -> DetectionMetric {
        let mut total = DetectionMetric::default();
        for metric in metrics {
            accumulate(&mut total, metric);
        }
        finalize(&mut total);
        total
    }
    let masked_matches = evaluations
        .iter()
        .map(|e| e.masked_hit_matches)
        .sum::<usize>();
    let masked_count = evaluations
        .iter()
        .map(|e| e.masked_hit_count)
        .sum::<usize>();
    let unmasked_matches = evaluations
        .iter()
        .map(|e| e.unmasked_hit_matches)
        .sum::<usize>();
    let unmasked_count = evaluations
        .iter()
        .map(|e| e.unmasked_hit_count)
        .sum::<usize>();
    AudioEventEvaluation {
        media_file: "aggregate".into(),
        tolerance_seconds: evaluations
            .first()
            .map(|evaluation| evaluation.tolerance_seconds)
            .unwrap_or(0.05),
        fire: sum_metric(evaluations.iter().map(|e| e.fire.clone()).collect()),
        hit: sum_metric(evaluations.iter().map(|e| e.hit.clone()).collect()),
        kill_confirm: sum_metric(evaluations.iter().map(|e| e.kill_confirm.clone()).collect()),
        masked_hit_recall: ratio(masked_matches, masked_count),
        masked_hit_count: masked_count,
        masked_hit_matches: masked_matches,
        unmasked_hit_recall: ratio(unmasked_matches, unmasked_count),
        unmasked_hit_count: unmasked_count,
        unmasked_hit_matches: unmasked_matches,
    }
}

pub fn summarize_evaluations(evaluations: &[KillfeedEvaluation]) -> KillfeedEvaluation {
    let mut all = DetectionMetric::default();
    let mut own = DetectionMetric::default();
    for evaluation in evaluations {
        accumulate(&mut all, evaluation.all_rows.clone());
        accumulate(&mut own, evaluation.own_kills.clone());
    }
    finalize(&mut all);
    finalize(&mut own);
    KillfeedEvaluation {
        media_file: "aggregate".into(),
        tolerance_seconds: evaluations
            .first()
            .map(|evaluation| evaluation.tolerance_seconds)
            .unwrap_or(0.5),
        all_rows: all,
        own_kills: own,
        uncertain_row_count: evaluations
            .iter()
            .map(|evaluation| evaluation.uncertain_row_count)
            .sum(),
        unscored_row_predictions: evaluations
            .iter()
            .map(|evaluation| evaluation.unscored_row_predictions)
            .sum(),
        unscored_own_kill_predictions: evaluations
            .iter()
            .map(|evaluation| evaluation.unscored_own_kill_predictions)
            .sum(),
    }
}

fn accumulate(total: &mut DetectionMetric, metric: DetectionMetric) {
    total.truth_count += metric.truth_count;
    total.predicted_count += metric.predicted_count;
    total.true_positives += metric.true_positives;
    total.false_positives += metric.false_positives;
    total.false_negatives += metric.false_negatives;
    total
        .signed_time_errors_seconds
        .extend(metric.signed_time_errors_seconds);
}

fn finalize(metric: &mut DetectionMetric) {
    metric.precision = if metric.predicted_count == 0 {
        0.0
    } else {
        metric.true_positives as f64 / metric.predicted_count as f64
    };
    metric.recall = if metric.truth_count == 0 {
        0.0
    } else {
        metric.true_positives as f64 / metric.truth_count as f64
    };
    metric.f1 = if metric.precision + metric.recall > 0.0 {
        2.0 * metric.precision * metric.recall / (metric.precision + metric.recall)
    } else {
        0.0
    };
    finalize_time_errors(metric);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prediction(time: f64, kind: &str) -> AnalysisEvent {
        AnalysisEvent {
            time,
            kind: kind.into(),
            confidence: 0.5,
            evidence_frame_path: None,
            details: serde_json::Map::new(),
        }
    }

    #[test]
    fn duplicate_predictions_match_duplicate_labels_once() {
        let labels = KillfeedLabelDocument {
            schema_version: 1,
            media_file: "x.mp4".into(),
            media_root: "D:/obs".into(),
            events: vec![
                KillfeedLabel {
                    time: 10.0,
                    kind: "ownKill".into(),
                    certainty: String::new(),
                    note: String::new(),
                },
                KillfeedLabel {
                    time: 10.0,
                    kind: "ownKill".into(),
                    certainty: String::new(),
                    note: String::new(),
                },
            ],
        };
        let predictions = vec![
            prediction(10.2, "ownKillCandidate"),
            prediction(10.3, "ownKillCandidate"),
            prediction(10.4, "ownKillCandidate"),
        ];
        let evaluation = evaluate_killfeed(&labels, &predictions, 0.5);
        assert_eq!(evaluation.own_kills.true_positives, 2);
        assert_eq!(evaluation.own_kills.false_positives, 1);
        assert_eq!(evaluation.own_kills.false_negatives, 0);
    }

    fn label(time: f64, kind: &str, certainty: &str) -> KillfeedLabel {
        KillfeedLabel {
            time,
            kind: kind.into(),
            certainty: certainty.into(),
            note: String::new(),
        }
    }

    #[test]
    fn uncertain_rows_are_not_scored_as_hits_or_false_positives() {
        let labels = KillfeedLabelDocument {
            schema_version: 1,
            media_file: "x.mp4".into(),
            media_root: "D:/obs".into(),
            events: vec![
                label(10.0, "otherKill", ""),
                label(20.0, "otherKill", "uncertain"),
            ],
        };
        let predictions = vec![
            prediction(10.1, "killFeedLineCandidate"),
            prediction(20.1, "killFeedLineCandidate"),
            prediction(40.0, "killFeedLineCandidate"),
        ];
        let evaluation = evaluate_killfeed(&labels, &predictions, 0.5);
        assert_eq!(evaluation.all_rows.truth_count, 1);
        assert_eq!(evaluation.all_rows.predicted_count, 2);
        assert_eq!(evaluation.all_rows.true_positives, 1);
        assert_eq!(evaluation.all_rows.false_positives, 1);
        assert_eq!(evaluation.all_rows.false_negatives, 0);
        assert_eq!(evaluation.uncertain_row_count, 1);
        assert_eq!(evaluation.unscored_row_predictions, 1);
    }

    #[test]
    fn uncertain_rows_do_not_score_own_kill_predictions() {
        let labels = KillfeedLabelDocument {
            schema_version: 1,
            media_file: "x.mp4".into(),
            media_root: "D:/obs".into(),
            events: vec![
                label(10.0, "ownKill", ""),
                label(20.0, "ownKill", "uncertain"),
            ],
        };
        let predictions = vec![
            prediction(10.1, "ownKillCandidate"),
            prediction(20.1, "ownKillCandidate"),
            prediction(40.0, "ownKillCandidate"),
        ];
        let evaluation = evaluate_killfeed(&labels, &predictions, 0.5);
        assert_eq!(evaluation.own_kills.truth_count, 1);
        assert_eq!(evaluation.own_kills.predicted_count, 2);
        assert_eq!(evaluation.own_kills.true_positives, 1);
        assert_eq!(evaluation.own_kills.false_positives, 1);
        assert_eq!(evaluation.unscored_own_kill_predictions, 1);
    }

    #[test]
    fn evaluation_set_manifest_selects_named_set() {
        let manifest: KillfeedEvaluationSetDocument = serde_json::from_str(
            r#"{
                "schemaVersion": 1,
                "sets": [
                    { "name": "validation", "labels": ["a.json"] },
                    { "name": "holdout", "labels": ["b.json", "c.json"] }
                ]
            }"#,
        )
        .unwrap();
        assert!(manifest.set("missing").is_none());
        assert_eq!(
            manifest.set("holdout").map(|set| set.labels.as_slice()),
            Some(["b.json".to_string(), "c.json".to_string()].as_slice())
        );
    }

    #[test]
    fn legacy_label_json_without_certainty_still_loads() {
        let labels: KillfeedLabelDocument = serde_json::from_str(
            r#"{
                "schemaVersion": 1,
                "mediaFile": "x.mp4",
                "mediaRoot": "D:/obs",
                "events": [{ "time": 1.0, "kind": "otherKill" }]
            }"#,
        )
        .unwrap();
        assert_eq!(labels.events[0].certainty, "");
        assert_eq!(labels.events[0].note, "");
    }
}
