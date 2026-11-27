use crate::model::AnalysisEvent;
use crate::scaler::RgbFrame;

const X0: f64 = 0.74;
const X1: f64 = 1.0;
const LANES: [(f64, f64); 4] = [
    (0.113, 0.145),
    (0.149, 0.182),
    (0.185, 0.218),
    (0.221, 0.254),
];
const FP_BINS: usize = 24;

const GREEN: [i32; 3] = [102, 192, 167];
const RED: [i32; 3] = [239, 91, 84];
const YELLOW: [i32; 3] = [236, 231, 119];

pub struct KillfeedFrame<'a> {
    pub time: f64,
    pub frame: &'a RgbFrame,
}

#[derive(Clone)]
struct LaneObservation {
    active: bool,
    pair_active: bool,
    color_fraction: f64,
    pair_fraction: f64,
    dominant_fraction: f64,
    white_fraction: f64,
    coverage: f64,
    yellow_left_fraction: f64,
    yellow_right_fraction: f64,
    fingerprint: Vec<u8>,
}

pub fn detect_killfeed(frames: &[KillfeedFrame<'_>]) -> Vec<AnalysisEvent> {
    if frames.is_empty() {
        return Vec::new();
    }
    let observations = frames
        .iter()
        .map(|timed| {
            LANES
                .iter()
                .map(|lane| observe_lane(timed.frame, *lane))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut events = Vec::new();
    events.extend(detect_row_events(frames, &observations));
    events.extend(detect_own_kills(frames, &observations));
    events.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.kind.cmp(&b.kind))
    });
    events
}

fn detect_row_events(
    frames: &[KillfeedFrame<'_>],
    observations: &[Vec<LaneObservation>],
) -> Vec<AnalysisEvent> {
    let mut events = Vec::new();
    let mut last_lane_event = [-10.0f64; LANES.len()];
    for index in 1..frames.len() {
        let time = frames[index].time;
        for lane in 0..LANES.len() {
            let current = &observations[index][lane];
            let previous = &observations[index - 1][lane];
            if !current.active {
                continue;
            }
            let risen = !previous.active;
            let change = if previous.active {
                fingerprint_difference(&current.fingerprint, &previous.fingerprint)
            } else {
                0.0
            };
            let content_changed = previous.active && change > 0.42;
            if (!risen && !content_changed) || time - last_lane_event[lane] < 0.75 {
                continue;
            }
            if looks_like_upward_shift(observations, index, lane) {
                continue;
            }
            last_lane_event[lane] = time;
            let color_score = (current.color_fraction / 0.18).clamp(0.0, 1.0);
            let pair_score = (current.pair_fraction / 0.055).clamp(0.0, 1.0);
            let coverage_score = (current.coverage / 0.55).clamp(0.0, 1.0);
            let confidence =
                (0.42 + color_score * 0.24 + pair_score * 0.18 + coverage_score * 0.16)
                    .clamp(0.0, 0.94);
            let mut details = serde_json::Map::new();
            details.insert("lane".into(), (lane + 1).into());
            details.insert("colorFraction".into(), current.color_fraction.into());
            details.insert("pairFraction".into(), current.pair_fraction.into());
            details.insert(
                "dominantColorFraction".into(),
                current.dominant_fraction.into(),
            );
            details.insert("whiteFraction".into(), current.white_fraction.into());
            details.insert("horizontalCoverage".into(), current.coverage.into());
            details.insert("contentChange".into(), change.into());
            details.insert(
                "heuristic".into(),
                "killfeed row team-color shape + append-only lane tracking".into(),
            );
            events.push(AnalysisEvent {
                time,
                kind: "killFeedLineCandidate".into(),
                confidence,
                evidence_frame_path: None,
                details,
            });
        }
    }
    events
}

fn detect_own_kills(
    frames: &[KillfeedFrame<'_>],
    observations: &[Vec<LaneObservation>],
) -> Vec<AnalysisEvent> {
    let mut events = Vec::new();
    let mut last_lane_event = [-10.0f64; LANES.len()];
    let mut recent_fingerprints: Vec<(f64, Vec<u8>)> = Vec::new();
    for index in 1..frames.len() {
        for lane in 0..LANES.len() {
            let current = &observations[index][lane];
            let previous = &observations[index - 1][lane];
            if !is_own_kill_row(current)
                || is_own_kill_row(previous)
                || frames[index].time - last_lane_event[lane] < 1.0
                || looks_like_upward_shift(observations, index, lane)
            {
                continue;
            }
            let time = frames[index].time;
            recent_fingerprints.retain(|(seen_time, _)| time - *seen_time < 5.5);
            if recent_fingerprints.iter().any(|(_, fingerprint)| {
                fingerprint_difference(&current.fingerprint, fingerprint) < 0.45
            }) {
                continue;
            }
            recent_fingerprints.push((time, current.fingerprint.clone()));
            last_lane_event[lane] = time;
            let confidence = (0.58
                + (current.yellow_left_fraction / 0.025).clamp(0.0, 1.0) * 0.24
                + (current.pair_fraction / 0.055).clamp(0.0, 1.0) * 0.12)
                .clamp(0.0, 0.96);
            let mut details = serde_json::Map::new();
            details.insert("lane".into(), (lane + 1).into());
            details.insert(
                "yellowLeftFraction".into(),
                current.yellow_left_fraction.into(),
            );
            details.insert(
                "yellowRightFraction".into(),
                current.yellow_right_fraction.into(),
            );
            details.insert("pairFraction".into(), current.pair_fraction.into());
            details.insert(
                "heuristic".into(),
                "yellow self-involvement border on attacker side of a two-team killfeed row".into(),
            );
            events.push(AnalysisEvent {
                time: frames[index].time,
                kind: "ownKillCandidate".into(),
                confidence,
                evidence_frame_path: None,
                details,
            });
        }
    }
    events
}

fn is_own_kill_row(lane: &LaneObservation) -> bool {
    lane.pair_active
        && lane.yellow_left_fraction > 0.008
        && lane.yellow_left_fraction > lane.yellow_right_fraction * 1.7
}

fn looks_like_upward_shift(
    observations: &[Vec<LaneObservation>],
    index: usize,
    lane: usize,
) -> bool {
    if index == 0 || lane + 1 >= LANES.len() {
        return false;
    }
    let current = &observations[index][lane];
    for (_below, previous_below) in observations[index - 1].iter().enumerate().skip(lane + 1) {
        if !previous_below.active {
            continue;
        }
        let difference = fingerprint_difference(&current.fingerprint, &previous_below.fingerprint);
        if difference < 0.34 {
            return true;
        }
    }
    false
}

fn fingerprint_difference(a: &[u8], b: &[u8]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) - f64::from(*y))
        .map(f64::abs)
        .sum::<f64>()
        / a.len() as f64
}

fn observe_lane(frame: &RgbFrame, lane: (f64, f64)) -> LaneObservation {
    let frame_width = frame.width as usize;
    let frame_height = frame.height as usize;
    let x0 = (X0 * frame_width as f64).floor() as usize;
    let x1 = ((X1 * frame_width as f64).ceil() as usize).min(frame_width);
    let y0 = (lane.0 * frame_height as f64).round() as usize;
    let y1 = ((lane.1 * frame_height as f64).round() as usize).min(frame_height);
    let width = x1.saturating_sub(x0);
    let height = y1.saturating_sub(y0);
    if width < 8 || height < 3 {
        return empty_observation();
    }
    let mut green = 0usize;
    let mut red = 0usize;
    let mut yellow_left = 0usize;
    let mut yellow_right = 0usize;
    let mut white = 0usize;
    let mut bin_counts = vec![[0usize; 4]; FP_BINS];
    let mut occupied_bins = [0usize; FP_BINS];
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = frame.pixel(x, y);
            let class = classify(pixel);
            if class == 0 {
                continue;
            }
            let bin = ((x - x0) * FP_BINS / width).min(FP_BINS - 1);
            bin_counts[bin][class - 1] += 1;
            match class {
                1 => green += 1,
                2 => red += 1,
                3 => {
                    let relative = (x - x0) as f64 / width as f64;
                    if relative < 0.45 {
                        yellow_left += 1;
                    } else if relative > 0.55 {
                        yellow_right += 1;
                    }
                }
                4 => white += 1,
                _ => {}
            }
            if class == 1 || class == 2 {
                occupied_bins[bin] += 1;
            }
        }
    }
    let area = width * height;
    let green_fraction = green as f64 / area as f64;
    let red_fraction = red as f64 / area as f64;
    let color_fraction = green_fraction + red_fraction;
    let pair_fraction = green_fraction.min(red_fraction);
    let dominant_fraction = green_fraction.max(red_fraction);
    let white_fraction = white as f64 / area as f64;
    let occupied = occupied_bins
        .iter()
        .filter(|count| **count >= (height / 5).max(1))
        .count();
    let coverage = occupied as f64 / FP_BINS as f64;
    let pair_active = pair_fraction > 0.014 && color_fraction > 0.060 && coverage > 0.22;
    let mono_active = dominant_fraction > 0.085
        && color_fraction > 0.11
        && white_fraction > 0.006
        && coverage > 0.28;
    let mut fingerprint = vec![0u8; FP_BINS * 4];
    for bin in 0..FP_BINS {
        for class in 0..4 {
            let scaled = bin_counts[bin][class] as f64 / height as f64 * 12.0;
            fingerprint[bin * 4 + class] = scaled.round().clamp(0.0, 15.0) as u8;
        }
    }
    LaneObservation {
        active: pair_active || mono_active,
        pair_active,
        color_fraction,
        pair_fraction,
        dominant_fraction,
        white_fraction,
        coverage,
        yellow_left_fraction: yellow_left as f64 / area as f64,
        yellow_right_fraction: yellow_right as f64 / area as f64,
        fingerprint,
    }
}

fn empty_observation() -> LaneObservation {
    LaneObservation {
        active: false,
        pair_active: false,
        color_fraction: 0.0,
        pair_fraction: 0.0,
        dominant_fraction: 0.0,
        white_fraction: 0.0,
        coverage: 0.0,
        yellow_left_fraction: 0.0,
        yellow_right_fraction: 0.0,
        fingerprint: vec![0; FP_BINS * 4],
    }
}

fn classify(pixel: [u8; 3]) -> usize {
    if near(pixel, YELLOW, 34.0) {
        return 3;
    }
    if near(pixel, GREEN, 30.0) {
        return 1;
    }
    if near(pixel, RED, 30.0) {
        return 2;
    }
    let r = i32::from(pixel[0]);
    let g = i32::from(pixel[1]);
    let b = i32::from(pixel[2]);
    if r > 218 && g > 218 && b > 218 && (r.max(g).max(b) - r.min(g).min(b)) < 24 {
        return 4;
    }
    0
}

fn near(pixel: [u8; 3], target: [i32; 3], tolerance: f64) -> bool {
    let distance = (0..3)
        .map(|index| {
            let delta = i32::from(pixel[index]) - target[index];
            delta * delta
        })
        .sum::<i32>() as f64;
    distance.sqrt() <= tolerance
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_difference_is_normalized() {
        assert_eq!(fingerprint_difference(&[0, 2], &[0, 4]), 1.0);
    }

    #[test]
    fn yellow_border_classifier_requires_two_team_row() {
        let mut lane = empty_observation();
        lane.pair_active = true;
        lane.yellow_left_fraction = 0.01;
        lane.yellow_right_fraction = 0.001;
        assert!(is_own_kill_row(&lane));
        lane.pair_active = false;
        assert!(!is_own_kill_row(&lane));
    }
}
