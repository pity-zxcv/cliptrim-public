//! 基礎信号からセグメント単位の学習用特徴ベクトルを作る（docs/auto-cut-learning-plan.md §5.1）。
//!
//! 入力は保存された基礎信号（[`BaseSignals`]）だけ。再生位置・希望位置・拡大率など
//! 推論時に存在しない値は一切見ない（漏洩の防止。計画書 §5.1「使ってはいけない特徴」）。
//!
//! **録画内正規化は必須**。音量やビットレートは録画ごとに水準が違うので、生の値のまま
//! 学習すると「録画の違い」を覚えてしまい、別の録画で当たらない。信号系は録画内の
//! 中央値と MAD による頑健 z 値、および録画内順位（0〜1）へ変換してから特徴量にする
//! （`robust_scale` 参照）。
//!
//! 文脈の窓（[−10,−5] / [−5,0] / [0,+5] / [+5,+10] 秒）は「盛り上がりの数秒前から残す」
//! 癖を学ぶために置く。未来側の窓があるおかげで、層 B は「これから音が跳ねる区間」を
//! 残すことを学習できる。
//!
//! 列の並びは [`feature_names`] が正本。変えたら [`FEATURE_SCHEMA_VERSION`] を上げ、
//! 古いモデルを捨てる（列の意味が変わったモデルは使えない）。
//!
//! C# `ClipTrim.Core.Learning.FeatureBuilder` / `RecordingFeatureContext` / `RecordingFeatures`。

use std::sync::OnceLock;

use super::base_signals::{
    BaseSignalAudio, BaseSignalVideo, BaseSignals, FEATURE_SCHEMA_VERSION, MAXIMUM_AUDIO_TRACKS,
};
use super::grid::SegmentGrid;
use super::robust_scale;

/// 文脈の窓の境界（秒、セグメントの中央からの相対）。
pub const CONTEXT_EDGES: [f64; 5] = [-10.0, -5.0, 0.0, 5.0, 10.0];

/// 窓の平均・最大に使う信号の並び（文脈特徴の順序）。すべて録画内順位。
const CONTEXT_SIGNAL_NAMES: [&str; CONTEXT_SIGNAL_COUNT] = [
    "video_rate_rank",
    "video_max_rank",
    "audio0_rms_rank",
    "audio0_peak_rank",
    "audio0_flux_rank",
    "audio0_band_low_rank",
];

/// 特徴量定義の版。[`FEATURE_SCHEMA_VERSION`] と一致させる。
pub const FEATURE_SET_VERSION: i32 = FEATURE_SCHEMA_VERSION;

/// 無音とみなす RMS（dBFS）。
pub const SILENCE_THRESHOLD_DB: f64 = -50.0;

/// 位置の特徴の数。
pub const POSITION_FEATURE_COUNT: usize = 8;

/// 映像の特徴の数。
pub const VIDEO_FEATURE_COUNT: usize = 4;

/// 音声トラック 1 本あたりの特徴の数。
pub const AUDIO_FEATURE_COUNT: usize = 8;

/// 文脈を作る信号の数。
pub const CONTEXT_SIGNAL_COUNT: usize = 6;

/// 1 信号あたりの文脈特徴の数（4 窓 × 平均・最大 ＋ 前後差）。
pub const CONTEXT_FEATURE_COUNT_PER_SIGNAL: usize = 9;

/// 文脈特徴の総数。
pub const CONTEXT_FEATURE_COUNT: usize = CONTEXT_SIGNAL_COUNT * CONTEXT_FEATURE_COUNT_PER_SIGNAL;

const TRACK_COUNT: usize = MAXIMUM_AUDIO_TRACKS;

const DECIBELS_PER_BEL: f64 = 10.0;

/// 録画の総時間が 0 のときの代用（秒）。0 除算を避ける。
const MINIMUM_DURATION_SECONDS: f64 = 1.0;

/// 特徴名（モデルの列順）。ビルド時に一度だけ作る。
static FEATURE_NAMES: OnceLock<Vec<String>> = OnceLock::new();

/// 特徴名（モデルの列順）。
pub fn feature_names() -> &'static [String] {
    FEATURE_NAMES.get_or_init(build_names)
}

/// 1 セグメントあたりの次元。
pub fn feature_count() -> usize {
    feature_names().len()
}

/// 録画 1 本分の特徴の入れ物（学習・推論の両方が使う）。
///
/// 行がセグメント、列が特徴量。値はすべて有限（NaN・無限大を作らない）。
/// 壊れた入力は 0 として扱う。学習と推論で同じ値になることが決定性の前提なので、
/// 録画内正規化も含めてこの型を作る時点で確定させる。
#[derive(Debug)]
pub struct RecordingFeatures {
    /// この特徴量を作った録画の文脈（正規化の材料と窓の値を保持する）。
    pub context: RecordingFeatureContext,
    /// セグメントごとの特徴ベクトル（行優先の平坦な配列）。行数は `grid.count()`。
    pub values: Vec<f32>,
    /// 1 行の列数。通常は `feature_count()`。
    pub column_count: usize,
}

impl RecordingFeatures {
    /// 列の名前（`feature_names()` と同じ並び）。
    pub fn names() -> &'static [String] {
        feature_names()
    }

    /// セグメント数（= 行数）。
    pub fn segment_count(&self) -> usize {
        self.values
            .len()
            .checked_div(self.column_count)
            .unwrap_or(0)
    }

    /// セグメント `segment` の特徴ベクトル。変更してはいけない。
    pub fn row(&self, segment: usize) -> &[f32] {
        let start = segment * self.column_count;
        &self.values[start..start + self.column_count]
    }

    /// セグメント `segment` の `feature_index` 番目の値。
    pub fn value(&self, segment: usize, feature_index: usize) -> f32 {
        self.values[(segment * self.column_count) + feature_index]
    }

    /// 列を足した複製を返す（層 A の対数オッズの追加に使う）。
    /// 学習器は `SegmentMatrix` を使うので、通常は不要。
    pub fn with_extra_column(&self, column: &[f64]) -> Self {
        let row_count = self.segment_count();
        let width = self.column_count + 1;
        let mut values = vec![0.0f32; row_count * width];
        for (i, source) in self.values.chunks_exact(self.column_count).enumerate() {
            let start = i * width;
            values[start..start + source.len()].copy_from_slice(source);
            values[start + width - 1] = column.get(i).copied().unwrap_or(0.0) as f32;
        }

        Self {
            context: RecordingFeatureContext {
                grid: self.context.grid.clone(),
                duration_seconds: self.context.duration_seconds,
                segment_seconds: self.context.segment_seconds,
                has_audio: self.context.has_audio,
                audio_track_count: self.context.audio_track_count,
            },
            values,
            column_count: width,
        }
    }

    /// 列名から列番号を引く。無ければ -1。
    pub fn index_of(name: &str) -> i64 {
        let names = feature_names();
        for (i, candidate) in names.iter().enumerate() {
            if candidate == name {
                return i as i64;
            }
        }

        -1
    }
}

/// セグメント単位の特徴を組み立てるときの録画の文脈。
#[derive(Debug)]
pub struct RecordingFeatureContext {
    /// セグメントの区切り。
    pub grid: SegmentGrid,
    /// 録画全体の長さ（秒）。
    pub duration_seconds: f64,
    /// セグメント長の中央値（秒）。
    pub segment_seconds: f64,
    /// 音声が 1 本でもあったか。
    pub has_audio: bool,
    /// 音声トラック数（最大 `MAXIMUM_AUDIO_TRACKS`）。
    pub audio_track_count: usize,
}

/// 文脈の窓の列番号（`feature_names` 上の位置）。
pub fn context_column(signal: usize, window: usize, maximum: bool) -> usize {
    let start = POSITION_FEATURE_COUNT + VIDEO_FEATURE_COUNT + (TRACK_COUNT * AUDIO_FEATURE_COUNT);
    start + (signal * CONTEXT_FEATURE_COUNT_PER_SIGNAL) + (window * 2) + usize::from(maximum)
}

/// 基礎信号から特徴量を作る。録画の文脈（時間長・音声トラック数）も一緒に返す。
pub fn build(signals: &BaseSignals) -> RecordingFeatures {
    let grid = &signals.grid;
    let segment_count = grid.count();
    let duration_seconds = duration_seconds(signals);
    let segment_seconds = median_segment_seconds(grid, signals.header.seconds_per_tick());
    let context = RecordingFeatureContext {
        grid: grid.clone(),
        duration_seconds,
        segment_seconds,
        has_audio: signals.has_audio(),
        audio_track_count: signals.audio.len().min(TRACK_COUNT),
    };

    let feature_count = feature_count();
    let mut values = vec![0.0f32; segment_count * feature_count];
    if segment_count == 0 {
        return RecordingFeatures {
            context,
            values: Vec::new(),
            column_count: feature_count,
        };
    }

    let tick_seconds = signals.header.seconds_per_tick();
    let origin_pts = grid.start_pts(0);

    // ---- セグメント単位の生信号（録画内正規化の前）----
    let mut segment_start = vec![0.0; segment_count];
    let mut segment_end = vec![0.0; segment_count];
    let mut segment_mid = vec![0.0; segment_count];
    let mut segment_length = vec![0.0; segment_count];
    for i in 0..segment_count {
        segment_start[i] = ((grid.start_pts(i) - origin_pts) as f64) * tick_seconds;
        segment_end[i] = ((grid.end_pts_exclusive(i) - origin_pts) as f64) * tick_seconds;
        segment_mid[i] = (segment_start[i] + segment_end[i]) / 2.0;
        segment_length[i] = (segment_end[i] - segment_start[i]).max(0.0);
    }

    let mut video_rate = vec![0.0; segment_count];
    let mut video_key_ratio = vec![0.0; segment_count];
    let mut video_max_ratio = vec![0.0; segment_count];
    build_video_signals(
        &signals.video,
        &segment_length,
        &mut video_rate,
        &mut video_key_ratio,
        &mut video_max_ratio,
    );

    let mut audio: Vec<AudioSignals> = Vec::with_capacity(TRACK_COUNT);
    for track in 0..TRACK_COUNT {
        audio.push(if track < signals.audio.len() {
            build_audio_signals(
                &signals.audio[track],
                &segment_start,
                &segment_end,
                &segment_length,
                tick_seconds,
                origin_pts,
            )
        } else {
            AudioSignals::empty(segment_count)
        });
    }

    // ---- 録画内正規化（信号系は録画ごとの水準差を吸収する）----
    // 比やレートも含めて信号はすべて正規化する。生の比（キーフレーム比など）は
    // 録画ごとのコーデック設定で桁が変わり、モデルの標準化では桁違いの外れ値になる
    // （実測: 実素材で z=274 → 確率が全域で 0 に潰れ提案 0 件）。
    let video_rate_z = robust_scale::normalize(&video_rate);
    let video_rate_rank = robust_scale::ranks(&video_rate);
    let video_key_z = robust_scale::normalize(&video_key_ratio);
    let video_max_z = robust_scale::normalize(&video_max_ratio);
    let video_max_rank = robust_scale::ranks(&video_max_ratio);

    let mut audio_rms_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_rms_rank: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_peak_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_flux_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_silence_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_band_low_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_band_high_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    let mut audio_packet_z: Vec<Vec<f64>> = Vec::with_capacity(TRACK_COUNT);
    for track in audio.iter().take(TRACK_COUNT) {
        audio_rms_z.push(robust_scale::normalize(&track.rms_db));
        audio_rms_rank.push(robust_scale::ranks(&track.rms_db));
        audio_peak_z.push(robust_scale::normalize(&track.peak));
        audio_flux_z.push(robust_scale::normalize(&track.flux));
        audio_silence_z.push(robust_scale::normalize(&track.silence_rate));
        audio_band_low_z.push(robust_scale::normalize(&track.band_low_ratio));
        audio_band_high_z.push(robust_scale::normalize(&track.band_high_ratio));
        let mut packet_log = vec![0.0; segment_count];
        for (i, packet) in packet_log.iter_mut().enumerate() {
            *packet = log1_plus(track.packet_bytes_per_second[i].max(0.0));
        }
        audio_packet_z.push(robust_scale::normalize(&packet_log));
    }

    // ---- 文脈の窓 ----
    // 窓へ入れる信号は録画内順位にする。比率やピーク値は録画ごとに分布の裾が大きく違い、
    // 頑健 z 値で正規化しても「録画内でどのくらい突出しているか」の分布が素材間で
    // ずれる。順位は分布の形に依らず「上位何%か」を表すので、素材をまたいだ比較が安定する。
    // マルチトラック録画（ゲーム音＋マイク音など）では、有効な全音声トラックの最大順位を
    // 取ることで、トラック 0 以外で起きた盛り上がりも文脈窓へ反映する（1 トラック時は従来と同一）。
    let active_audio_tracks: Vec<usize> = (0..signals.audio.len().min(TRACK_COUNT))
        .filter(|&t| !signals.audio[t].frame_start_pts.is_empty())
        .collect();
    let merge_audio_ranks = |selector: fn(&AudioSignals) -> &[f64]| -> Vec<f64> {
        let mut merged = robust_scale::ranks(selector(&audio[0]));
        for &t in active_audio_tracks.iter().skip(1) {
            let ranks = robust_scale::ranks(selector(&audio[t]));
            for (dst, &src) in merged.iter_mut().zip(&ranks) {
                if src > *dst {
                    *dst = src;
                }
            }
        }
        merged
    };
    let context_values = [
        video_rate_rank.clone(),
        video_max_rank,
        merge_audio_ranks(|a| &a.rms_db),
        merge_audio_ranks(|a| &a.peak),
        merge_audio_ranks(|a| &a.flux),
        merge_audio_ranks(|a| &a.band_low_ratio),
    ];

    let has_any_audio_frames = !active_audio_tracks.is_empty();
    let mut normalized_context: Vec<Vec<f64>> = Vec::with_capacity(CONTEXT_SIGNAL_COUNT);
    for signal in 0..CONTEXT_SIGNAL_COUNT {
        // 窓の 9 列（4 窓の mean/max ＋ 前後差 delta）は分布が異なるため、
        // フラット配列一括ではなく列ごとにセグメント方向へ独立正規化する。
        // 音声フレームが無い場合の音声系文脈信号（signal >= 2）は全ゼロのままにする。
        let has_signal = signal < 2 || has_any_audio_frames;
        if !has_signal {
            normalized_context.push(vec![0.0; segment_count * CONTEXT_FEATURE_COUNT_PER_SIGNAL]);
            continue;
        }
        let raw = build_window_features(&context_values[signal], &segment_mid);
        let mut normalized = vec![0.0; raw.len()];
        let mut column_values = vec![0.0; segment_count];
        for k in 0..CONTEXT_FEATURE_COUNT_PER_SIGNAL {
            for i in 0..segment_count {
                column_values[i] = raw[(i * CONTEXT_FEATURE_COUNT_PER_SIGNAL) + k];
            }
            let z = robust_scale::normalize(&column_values);
            for i in 0..segment_count {
                normalized[(i * CONTEXT_FEATURE_COUNT_PER_SIGNAL) + k] = z[i];
            }
        }
        normalized_context.push(normalized);
    }

    // ---- 行の組み立て ----
    let total_seconds = duration_seconds.max(MINIMUM_DURATION_SECONDS);
    for i in 0..segment_count {
        let start = i * feature_count;
        let row = &mut values[start..start + feature_count];
        let mut column = 0usize;

        // 位置。「末尾からの秒」はリプレイ終端から何秒前かで、癖が最も出るところ。
        // 1 秒未満の録画でも実録画長を超えないよう duration_seconds 基準で測る。
        let from_start = segment_start[i];
        let from_end = (duration_seconds - segment_mid[i]).max(0.0);
        put(row, &mut column, from_start);
        put(row, &mut column, from_end);
        put(row, &mut column, log1_plus(from_start.max(0.0)));
        put(row, &mut column, log1_plus(from_end));
        put(
            row,
            &mut column,
            if total_seconds > 0.0 {
                (from_start / total_seconds).clamp(0.0, 1.0)
            } else {
                0.0
            },
        );
        put(
            row,
            &mut column,
            if total_seconds > 0.0 {
                (from_end / total_seconds).clamp(0.0, 1.0)
            } else {
                0.0
            },
        );
        put(row, &mut column, log1_plus(total_seconds));
        put(row, &mut column, segment_length[i]);

        // 映像
        put(row, &mut column, video_rate_z[i]);
        put(row, &mut column, video_rate_rank[i]);
        put(row, &mut column, video_key_z[i]);
        put(row, &mut column, video_max_z[i]);

        // 音声（トラックごと。無いトラックは全ゼロ）
        for track in 0..TRACK_COUNT {
            put(row, &mut column, audio_rms_z[track][i]);
            put(row, &mut column, audio_rms_rank[track][i]);
            put(row, &mut column, audio_peak_z[track][i]);
            put(row, &mut column, audio_flux_z[track][i]);
            put(row, &mut column, audio_silence_z[track][i]);
            put(row, &mut column, audio_band_low_z[track][i]);
            put(row, &mut column, audio_band_high_z[track][i]);
            put(row, &mut column, audio_packet_z[track][i]);
        }

        // 文脈
        for signal in 0..CONTEXT_SIGNAL_COUNT {
            let source = &normalized_context[signal];
            let offset = i * CONTEXT_FEATURE_COUNT_PER_SIGNAL;
            for k in 0..CONTEXT_FEATURE_COUNT_PER_SIGNAL {
                put(row, &mut column, source[offset + k]);
            }
        }
    }

    RecordingFeatures {
        context,
        values,
        column_count: feature_count,
    }
}

/// 4 窓の平均・最大（8）＋ 前後差（1）をセグメントごとに並べる。
fn build_window_features(values: &[f64], segment_mid: &[f64]) -> Vec<f64> {
    let segment_count = values.len();
    let mut result = vec![0.0; segment_count * CONTEXT_FEATURE_COUNT_PER_SIGNAL];

    for i in 0..segment_count {
        let center = segment_mid[i];
        let offset = i * CONTEXT_FEATURE_COUNT_PER_SIGNAL;
        for window in 0..CONTEXT_EDGES.len() - 1 {
            let (mean, max) = window_stats(
                values,
                segment_mid,
                center + CONTEXT_EDGES[window],
                center + CONTEXT_EDGES[window + 1],
            );
            result[offset + (window * 2)] = mean;
            result[offset + (window * 2) + 1] = max;
        }

        // 前後差: 直後 5 秒と直前 5 秒の平均の差。「これから盛り上がる」向きを明示的に渡す。
        result[offset + 8] = result[offset + 4] - result[offset + 2];
    }

    result
}

fn window_stats(
    values: &[f64],
    segment_mid: &[f64],
    from_seconds: f64,
    to_seconds: f64,
) -> (f64, f64) {
    let first = lower_bound_f64(segment_mid, from_seconds);
    let last = lower_bound_f64(segment_mid, to_seconds);
    if last <= first {
        return (0.0, 0.0);
    }

    let mut sum = 0.0;
    let mut max = f64::NEG_INFINITY;
    for &value in &values[first..last] {
        sum += value;
        if value > max {
            max = value;
        }
    }

    (sum / (last - first) as f64, max)
}

/// `sorted` 内で `value` 以上の最初の添字。
fn lower_bound_f64(sorted: &[f64], value: f64) -> usize {
    let mut lo = 0usize;
    let mut hi = sorted.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if sorted[mid] < value {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn build_video_signals(
    video: &BaseSignalVideo,
    segment_length: &[f64],
    rate: &mut [f64],
    key_ratio: &mut [f64],
    max_ratio: &mut [f64],
) {
    for i in 0..segment_length.len() {
        let total_bytes = value_i64(&video.total_bytes, i) as f64;
        let key_bytes = value_i64(&video.key_frame_bytes, i) as f64;
        let frame_count = value_i32(&video.frame_count, i).max(0) as f64;
        let max_frame = value_i32(&video.max_frame_bytes, i).max(0) as f64;
        let seconds = segment_length[i];

        rate[i] = if seconds > 0.0 {
            total_bytes / seconds
        } else {
            0.0
        };
        key_ratio[i] = if total_bytes > 0.0 {
            key_bytes / total_bytes
        } else {
            0.0
        };
        let average_frame = if frame_count > 0.0 {
            total_bytes / frame_count
        } else {
            0.0
        };
        max_ratio[i] = if average_frame > 0.0 {
            max_frame / average_frame
        } else {
            0.0
        };
    }
}

/// 音声フレーム（50 ms）をセグメント単位へ集計する。
fn build_audio_signals(
    track: &BaseSignalAudio,
    segment_start: &[f64],
    segment_end: &[f64],
    segment_length: &[f64],
    tick_seconds: f64,
    origin_pts: i64,
) -> AudioSignals {
    let segment_count = segment_start.len();
    let mut signals = AudioSignals::empty(segment_count);
    let frame_count = track.frame_count();
    if frame_count == 0 {
        return signals;
    }

    let band_count = BaseSignalAudio::BAND_COUNT;
    let half_frame = track.frame_length_pts.max(0) as f64 / 2.0;

    // フレームの中心時刻（秒、録画先頭基準）。frame_start_pts は映像 time_base へ換算済み。
    let mut centers = vec![0.0; frame_count];
    for i in 0..frame_count {
        centers[i] =
            ((track.frame_start_pts[i] as f64 + half_frame) - origin_pts as f64) * tick_seconds;
    }

    // 中心時刻の昇順に並べ替える（壊れた記録でも区間抜き出しが破綻しないように）。
    let mut order: Vec<usize> = (0..frame_count).collect();
    order.sort_by(|&a, &b| centers[a].total_cmp(&centers[b]));
    // C# の Array.Sort(centers, order) はキー値自体もソートするので揃える。
    let mut sorted_centers = vec![0.0; frame_count];
    for (i, &source) in order.iter().enumerate() {
        sorted_centers[i] = centers[source];
    }
    let centers = sorted_centers;

    let mut sorted_rms = vec![0.0; frame_count];
    let mut sorted_peak = vec![0.0; frame_count];
    let mut sorted_flux = vec![0.0; frame_count];
    let mut sorted_silence = vec![0.0; frame_count];
    let mut sorted_band = vec![0.0; frame_count * band_count];
    for i in 0..frame_count {
        let source = order[i];
        sorted_rms[i] = value_f32(&track.rms_db, source) as f64;
        sorted_peak[i] = value_f32(&track.peak, source) as f64;
        sorted_flux[i] = value_f32(&track.spectral_flux, source) as f64;
        sorted_silence[i] = if sorted_rms[i] < SILENCE_THRESHOLD_DB {
            1.0
        } else {
            0.0
        };
        for band in 0..band_count {
            sorted_band[(i * band_count) + band] =
                value_f32(&track.band_energy_db, (source * band_count) + band) as f64;
        }
    }

    for segment in 0..segment_count {
        let first = lower_bound_f64(&centers, segment_start[segment]);
        let last = lower_bound_f64(&centers, segment_end[segment]);
        let count = last - first;
        if count > 0 {
            let mut rms_sum = 0.0;
            let mut peak_max = 0.0;
            let mut flux_max = 0.0;
            let mut silence_sum = 0.0;
            let mut low = 0.0;
            let mut high = 0.0;
            let mut total = 0.0;

            for frame in first..last {
                rms_sum += sorted_rms[frame];
                if sorted_peak[frame] > peak_max {
                    peak_max = sorted_peak[frame];
                }
                if sorted_flux[frame] > flux_max {
                    flux_max = sorted_flux[frame];
                }
                silence_sum += sorted_silence[frame];

                // dB は対数なので、帯域比は電力へ戻してから足す。
                for band in 0..band_count {
                    let power =
                        10f64.powf(sorted_band[(frame * band_count) + band] / DECIBELS_PER_BEL);
                    if power.is_nan() || power.is_infinite() {
                        continue;
                    }
                    total += power;
                    if band < 2 {
                        low += power;
                    } else if band >= 4 {
                        high += power;
                    }
                }
            }

            signals.rms_db[segment] = rms_sum / count as f64;
            signals.peak[segment] = peak_max;
            signals.flux[segment] = flux_max;
            signals.silence_rate[segment] = silence_sum / count as f64;
            signals.band_low_ratio[segment] = if total > 0.0 { low / total } else { 0.0 };
            signals.band_high_ratio[segment] = if total > 0.0 { high / total } else { 0.0 };
        } else {
            // フレームがあるトラックで、このセグメントだけ音声フレームが無い場合は無音扱い。
            // 0.0 dBFS のまま残すとデジタルフルスケール爆音として z=+8.0 / rank=1.0 に化ける。
            signals.rms_db[segment] = -100.0;
            signals.silence_rate[segment] = 1.0;
        }

        let seconds = segment_length[segment];
        signals.packet_bytes_per_second[segment] = if seconds > 0.0 {
            value_i64(&track.packet_bytes, segment) as f64 / seconds
        } else {
            0.0
        };
    }

    signals
}

fn duration_seconds(signals: &BaseSignals) -> f64 {
    let grid = &signals.grid;
    if grid.count() == 0 {
        return 0.0;
    }
    let start = grid.start_pts(0);
    let end = grid.end_pts_exclusive(grid.count() - 1);
    ((end - start) as f64) * signals.header.seconds_per_tick()
}

fn median_segment_seconds(grid: &SegmentGrid, seconds_per_tick: f64) -> f64 {
    if grid.count() == 0 || !(seconds_per_tick > 0.0) {
        return 0.0;
    }
    let lengths: Vec<f64> = (0..grid.count())
        .map(|i| grid.length_ticks(i) as f64)
        .collect();
    robust_scale::median(&lengths) * seconds_per_tick
}

fn put(row: &mut [f32], column: &mut usize, value: f64) {
    row[*column] = safe(value);
    *column += 1;
}

fn value_i64(values: &[i64], index: usize) -> i64 {
    values.get(index).copied().unwrap_or(0)
}

fn value_i32(values: &[i32], index: usize) -> i32 {
    values.get(index).copied().unwrap_or(0)
}

fn value_f32(values: &[f32], index: usize) -> f32 {
    values.get(index).copied().unwrap_or(0.0)
}

/// log(1 + x)。x が 0 でも精度を落とさない。
fn log1_plus(value: f64) -> f64 {
    if value <= 0.0 {
        0.0
    } else {
        (1.0 + value).ln()
    }
}

/// NaN・無限大を 0 に潰す。特徴量は必ず有限にする（学習の決定性と数値安定のため）。
fn safe(value: f64) -> f32 {
    if value.is_nan() || value.is_infinite() {
        return 0.0;
    }
    // f32 の範囲外も 0 にする（壊れた入力で発散させない）。
    if value > f32::MAX as f64 || value < f32::MIN as f64 {
        return 0.0;
    }
    value as f32
}

fn build_names() -> Vec<String> {
    let mut names = Vec::with_capacity(256);

    names.push("pos_from_start_s".into());
    names.push("pos_from_end_s".into());
    names.push("pos_from_start_log".into());
    names.push("pos_from_end_log".into());
    names.push("pos_from_start_ratio".into());
    names.push("pos_from_end_ratio".into());
    names.push("pos_duration_log".into());
    names.push("pos_segment_s".into());

    names.push("video_rate_z".into());
    names.push("video_rate_rank".into());
    names.push("video_key_z".into());
    names.push("video_max_z".into());

    for track in 0..TRACK_COUNT {
        names.push(format!("audio{track}_rms_z"));
        names.push(format!("audio{track}_rms_rank"));
        names.push(format!("audio{track}_peak_z"));
        names.push(format!("audio{track}_flux_z"));
        names.push(format!("audio{track}_silence_z"));
        names.push(format!("audio{track}_band_low_z"));
        names.push(format!("audio{track}_band_high_z"));
        names.push(format!("audio{track}_packet_z"));
    }

    for signal in 0..CONTEXT_SIGNAL_COUNT {
        for window in 0..CONTEXT_EDGES.len() - 1 {
            let from = CONTEXT_EDGES[window] as i64;
            let to = CONTEXT_EDGES[window + 1] as i64;
            let name = CONTEXT_SIGNAL_NAMES[signal];
            names.push(format!("{name}_w{from}_{to}_mean"));
            names.push(format!("{name}_w{from}_{to}_max"));
        }

        names.push(format!("{}_delta", CONTEXT_SIGNAL_NAMES[signal]));
    }

    names
}

/// セグメント単位に集計した音声信号の入れ物（特徴量化の中間値）。
struct AudioSignals {
    rms_db: Vec<f64>,
    peak: Vec<f64>,
    flux: Vec<f64>,
    silence_rate: Vec<f64>,
    band_low_ratio: Vec<f64>,
    band_high_ratio: Vec<f64>,
    packet_bytes_per_second: Vec<f64>,
}

impl AudioSignals {
    fn empty(count: usize) -> Self {
        Self {
            rms_db: vec![0.0; count],
            peak: vec![0.0; count],
            flux: vec![0.0; count],
            silence_rate: vec![0.0; count],
            band_low_ratio: vec![0.0; count],
            band_high_ratio: vec![0.0; count],
            packet_bytes_per_second: vec![0.0; count],
        }
    }
}
