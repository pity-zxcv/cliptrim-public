// phase3f 由来のキルフィード tracker を使う既定経路。ROI 入力へだけ座標・画素数を写す。
// ここでは 6 本 validation を通った既定動作の修正だけを保ち、未採用の構造変更や閾値変更は killfeed.rs 側の opt-in 実験へ残す。

use crate::model::{AnalysisEvent, NormalizedRoi};
use crate::scaler::RgbFrame;

const X0: f64 = 0.66;
const X1: f64 = 1.0;
const LANES: [(f64, f64); 5] = [
    (0.088, 0.123),
    (0.125, 0.160),
    (0.162, 0.197),
    (0.199, 0.234),
    (0.236, 0.271),
];
const FP_BINS: usize = 32;
const MATCH_THRESHOLD: f32 = 0.90;

const GREEN: [i32; 3] = [102, 192, 167];
const RED: [i32; 3] = [239, 91, 84];
const YELLOW: [i32; 3] = [236, 231, 119];

pub struct KillfeedFrame<'a> {
    pub time: f64,
    pub frame: &'a RgbFrame,
    pub source_rect: NormalizedRoi,
}

#[derive(Clone)]
struct LaneObservation {
    active: bool,
    green: usize,
    red: usize,
    white: usize,
    strong_columns: usize,
    pair: usize,
    left_edge_count: usize,
    right_half_fraction: f64,
    yellow_count: usize,
    yellow_peak: usize,
    yellow_concentration: f64,
    yellow_local_count: usize,
    yellow_relative_x: f64,
    yellow_vertical_run: usize,
    yellow_edge: bool,
    yellow_left: bool,
    fingerprint: Vec<f32>,
}

#[derive(Clone)]
struct RowTrack {
    id: usize,
    first_time: f64,
    first_index: usize,
    first_lane: usize,
    lane: usize,
    last_index: usize,
    fingerprint: Vec<f32>,
    best_fingerprint: Vec<f32>,
    last_observation_fingerprint: Vec<f32>,
    best_team_score: usize,
    count: usize,
    left_votes: usize,
    right_votes: usize,
    strong_left_votes: usize,
    strong_right_votes: usize,
    first: LaneObservation,
    own_kill_time: Option<f64>,
    rescue_window_frames: usize,
}

fn is_fragmented_duplicate(
    track: &RowTrack,
    earlier: &RowTrack,
    max_track_age_frames: usize,
) -> bool {
    let expired_identity =
        earlier.last_index.saturating_sub(earlier.first_index) >= max_track_age_frames;
    !expired_identity
        && track.first_index > earlier.first_index
        && track.first_index <= earlier.last_index + 2
        && track.first_lane < earlier.first_lane
        && fingerprint_difference(&track.best_fingerprint, &earlier.best_fingerprint) < 1.15
}

fn yellow_border_edge(row: &LaneObservation, allow_vertical_run_rescue: bool) -> bool {
    row.yellow_edge
        || (allow_vertical_run_rescue
            && row.yellow_count >= 10
            && row.yellow_local_count >= 5
            && row.yellow_vertical_run >= 3)
}

impl RowTrack {
    fn new(
        id: usize,
        lane: usize,
        row: &LaneObservation,
        time: f64,
        index: usize,
        rescue_window_frames: usize,
    ) -> Self {
        Self {
            id,
            first_time: time,
            first_index: index,
            first_lane: lane,
            lane,
            last_index: index,
            fingerprint: row.fingerprint.clone(),
            best_fingerprint: row.fingerprint.clone(),
            last_observation_fingerprint: row.fingerprint.clone(),
            best_team_score: row.green + row.red,
            count: 1,
            left_votes: usize::from(yellow_border_edge(row, true) && row.yellow_left),
            right_votes: usize::from(yellow_border_edge(row, true) && !row.yellow_left),
            strong_left_votes: usize::from(
                yellow_border_edge(row, true)
                    && row.yellow_left
                    && ((row.yellow_peak >= 5 && row.yellow_count >= 10)
                        || row.yellow_local_count >= 8),
            ),
            strong_right_votes: usize::from(
                yellow_border_edge(row, true)
                    && !row.yellow_left
                    && ((row.yellow_peak >= 5 && row.yellow_count >= 10)
                        || row.yellow_local_count >= 8),
            ),
            first: row.clone(),
            own_kill_time: (lane + 1 < LANES.len()).then_some(time),
            rescue_window_frames,
        }
    }

    fn update(&mut self, lane: usize, row: &LaneObservation, index: usize, time: f64) {
        if self.own_kill_time.is_none() && lane + 3 <= LANES.len() {
            self.own_kill_time = Some(time);
        }
        for (current, incoming) in self.fingerprint.iter_mut().zip(&row.fingerprint) {
            *current = *current * 0.75 + *incoming * 0.25;
        }
        let team_score = row.green + row.red;
        if team_score > self.best_team_score {
            self.best_team_score = team_score;
            self.best_fingerprint = row.fingerprint.clone();
        }
        self.last_index = index;
        self.lane = lane;
        self.count += 1;
        let allow_rescue = index.saturating_sub(self.first_index) < self.rescue_window_frames;
        let yellow_edge = yellow_border_edge(row, allow_rescue);
        if yellow_edge && row.yellow_left {
            self.left_votes += 1;
        }
        if yellow_edge && !row.yellow_left {
            self.right_votes += 1;
        }
        if yellow_edge
            && row.yellow_left
            && ((row.yellow_peak >= 5 && row.yellow_count >= 10) || row.yellow_local_count >= 8)
        {
            self.strong_left_votes += 1;
        }
        if yellow_edge
            && !row.yellow_left
            && ((row.yellow_peak >= 5 && row.yellow_count >= 10) || row.yellow_local_count >= 8)
        {
            self.strong_right_votes += 1;
        }
        self.last_observation_fingerprint = row.fingerprint.clone();
    }

    fn is_own_kill(&self) -> bool {
        ((self.left_votes >= 2 && self.left_votes * 2 >= self.count) || self.strong_left_votes >= 4)
            && self.left_votes > self.right_votes
    }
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
                .enumerate()
                .map(|(lane_index, lane)| {
                    observe_lane(timed.frame, *lane, lane_index, timed.source_rect)
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let frame_delta = frames
        .windows(2)
        .map(|pair| pair[1].time - pair[0].time)
        .filter(|delta| *delta > 0.0)
        .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap_or(0.5);
    let memory_frames = (1.5 / frame_delta).ceil().max(1.0) as usize;
    let confirm_frames = (0.75 / frame_delta).ceil().max(2.0) as usize;
    let max_track_age_frames = (8.0 / frame_delta).ceil().max(1.0) as usize;
    let rescue_window_frames = (2.0 / frame_delta).ceil().max(1.0) as usize;
    let tracks = track_rows(
        frames,
        &observations,
        memory_frames,
        max_track_age_frames,
        rescue_window_frames,
    );
    let confirmed = tracks
        .iter()
        .filter(|track| track.count >= confirm_frames)
        .collect::<Vec<_>>();
    let mut events = Vec::new();
    for (position, track) in confirmed.iter().enumerate() {
        let fragmented_duplicate = confirmed[..position]
            .iter()
            .any(|earlier| is_fragmented_duplicate(track, earlier, max_track_age_frames));
        if fragmented_duplicate {
            continue;
        }
        events.push(track.row_event());
        if track.is_own_kill() {
            events.push(track.own_kill_event());
        }
    }
    events.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.kind.cmp(&b.kind))
    });
    events
}

impl RowTrack {
    fn row_event(&self) -> AnalysisEvent {
        let first = &self.first;
        let color_score = ((first.green + first.red) as f64 / 240.0).clamp(0.0, 1.0);
        let pair_score = (first.pair as f64 / 70.0).clamp(0.0, 1.0);
        let shape_score = (first.strong_columns as f64 / 34.0).clamp(0.0, 1.0);
        let confidence =
            (0.48 + color_score * 0.18 + pair_score * 0.16 + shape_score * 0.14).clamp(0.0, 0.94);
        let mut details = serde_json::Map::new();
        details.insert("lane".into(), (self.first_lane + 1).into());
        details.insert("trackingFrames".into(), self.count.into());
        details.insert("greenPixels".into(), first.green.into());
        details.insert("redPixels".into(), first.red.into());
        details.insert("whitePixels".into(), first.white.into());
        details.insert("strongColumns".into(), first.strong_columns.into());
        details.insert("rightHalfFraction".into(), first.right_half_fraction.into());
        details.insert("leftEdgePixels".into(), first.left_edge_count.into());
        details.insert(
            "heuristic".into(),
            "right-aligned killfeed row segmentation + ordered fingerprint tracking".into(),
        );
        AnalysisEvent {
            time: self.first_time,
            kind: "killFeedLineCandidate".into(),
            confidence,
            evidence_frame_path: None,
            details,
        }
    }

    fn own_kill_event(&self) -> AnalysisEvent {
        let first = &self.first;
        let confidence = (0.62
            + (self.strong_left_votes as f64 / self.count.max(1) as f64).clamp(0.0, 1.0) * 0.22
            + (first.yellow_concentration).clamp(0.0, 1.0) * 0.10)
            .clamp(0.0, 0.96);
        let mut details = serde_json::Map::new();
        details.insert("lane".into(), (self.first_lane + 1).into());
        details.insert("trackingFrames".into(), self.count.into());
        details.insert("yellowLeftVotes".into(), self.left_votes.into());
        details.insert("yellowRightVotes".into(), self.right_votes.into());
        details.insert(
            "strongYellowLeftVotes".into(),
            self.strong_left_votes.into(),
        );
        details.insert(
            "strongYellowRightVotes".into(),
            self.strong_right_votes.into(),
        );
        details.insert("yellowPixels".into(), first.yellow_count.into());
        details.insert("yellowPeak".into(), first.yellow_peak.into());
        details.insert("yellowLocalCount".into(), first.yellow_local_count.into());
        details.insert(
            "yellowConcentration".into(),
            first.yellow_concentration.into(),
        );
        details.insert("yellowRelativeX".into(), first.yellow_relative_x.into());
        details.insert(
        "heuristic".into(),
        "multi-frame concentrated yellow border vote on the attacker side of a tracked killfeed row".into(),
    );
        AnalysisEvent {
            time: self.own_kill_time.unwrap_or(self.first_time),
            kind: "ownKillCandidate".into(),
            confidence,
            evidence_frame_path: None,
            details,
        }
    }
}

fn track_rows(
    frames: &[KillfeedFrame<'_>],
    observations: &[Vec<LaneObservation>],
    memory_frames: usize,
    max_track_age_frames: usize,
    rescue_window_frames: usize,
) -> Vec<RowTrack> {
    let mut tracks: Vec<RowTrack> = Vec::new();
    let mut next_id = 0usize;
    for index in 0..frames.len() {
        let rows = observations[index]
            .iter()
            .enumerate()
            .filter(|(_, row)| row.active)
            .collect::<Vec<_>>();
        let mut recent_owned = tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| index.saturating_sub(track.last_index) <= memory_frames)
            .map(|(track_index, track)| (track_index, track.clone()))
            .collect::<Vec<_>>();
        recent_owned.sort_by_key(|(_, track)| (track.lane, track.first_index, track.id));
        let recent_refs = recent_owned
            .iter()
            .map(|(track_index, track)| (*track_index, track))
            .collect::<Vec<_>>();
        let matches = align_tracks(&recent_refs, &rows, index, max_track_age_frames);
        let mut matched_rows = vec![false; rows.len()];
        for (row_position, track_position) in matches {
            let (lane, row) = rows[row_position];
            let track_index = recent_owned[track_position].0;
            tracks[track_index].update(lane, row, index, frames[index].time);
            matched_rows[row_position] = true;
        }
        let mut matched_existing_below = false;
        for row_position in (0..rows.len()).rev() {
            if matched_rows[row_position] {
                matched_existing_below = true;
                continue;
            }
            if matched_existing_below {
                continue;
            }
            let (lane, row) = rows[row_position];
            tracks.push(RowTrack::new(
                next_id,
                lane,
                row,
                frames[index].time,
                index,
                rescue_window_frames,
            ));
            next_id += 1;
        }
    }
    tracks
}

fn align_tracks(
    tracks: &[(usize, &RowTrack)],
    rows: &[(usize, &LaneObservation)],
    index: usize,
    max_track_age_frames: usize,
) -> Vec<(usize, usize)> {
    let n = tracks.len();
    let m = rows.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    let mut weights = vec![vec![0.0f32; m]; n];
    for (track_index, (_, track)) in tracks.iter().enumerate() {
        if index.saturating_sub(track.first_index) > max_track_age_frames {
            continue;
        }
        for (row_index, (_, row)) in rows.iter().enumerate() {
            let difference = fingerprint_difference(&track.fingerprint, &row.fingerprint).min(
                fingerprint_difference(&track.best_fingerprint, &row.fingerprint),
            );
            let row_lane = rows[row_index].0;
            if row_lane > track.lane {
                continue;
            }
            if index.saturating_sub(track.last_index) >= 3
                && fingerprint_difference(&track.last_observation_fingerprint, &row.fingerprint)
                    >= MATCH_THRESHOLD
            {
                continue;
            }
            let threshold = if track.count <= 3 {
                1.25
            } else {
                MATCH_THRESHOLD
            };
            if difference < threshold {
                weights[track_index][row_index] = (threshold - difference) / threshold + 0.05;
            }
        }
    }
    let mut dp = vec![vec![0.0f32; m + 1]; n + 1];
    let mut choice = vec![vec![0u8; m + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=m {
            let mut best = dp[i - 1][j];
            let mut selected = 2u8;
            if dp[i][j - 1] > best {
                best = dp[i][j - 1];
                selected = 3;
            }
            let match_score = dp[i - 1][j - 1] + weights[i - 1][j - 1];
            if weights[i - 1][j - 1] > 0.0 && match_score > best {
                best = match_score;
                selected = 1;
            }
            dp[i][j] = best;
            choice[i][j] = selected;
        }
    }
    let mut matches = Vec::new();
    let mut i = n;
    let mut j = m;
    while i > 0 && j > 0 {
        match choice[i][j] {
            1 => {
                matches.push((j - 1, i - 1));
                i -= 1;
                j -= 1;
            }
            2 => i -= 1,
            3 => j -= 1,
            _ => break,
        }
    }
    matches
}

fn fingerprint_difference(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32
}

fn observe_lane(
    frame: &RgbFrame,
    lane: (f64, f64),
    lane_index: usize,
    source_rect: NormalizedRoi,
) -> LaneObservation {
    let frame_width = frame.width as usize;
    let frame_height = frame.height as usize;
    let x0 =
        map_source_coordinate(X0, source_rect.x, source_rect.width, frame_width).floor() as usize;
    let x1 = (map_source_coordinate(X1, source_rect.x, source_rect.width, frame_width).ceil()
        as usize)
        .min(frame_width);
    let y0 = map_source_coordinate(lane.0, source_rect.y, source_rect.height, frame_height).round()
        as usize;
    let y1 =
        (map_source_coordinate(lane.1, source_rect.y, source_rect.height, frame_height).round()
            as usize)
            .min(frame_height);
    let width = x1.saturating_sub(x0);
    let height = y1.saturating_sub(y0);
    if width < 16 || height < 3 {
        return empty_observation();
    }
    let mut green = 0usize;
    let mut red = 0usize;
    let mut white = 0usize;
    let mut class_bins = vec![[0usize; 4]; FP_BINS];
    let mut team_projection = vec![0usize; width];
    let mut yellow_projection = vec![0usize; width];
    let mut current_yellow_run = vec![0usize; width];
    let mut max_yellow_run = vec![0usize; width];
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = frame.pixel(x, y);
            let class = classify(pixel);
            let relative_x = x - x0;
            if class == 3 {
                current_yellow_run[relative_x] += 1;
                max_yellow_run[relative_x] =
                    max_yellow_run[relative_x].max(current_yellow_run[relative_x]);
            } else {
                current_yellow_run[relative_x] = 0;
            }
            if class == 0 {
                continue;
            }
            let bin = (relative_x * FP_BINS / width).min(FP_BINS - 1);
            class_bins[bin][class - 1] += 1;
            match class {
                1 => {
                    green += 1;
                    team_projection[relative_x] += 1;
                }
                2 => {
                    red += 1;
                    team_projection[relative_x] += 1;
                }
                3 => {
                    yellow_projection[relative_x] += 1;
                }
                4 => white += 1,
                _ => {}
            }
        }
    }
    // legacy の閾値は 480x270 全画面縮小で作られている。full-frame では
    // 生画素数をそのまま使い、高解像度 ROI のときだけ同じ見え方へ換算する。
    let normalize_counts = source_rect.width < 0.999 || source_rect.height < 0.999;
    let x_scale = if normalize_counts {
        (width as f64 / 164.0).max(0.1)
    } else {
        1.0
    };
    let y_scale = if normalize_counts {
        (height as f64 / 9.0).max(0.1)
    } else {
        1.0
    };
    let area_scale = (x_scale * y_scale).max(0.01);
    let green = scale_count(green, area_scale);
    let red = scale_count(red, area_scale);
    let white = scale_count(white, area_scale);
    let strong_threshold = ((height as f64 * 0.45).ceil() as usize).max(3);
    let strong_columns_raw = team_projection
        .iter()
        .filter(|count| **count >= strong_threshold)
        .count();
    let strong_columns = scale_count(strong_columns_raw, x_scale);
    let pair = green.min(red);
    let dominant = green.max(red);
    let pair_active = pair >= 30 && green + red >= 90 && strong_columns >= 8;
    let dominant_fraction = (dominant as f64) / ((width * height) as f64) * area_scale;
    let mono_active = dominant >= 85
        && green + red >= 100
        && strong_columns >= 12
        && dominant_fraction < 0.36
        && white >= 20;
    let x_max = team_projection
        .iter()
        .rposition(|count| *count > 0)
        .unwrap_or(0);
    let left_edge_columns = scale_length(8, x_scale).max(1);
    let left_edge_count_raw = team_projection.iter().take(left_edge_columns).sum();
    let left_edge_count = scale_count(left_edge_count_raw, area_scale);
    let team_total = team_projection.iter().sum::<usize>();
    let right_half_total = team_projection.iter().skip(width / 2).sum::<usize>();
    let right_half_fraction = (right_half_total as f64) / (team_total.max(1) as f64);
    let x_max_required = ((width as f64) * 0.62) as usize;
    let right_aligned_shape = x_max >= x_max_required.max(scale_length(72, x_scale))
        && right_half_fraction >= 0.35
        && (pair_active || left_edge_count <= 4);
    let active = (pair_active || (mono_active && lane_index < 4)) && right_aligned_shape;

    let yellow_count: usize = yellow_projection.iter().sum();
    let (yellow_peak_col, yellow_peak) = yellow_projection
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| *count)
        .map(|(index, count)| (index, *count))
        .unwrap_or((0, 0));
    let local_yellow = yellow_projection
        [yellow_peak_col.saturating_sub(1)..(yellow_peak_col + 2).min(width)]
        .iter()
        .sum::<usize>();
    let yellow_count = scale_count(yellow_count, area_scale);
    let yellow_peak = scale_count(yellow_peak, y_scale);
    let local_yellow = scale_count(local_yellow, area_scale);
    let yellow_concentration = (local_yellow as f64) / (yellow_count.max(1) as f64);
    let yellow_relative_x = (yellow_peak_col as f64 + 0.5) / width as f64;
    let yellow_vertical_run =
        scale_count(max_yellow_run.iter().copied().max().unwrap_or(0), y_scale);
    let yellow_edge = yellow_count >= 6 && local_yellow >= 5 && yellow_concentration >= 0.45;
    let yellow_left = yellow_relative_x < 0.65;

    let mut fingerprint = vec![0.0f32; FP_BINS * 4];
    for bin in 0..FP_BINS {
        for class in 0..4 {
            let scaled = class_bins[bin][class] as f32 / height as f32 * 12.0;
            fingerprint[bin * 4 + class] = scaled.round().clamp(0.0, 15.0);
        }
    }
    LaneObservation {
        active,
        green,
        red,
        white,
        strong_columns,
        pair,
        left_edge_count,
        right_half_fraction,
        yellow_count,
        yellow_peak,
        yellow_concentration,
        yellow_local_count: local_yellow,
        yellow_relative_x,
        yellow_vertical_run,
        yellow_edge,
        yellow_left,
        fingerprint,
    }
}

fn map_source_coordinate(
    coordinate: f64,
    source_start: f64,
    source_extent: f64,
    frame_pixels: usize,
) -> f64 {
    if source_extent <= 0.0 {
        return 0.0;
    }
    ((coordinate - source_start) / source_extent).clamp(0.0, 1.0) * frame_pixels as f64
}

fn scale_length(count: usize, scale: f64) -> usize {
    (count as f64 * scale.max(0.01)).round().max(0.0) as usize
}

fn scale_count(count: usize, scale: f64) -> usize {
    (count as f64 / scale.max(0.01)).round().max(0.0) as usize
}

fn empty_observation() -> LaneObservation {
    LaneObservation {
        active: false,
        green: 0,
        red: 0,
        white: 0,
        strong_columns: 0,
        pair: 0,
        left_edge_count: 0,
        right_half_fraction: 0.0,
        yellow_count: 0,
        yellow_peak: 0,
        yellow_concentration: 0.0,
        yellow_local_count: 0,
        yellow_relative_x: 0.0,
        yellow_vertical_run: 0,
        yellow_edge: false,
        yellow_left: false,
        fingerprint: vec![0.0; FP_BINS * 4],
    }
}

fn color_hue(r: i32, g: i32, b: i32) -> f32 {
    let max = r.max(g).max(b) as f32;
    let min = r.min(g).min(b) as f32;
    let delta = max - min;
    if delta <= 0.0 {
        0.0
    } else if max == r as f32 {
        60.0 * ((g as f32 - b as f32) / delta).rem_euclid(6.0)
    } else if max == g as f32 {
        60.0 * ((b as f32 - r as f32) / delta + 2.0)
    } else {
        60.0 * ((r as f32 - g as f32) / delta + 4.0)
    }
}

fn is_saturated_yellow(r: i32, g: i32, b: i32) -> bool {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    if max < 150 || max - min < 65 {
        return false;
    }
    (43.0..=75.0).contains(&color_hue(r, g, b))
}

fn is_team_green(pixel: [u8; 3]) -> bool {
    let r = i32::from(pixel[0]);
    let g = i32::from(pixel[1]);
    let b = i32::from(pixel[2]);
    g >= 105
        && g >= r + 35
        && g - r.min(b) >= 45
        && b * 4 >= g * 3
        && (145.0..=185.0).contains(&color_hue(r, g, b))
}

fn classify(pixel: [u8; 3]) -> usize {
    let r = i32::from(pixel[0]);
    let g = i32::from(pixel[1]);
    let b = i32::from(pixel[2]);
    let saturated_yellow = is_saturated_yellow(r, g, b);
    if near(pixel, YELLOW, 45.0) || saturated_yellow {
        return 3;
    }
    if near(pixel, GREEN, 38.0) || is_team_green(pixel) {
        return 1;
    }
    if near(pixel, RED, 38.0) {
        return 2;
    }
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

    fn observation(fingerprint_value: f32) -> LaneObservation {
        LaneObservation {
            active: true,
            green: 120,
            red: 80,
            white: 40,
            strong_columns: 30,
            pair: 40,
            left_edge_count: 0,
            right_half_fraction: 0.9,
            yellow_count: 12,
            yellow_peak: 5,
            yellow_concentration: 0.8,
            yellow_local_count: 8,
            yellow_relative_x: 0.3,
            yellow_vertical_run: 0,
            yellow_edge: true,
            yellow_left: true,
            fingerprint: vec![fingerprint_value; FP_BINS * 4],
        }
    }

    #[test]
    fn expired_track_is_not_aligned_to_a_similar_row() {
        let row = observation(0.4);
        let track = RowTrack::new(0, 0, &row, 0.0, 0, 8);
        let tracks = [(0usize, &track)];
        let rows = [(0usize, &row)];

        assert_eq!(align_tracks(&tracks, &rows, 32, 32).len(), 1);
        assert!(align_tracks(&tracks, &rows, 33, 32).is_empty());
    }

    #[test]
    fn expired_track_does_not_suppress_a_replacement_as_fragmented_duplicate() {
        let row = observation(0.4);
        let mut earlier = RowTrack::new(0, 1, &row, 0.0, 0, 8);
        earlier.last_index = 32;
        let replacement = RowTrack::new(1, 0, &row, 8.0, 32, 8);

        assert!(!is_fragmented_duplicate(&replacement, &earlier, 32));
        assert!(is_fragmented_duplicate(&replacement, &earlier, 33));
    }

    #[test]
    fn bottom_lane_own_attribution_waits_until_row_clears_the_bottom_two_lanes() {
        let row = observation(0.4);
        let mut track = RowTrack::new(0, 4, &row, 10.0, 0, 8);
        assert!(!track.is_own_kill());
        assert_eq!(track.own_kill_event().time, 10.0);

        track.update(3, &row, 1, 10.25);
        assert!(track.is_own_kill());
        assert_eq!(track.own_kill_event().time, 10.0);

        track.update(2, &row, 2, 10.5);
        assert_eq!(track.own_kill_event().time, 10.5);
    }

    #[test]
    fn vertical_run_rescue_counts_only_near_row_appearance() {
        let mut plain = observation(0.4);
        plain.yellow_count = 0;
        plain.yellow_peak = 0;
        plain.yellow_concentration = 0.0;
        plain.yellow_local_count = 0;
        plain.yellow_edge = false;
        let mut track = RowTrack::new(0, 0, &plain, 0.0, 0, 8);
        for index in 1..8 {
            track.update(0, &plain, index, index as f64 * 0.25);
        }

        let mut diffuse = plain.clone();
        diffuse.yellow_count = 20;
        diffuse.yellow_peak = 4;
        diffuse.yellow_concentration = 0.30;
        diffuse.yellow_local_count = 6;
        diffuse.yellow_vertical_run = 4;
        for index in 8..12 {
            track.update(0, &diffuse, index, index as f64 * 0.25);
        }
        assert!(!track.is_own_kill());

        let mut early = RowTrack::new(1, 0, &diffuse, 0.0, 0, 8);
        for index in 1..4 {
            early.update(0, &diffuse, index, index as f64 * 0.25);
        }
        assert!(early.is_own_kill());
    }

    #[test]
    fn multi_frame_gap_requires_direct_fingerprint_continuity() {
        let old = observation(0.0);
        let mut track = RowTrack::new(0, 0, &old, 0.0, 0, 8);
        track.count = 2;
        let incoming = observation(1.0);
        let tracks = [(0usize, &track)];
        let rows = [(0usize, &incoming)];

        assert_eq!(align_tracks(&tracks, &rows, 2, 32).len(), 1);
        assert!(align_tracks(&tracks, &rows, 3, 32).is_empty());
    }

    #[test]
    fn sparse_yellow_votes_do_not_attributize_a_long_track() {
        let mut row = observation(0.4);
        row.yellow_vertical_run = 0;
        let mut plain = row.clone();
        plain.yellow_edge = false;
        plain.yellow_count = 0;
        plain.yellow_peak = 0;
        plain.yellow_concentration = 0.0;
        plain.yellow_local_count = 0;
        let mut track = RowTrack::new(0, 0, &row, 0.0, 0, 8);
        track.update(0, &row, 1, 0.25);
        for index in 2..5 {
            track.update(0, &plain, index, index as f64 * 0.25);
        }

        assert_eq!(track.left_votes, 2);
        assert!(!track.is_own_kill());
    }

    #[test]
    fn own_attribution_outside_the_bottom_lane_keeps_the_row_start_time() {
        let row = observation(0.4);
        let track = RowTrack::new(0, 3, &row, 10.0, 0, 8);

        assert_eq!(track.own_kill_event().time, 10.0);
    }
}
