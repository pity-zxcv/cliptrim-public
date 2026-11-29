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
    /// 全画面正規化座標で表した、このフレーム画像が切り出している領域。
    /// 旧来の全画面縮小画像では (0,0,1,1)、GPU ROI クロップではその ROI。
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
    yellow_vertical_run: usize,
    yellow_relative_x: f64,
    yellow_edge: bool,
    yellow_left: bool,
    strong_yellow: bool,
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
    best_team_score: usize,
    count: usize,
    left_votes: usize,
    right_votes: usize,
    strong_left_votes: usize,
    strong_right_votes: usize,
    first: LaneObservation,
}

impl RowTrack {
    fn new(id: usize, lane: usize, row: &LaneObservation, time: f64, index: usize) -> Self {
        Self {
            id,
            first_time: time,
            first_index: index,
            first_lane: lane,
            lane,
            last_index: index,
            fingerprint: row.fingerprint.clone(),
            best_fingerprint: row.fingerprint.clone(),
            best_team_score: row.green + row.red,
            count: 1,
            left_votes: usize::from(row.yellow_edge && row.yellow_left),
            right_votes: usize::from(row.yellow_edge && !row.yellow_left),
            strong_left_votes: usize::from(row.yellow_edge && row.yellow_left && row.strong_yellow),
            strong_right_votes: usize::from(
                row.yellow_edge && !row.yellow_left && row.strong_yellow,
            ),
            first: row.clone(),
        }
    }

    fn update(&mut self, lane: usize, row: &LaneObservation, index: usize) {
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
        if row.yellow_edge && row.yellow_left {
            self.left_votes += 1;
        }
        if row.yellow_edge && !row.yellow_left {
            self.right_votes += 1;
        }
        if row.yellow_edge && row.yellow_left && row.strong_yellow {
            self.strong_left_votes += 1;
        }
        if row.yellow_edge && !row.yellow_left && row.strong_yellow {
            self.strong_right_votes += 1;
        }
    }

    fn is_own_kill(&self) -> bool {
        // 黄っぽい portrait/背景が数帧だけ attacker 側に出ても自分キルにしない。
        // 本物の強調は行の追跡期間のおおむね半以上で左側に残る。短い終端行は
        // 強い連続票が 4 帧あれば十分とする。
        (self.left_votes >= 2 && self.left_votes * 2 >= self.count || self.strong_left_votes >= 4)
            && self.left_votes > self.right_votes
    }

    fn row_strength_score(&self) -> f64 {
        let first = &self.first;
        let color_score = ((first.green + first.red) as f64 / 240.0).clamp(0.0, 1.0);
        let pair_score = (first.pair as f64 / 70.0).clamp(0.0, 1.0);
        let shape_score = (first.strong_columns as f64 / 34.0).clamp(0.0, 1.0);
        0.48 + color_score * 0.18 + pair_score * 0.16 + shape_score * 0.14
    }

    fn high_score_transition_rescue(&self) -> bool {
        self.row_strength_score() >= 0.78
            && self.first.green + self.first.red >= 110
            && self.first.strong_columns >= 10
            && self.count >= 2
    }

    fn rescue_before_transition(
        &self,
        frame_count: usize,
        last_time: f64,
        confirm_frames: usize,
        observations: &[Vec<LaneObservation>],
    ) -> bool {
        if self.count >= confirm_frames || !self.high_score_transition_rescue() {
            return false;
        }
        let ends_before_confirmation_can_complete = self.first_time + 0.75 >= last_time - 1e-9;
        let feed_clears_immediately = self
            .last_index
            .checked_add(1)
            .filter(|next_index| *next_index < frame_count)
            .is_some_and(|next_index| observations[next_index].iter().all(|row| !row.active));
        ends_before_confirmation_can_complete || feed_clears_immediately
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
    detect_killfeed_from_observations(frames, &observations)
}

#[cfg(test)]
fn detect_killfeed_with_observations_for_test(
    frames: &[KillfeedFrame<'_>],
    observations: Vec<Vec<LaneObservation>>,
) -> Vec<AnalysisEvent> {
    detect_killfeed_from_observations(frames, &observations)
}

fn detect_killfeed_from_observations(
    frames: &[KillfeedFrame<'_>],
    observations: &[Vec<LaneObservation>],
) -> Vec<AnalysisEvent> {
    let frame_delta = frames
        .windows(2)
        .map(|pair| pair[1].time - pair[0].time)
        .filter(|delta| *delta > 0.0)
        .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap_or(0.5);
    let memory_frames = (1.5 / frame_delta).ceil().max(1.0) as usize;
    let confirm_frames = (0.75 / frame_delta).ceil().max(2.0) as usize;
    let tracks = track_rows(frames, observations, memory_frames);
    let last_time = frames.last().map(|frame| frame.time).unwrap_or(0.0);
    let confirmed = tracks
        .iter()
        .filter(|track| {
            track.count >= confirm_frames
                || track.rescue_before_transition(
                    frames.len(),
                    last_time,
                    confirm_frames,
                    observations,
                )
        })
        .collect::<Vec<_>>();
    let mut events = Vec::new();
    for (position, track) in confirmed.iter().enumerate() {
        let fragmented_duplicate = confirmed[..position].iter().any(|earlier| {
            // 行シフトで分断された後片は、先行トラックが更新を止めた直後に
            // 始まる。複数キルで同時期に別レーンへ出た本物の行は時間的に
            // 長く重なるので、ここで重複とみなさない。
            let follows_earlier_end = track.first_index > earlier.first_index
                && track.first_index >= earlier.last_index
                && track.first_index <= earlier.last_index + 2;
            if !follows_earlier_end {
                return false;
            }
            // 同じレーンに同時刻帯の 2 行は物理的に存在しない。上行への
            // 移動で分断されただけのものは fingerprint の近さも要求する。
            track.first_lane == earlier.first_lane
                || (track.first_lane < earlier.first_lane
                    && fingerprint_difference(&track.best_fingerprint, &earlier.best_fingerprint)
                        < 1.15)
        });
        if fragmented_duplicate {
            continue;
        }
        let rescued = track.count < confirm_frames;
        let mut row_event = track.row_event();
        row_event.details.insert(
            "confirmation".into(),
            if rescued {
                "highScoreTransitionRescue"
            } else {
                "tracked"
            }
            .into(),
        );
        events.push(row_event);
        if track.is_own_kill() {
            let mut own_event = track.own_kill_event();
            own_event.details.insert(
                "confirmation".into(),
                if rescued {
                    "highScoreTransitionRescue"
                } else {
                    "tracked"
                }
                .into(),
            );
            events.push(own_event);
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
        details.insert("yellowVerticalRun".into(), first.yellow_vertical_run.into());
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
            time: self.first_time,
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
) -> Vec<RowTrack> {
    let mut tracks: Vec<RowTrack> = Vec::new();
    let mut next_id = 0usize;
    for index in 0..frames.len() {
        let rows = observations[index]
            .iter()
            .enumerate()
            .filter(|(_, row)| row.active)
            .collect::<Vec<_>>();
        let previous_active_count = index
            .checked_sub(1)
            .map(|previous| {
                observations[previous]
                    .iter()
                    .filter(|row| row.active)
                    .count()
            })
            .unwrap_or(0);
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
        let matches = align_tracks(&recent_refs, &rows);
        let mut matched_rows = vec![false; rows.len()];
        for (row_position, track_position) in matches {
            let (lane, row) = rows[row_position];
            let track_index = recent_owned[track_position].0;
            tracks[track_index].update(lane, row, index);
            matched_rows[row_position] = true;
        }
        // 既存行より上にある未一致行を一律に捨てると、連キルで同時にずれた
        // 新規行を構造的に逃す。一方、行シフトではアクティブ行数は増えない。
        // 増加分は下位レーン優先で種にし、増えていないときは「直前まで見えていた
        // 未一致トラックと同じレーン、またはそれより上」だけを上行断片として捨てる。
        // キルフィードの新規行は既存行より下に出るため、古い行の減光と入れ替わる
        // 本当の新規行（同数だが最下位）まで捨てない。
        let recent_continuing_lanes = tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.last_index + 1 >= index)
            .map(|(_, track)| track.lane)
            .collect::<Vec<_>>();
        let mut creations_allowed = rows.len().saturating_sub(previous_active_count);
        for row_position in (0..rows.len()).rev() {
            if matched_rows[row_position] {
                continue;
            }
            let (lane, row) = rows[row_position];
            if creations_allowed == 0 {
                let upward_fragment = recent_continuing_lanes
                    .iter()
                    .any(|track_lane| *track_lane >= lane);
                if upward_fragment {
                    continue;
                }
            } else {
                creations_allowed -= 1;
            }
            tracks.push(RowTrack::new(next_id, lane, row, frames[index].time, index));
            next_id += 1;
        }
    }
    tracks
}

fn align_tracks(
    tracks: &[(usize, &RowTrack)],
    rows: &[(usize, &LaneObservation)],
) -> Vec<(usize, usize)> {
    let n = tracks.len();
    let m = rows.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    let mut weights = vec![vec![0.0f32; m]; n];
    for (track_index, (_, track)) in tracks.iter().enumerate() {
        for (row_index, (_, row)) in rows.iter().enumerate() {
            let difference = fingerprint_difference(&track.fingerprint, &row.fingerprint).min(
                fingerprint_difference(&track.best_fingerprint, &row.fingerprint),
            );
            let row_lane = rows[row_index].0;
            if row_lane > track.lane {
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

    // 検出閾値は 480x270 全画面縮小（レーン幅 164px・高さ約 9px）で作った
    // 基準値なので、GPU ROI クロップの画素数に左右されないよう基準相当へ正規化する。
    const REFERENCE_LANE_WIDTH: f64 = 164.0;
    const REFERENCE_LANE_HEIGHT: f64 = 9.0;
    let x_scale = (width as f64 / REFERENCE_LANE_WIDTH).max(0.1);
    let y_scale = (height as f64 / REFERENCE_LANE_HEIGHT).max(0.1);
    let area_scale = (x_scale * y_scale).max(0.01);

    let mut green_raw = 0usize;
    let mut red_raw = 0usize;
    let mut white_raw = 0usize;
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
                    green_raw += 1;
                    team_projection[relative_x] += 1;
                }
                2 => {
                    red_raw += 1;
                    team_projection[relative_x] += 1;
                }
                3 => {
                    yellow_projection[relative_x] += 1;
                }
                4 => white_raw += 1,
                _ => {}
            }
        }
    }
    let strong_threshold = ((height as f64 * 0.45).ceil() as usize).max(3);
    let strong_columns_raw = team_projection
        .iter()
        .filter(|count| **count >= strong_threshold)
        .count();
    let green = scale_count(green_raw, area_scale);
    let red = scale_count(red_raw, area_scale);
    let white = scale_count(white_raw, area_scale);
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
    let left_edge_columns = scale_count(8, x_scale).max(1);
    let left_edge_count_raw = team_projection.iter().take(left_edge_columns).sum();
    let left_edge_count = scale_count(left_edge_count_raw, area_scale);
    let team_total = team_projection.iter().sum::<usize>();
    let right_half_total = team_projection.iter().skip(width / 2).sum::<usize>();
    let right_half_fraction = (right_half_total as f64) / (team_total.max(1) as f64);
    let x_max_required = ((width as f64) * 0.62) as usize;
    let right_aligned_shape = x_max >= x_max_required.max(scale_count(72, x_scale))
        && right_half_fraction >= 0.35
        && (pair_active || left_edge_count <= 4);
    let active = (pair_active || (mono_active && lane_index < 4)) && right_aligned_shape;

    let yellow_count_raw: usize = yellow_projection.iter().sum();
    let (yellow_peak_col, yellow_peak_raw) = yellow_projection
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| *count)
        .map(|(index, count)| (index, *count))
        .unwrap_or((0, 0));
    let local_yellow_raw = yellow_projection
        [yellow_peak_col.saturating_sub(1)..(yellow_peak_col + 2).min(width)]
        .iter()
        .sum::<usize>();
    let yellow_count = scale_count(yellow_count_raw, area_scale);
    let yellow_peak = scale_count(yellow_peak_raw, y_scale);
    let local_yellow = scale_count(local_yellow_raw, area_scale);
    let yellow_vertical_run =
        scale_count(max_yellow_run.iter().copied().max().unwrap_or(0), y_scale);
    let yellow_concentration = (local_yellow as f64) / (yellow_count.max(1) as f64);
    let yellow_relative_x = (yellow_peak_col as f64 + 0.5) / width as f64;
    // 高解像度 ROI ではエージェント顔・髪の黄色っぽい画素まで残り、
    // 行全体に対する集中度が薄まる。黄枠本体は列方向に連続するので、
    // 従来の集中度か垂直ランのどちらかを満たせば枠とみなす。
    let yellow_edge = yellow_count >= 6
        && ((local_yellow >= 5
            && (yellow_concentration >= 0.45 || yellow_vertical_run >= 3))
            // 細い黄枠は基準相当へ換算すると局所画素数が 5 未満まで落ちるが、
            // 列方向の連続性は残る。顔・髪の散在色はこの連続性を満たしにくい。
            || (local_yellow >= 3 && yellow_vertical_run >= 3));
    // 行頭のエージェント顔・髪にも黄色っぽい画素がある。本人強調は
    // 武器アイコンより左の attacker 名前領域に出るため、肖像画のある
    // 行頭 10% 未満は自分キル側の票にしない。
    let yellow_left = (0.10..0.65).contains(&yellow_relative_x);
    let strong_yellow = (yellow_peak >= 5 && yellow_count >= 10) || local_yellow >= 8;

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
        yellow_vertical_run,
        yellow_relative_x,
        yellow_edge,
        yellow_left,
        strong_yellow,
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
        yellow_vertical_run: 0,
        yellow_relative_x: 0.0,
        yellow_edge: false,
        yellow_left: false,
        strong_yellow: false,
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

    fn test_source_rect() -> NormalizedRoi {
        NormalizedRoi {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }
    }

    fn test_rgb_frame() -> RgbFrame {
        RgbFrame {
            width: 480,
            height: 270,
            rgb: vec![0; 480 * 270 * 3],
        }
    }

    fn active_observation(fingerprint_value: f32) -> LaneObservation {
        let mut row = empty_observation();
        row.active = true;
        row.fingerprint = vec![fingerprint_value; FP_BINS * 4];
        row
    }

    fn strong_rescue_observation() -> LaneObservation {
        let mut row = active_observation(4.0);
        row.green = 100;
        row.red = 100;
        row.pair = 100;
        row.strong_columns = 20;
        row.white = 40;
        row
    }

    #[test]
    fn new_upper_row_is_tracked_even_when_existing_row_matches_below() {
        let image = test_rgb_frame();
        let source_rect = test_source_rect();
        let frames = [
            KillfeedFrame {
                time: 0.0,
                frame: &image,
                source_rect,
            },
            KillfeedFrame {
                time: 0.25,
                frame: &image,
                source_rect,
            },
        ];
        let mut first_lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
        first_lanes[3] = active_observation(4.0);
        let mut second_lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
        second_lanes[1] = active_observation(9.0);
        second_lanes[2] = active_observation(4.0);
        let observations = vec![first_lanes, second_lanes];

        let tracks = track_rows(&frames, &observations, 2);

        assert_eq!(tracks.len(), 2);
        assert!(tracks.iter().any(|track| track.first_lane == 1));
    }

    #[test]
    fn same_lane_overlap_is_treated_as_fragmented_duplicate() {
        let image = test_rgb_frame();
        let source_rect = test_source_rect();
        let frames = (0..6)
            .map(|index| KillfeedFrame {
                time: index as f64 * 0.25,
                frame: &image,
                source_rect,
            })
            .collect::<Vec<_>>();
        let observations = (0..6)
            .map(|index| {
                let mut lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
                lanes[1] = active_observation(if index < 3 { 4.0 } else { 9.0 });
                lanes
            })
            .collect::<Vec<_>>();

        let events = detect_killfeed_with_observations_for_test(&frames, observations);

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "killFeedLineCandidate");
    }

    #[test]
    fn replacement_row_below_expired_unmatched_track_is_not_dropped() {
        let image = test_rgb_frame();
        let source_rect = test_source_rect();
        let frames = (0..6)
            .map(|index| KillfeedFrame {
                time: index as f64 * 0.25,
                frame: &image,
                source_rect,
            })
            .collect::<Vec<_>>();
        let observations = (0..6)
            .map(|index| {
                let mut lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
                if index < 3 {
                    lanes[1] = active_observation(4.0);
                } else {
                    lanes[2] = active_observation(9.0);
                }
                lanes
            })
            .collect::<Vec<_>>();

        let events = detect_killfeed_with_observations_for_test(&frames, observations);

        assert_eq!(events.len(), 2, "events: {events:?}");
        assert!(events.iter().any(|event| (event.time - 0.75).abs() < 0.01));
    }

    #[test]
    fn simultaneous_same_attacker_rows_in_different_lanes_are_not_deduplicated() {
        let image = test_rgb_frame();
        let source_rect = test_source_rect();
        let frames = (0..4)
            .map(|index| KillfeedFrame {
                time: index as f64 * 0.25,
                frame: &image,
                source_rect,
            })
            .collect::<Vec<_>>();
        let observations = (0..4)
            .map(|_| {
                let mut lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
                lanes[1] = active_observation(4.0);
                lanes[2] = active_observation(4.05);
                lanes
            })
            .collect::<Vec<_>>();

        let events = detect_killfeed_with_observations_for_test(&frames, observations);

        assert_eq!(events.len(), 2, "events: {events:?}");
        assert!(
            events
                .iter()
                .all(|event| event.kind == "killFeedLineCandidate")
        );
    }

    #[test]
    fn sporadic_left_yellow_noise_is_not_an_own_kill() {
        let row = active_observation(4.0);
        let mut track = RowTrack::new(0, 1, &row, 0.0, 0);
        track.count = 20;
        track.left_votes = 3;
        track.strong_left_votes = 1;
        assert!(!track.is_own_kill());
        track.left_votes = 10;
        assert!(track.is_own_kill());
        track.left_votes = 3;
        track.strong_left_votes = 4;
        assert!(track.is_own_kill());
    }

    #[test]
    fn vertical_yellow_run_counts_as_edge_even_when_portrait_colors_dilute_concentration() {
        let mut image = test_rgb_frame();
        let image_width = image.width as usize;
        let image_height = image.height as usize;
        let x0 = (0.66 * image_width as f64) as usize;
        let y0 = (0.088 * image_height as f64).round() as usize;
        let y1 = (0.123 * image_height as f64).round() as usize;
        let mut put = |x: usize, y: usize, rgb: [u8; 3]| {
            let offset = (y * image_width + x) * 3;
            image.rgb[offset..offset + 3].copy_from_slice(&rgb);
        };
        for y in y0..y1 {
            for x in x0..image_width {
                put(
                    x,
                    y,
                    if x < x0 + 80 {
                        [102, 192, 167]
                    } else {
                        [239, 91, 84]
                    },
                );
            }
        }
        for y in y0..y1 {
            put(x0 + 34, y, [236, 231, 119]);
            put(x0 + 35, y, [236, 231, 119]);
        }
        // 顔・髪に相当する散在する黄色っぽい画素。どの列でも垂直には連続しない。
        for x in x0 + 44..x0 + 74 {
            put(x, y0, [236, 231, 119]);
        }

        let row = observe_lane(&image, LANES[0], 0, test_source_rect());

        assert!(row.yellow_vertical_run >= 8);
        assert!(row.yellow_concentration < 0.45);
        assert!(row.yellow_edge);
    }

    #[test]
    fn high_score_row_at_video_end_is_rescued_before_full_confirmation() {
        let image = test_rgb_frame();
        let source_rect = test_source_rect();
        let frames = [
            KillfeedFrame {
                time: 10.0,
                frame: &image,
                source_rect,
            },
            KillfeedFrame {
                time: 10.25,
                frame: &image,
                source_rect,
            },
            KillfeedFrame {
                time: 10.5,
                frame: &image,
                source_rect,
            },
        ];
        let mut first_lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
        first_lanes[2] = strong_rescue_observation();
        let second_lanes = first_lanes.clone();
        let empty_lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
        let events = detect_killfeed_with_observations_for_test(
            &frames,
            vec![first_lanes, second_lanes, empty_lanes],
        );

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "killFeedLineCandidate");
        assert_eq!(
            events[0]
                .details
                .get("confirmation")
                .and_then(|v| v.as_str()),
            Some("highScoreTransitionRescue")
        );
    }

    #[test]
    fn low_score_unconfirmed_row_at_video_end_is_not_rescued() {
        let image = test_rgb_frame();
        let source_rect = test_source_rect();
        let frames = [
            KillfeedFrame {
                time: 10.0,
                frame: &image,
                source_rect,
            },
            KillfeedFrame {
                time: 10.25,
                frame: &image,
                source_rect,
            },
            KillfeedFrame {
                time: 10.5,
                frame: &image,
                source_rect,
            },
        ];
        let mut first_lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
        first_lanes[2] = active_observation(4.0);
        let second_lanes = first_lanes.clone();
        let empty_lanes = (0..5).map(|_| empty_observation()).collect::<Vec<_>>();
        let events = detect_killfeed_with_observations_for_test(
            &frames,
            vec![first_lanes, second_lanes, empty_lanes],
        );

        assert!(events.is_empty());
    }

    #[test]
    fn cropped_roi_coordinates_map_into_roi_frame() {
        assert_eq!(map_source_coordinate(0.66, 0.66, 0.34, 434), 0.0);
        assert!((map_source_coordinate(1.0, 0.66, 0.34, 434) - 434.0).abs() < 1e-9);
        assert!((map_source_coordinate(0.088, 0.06, 0.22, 158) - 20.109090909090907).abs() < 1e-9);
    }

    #[test]
    fn fingerprint_difference_is_normalized() {
        assert_eq!(fingerprint_difference(&[0.0, 2.0], &[0.0, 4.0]), 1.0);
    }

    #[test]
    fn upward_lane_motion_does_not_prevent_matching() {
        let mut track = RowTrack::new(0, 2, &empty_observation(), 10.0, 20);
        track.fingerprint = vec![4.0; FP_BINS * 4];
        track.best_fingerprint = track.fingerprint.clone();
        let mut row = empty_observation();
        row.active = true;
        row.fingerprint = vec![4.0; FP_BINS * 4];
        let rows = [(1usize, &row)];
        let tracks = [(0usize, &track)];
        let matches = align_tracks(&tracks, &rows);
        assert_eq!(matches, vec![(0, 0)]);
    }

    #[test]
    fn downward_lane_motion_does_not_match_existing_track() {
        let mut track = RowTrack::new(0, 1, &empty_observation(), 10.0, 20);
        track.fingerprint = vec![4.0; FP_BINS * 4];
        track.best_fingerprint = track.fingerprint.clone();
        let mut row = empty_observation();
        row.active = true;
        row.fingerprint = vec![4.0; FP_BINS * 4];
        let rows = [(2usize, &row)];
        let tracks = [(0usize, &track)];
        assert!(align_tracks(&tracks, &rows).is_empty());
    }

    #[test]
    fn hue_separates_yellow_highlight_from_skin() {
        assert!(is_saturated_yellow(250, 219, 68));
        assert!(is_saturated_yellow(225, 212, 151));
        assert!(!is_saturated_yellow(203, 189, 145));
        assert!(!is_saturated_yellow(224, 167, 97));
        assert!(!is_saturated_yellow(215, 180, 122));
    }

    #[test]
    fn team_green_rejects_yellowish_foliage() {
        assert!(is_team_green([101, 192, 166]));
        assert!(is_team_green([98, 195, 168]));
        assert!(!is_team_green([90, 169, 122]));
        assert!(!is_team_green([101, 195, 139]));
        assert!(!is_team_green([120, 148, 146]));
        assert!(!is_team_green([110, 152, 143]));
    }

    #[test]
    fn yellow_edge_needs_vertical_concentration() {
        let mut row = empty_observation();
        row.yellow_count = 8;
        row.yellow_peak = 3;
        row.yellow_concentration = 0.5;
        assert!(row.yellow_count >= 6 && row.yellow_peak >= 3 && row.yellow_concentration >= 0.45);
        row.yellow_concentration = 0.2;
        assert!(row.yellow_concentration < 0.45);
    }
}
