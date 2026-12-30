//! `PacketIndex`（と音声特徴）から録画 1 本分の基礎信号 `BaseSignals` を組み立てる
//! （C# `ClipTrim.Media.Analysis.BaseSignalExtractor` +
//! `FfmpegAudioFeatureExtractor` が返す `AudioFrameSample` / `TrackFeatures`）。
//!
//! 映像・音声のパケット統計は索引から作るので追加コストはほぼ 0。音声フレーム特徴だけが
//! ffmpeg の起動（[`crate::analysis::FfmpegAudioFeatureExtractor`]）または
//! symphonia の復号（[`crate::analysis::SymphoniaAudioFeatureExtractor`]）を伴う。
//! 学習は fail-open（不変条件 I5）: 音声特徴が取れなくてもパケット統計で返す。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals, DateTimeOffset, SegmentGrid,
};
use cliptrim_core::packets::PacketTrack;
use cliptrim_core::time::TimeBase;
use cliptrim_core::{PacketIndex, rescale};

use crate::cancel::CancelToken;
use crate::error::MediaResult;

/// PTS 換算済みの音声フレーム特徴（`BaseSignalAudio` の中身と同じ並び）。
#[derive(Debug, Clone, PartialEq)]
pub struct AudioFrameSample {
    /// フレーム開始 PTS（映像 time_base）。
    pub frame_start_pts: Vec<i64>,
    /// 1 フレームの長さ（映像 time_base）。
    pub frame_length_pts: i64,
    /// RMS（dBFS）。
    pub rms_db: Vec<f32>,
    /// ピーク（0〜1）。
    pub peak: Vec<f32>,
    /// ゼロ交差率（0〜1）。
    pub zero_crossing_rate: Vec<f32>,
    /// 帯域エネルギー（フレーム × 6）。
    pub band_energy_db: Vec<f32>,
    /// スペクトルフラックス。
    pub spectral_flux: Vec<f32>,
}

/// 1 トラック分の抽出結果。
#[derive(Debug, Clone, PartialEq)]
pub struct TrackFeatures {
    /// ffprobe のストリーム番号。
    pub stream_index: i32,
    /// フレーム特徴（PTS は映像 time_base へ換算済み）。
    pub frames: AudioFrameSample,
}

/// 音声トラックごとのフレーム特徴を返す実装の口（C# の
/// `FfmpegAudioFeatureExtractor.ExtractAsync` を trait 化したもの）。
/// 実装は ffmpeg 子プロセス経路と symphonia ネイティブ経路がある。
pub trait AudioFeatureExtractor: Send + Sync {
    /// `path` の音声トラックごとのフレーム特徴を返す。PTS は `video_time_base` へ
    /// 換算済み（音声 time_base のままだと映像と突き合わせられない）。
    ///
    /// `audio_stream_indices`: 音声ストリームのインデックス（ffprobe の stream index）。
    /// `audio_time_bases`: 音声ストリームの time_base（インデックスと対）。
    /// 失敗したトラックは「無かったもの」として返さない（fail-open）。
    fn extract(
        &self,
        path: &str,
        audio_stream_indices: &[i32],
        audio_time_bases: &HashMap<i32, TimeBase>,
        video_time_base: TimeBase,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<TrackFeatures>>;
}

/// `PacketIndex` から基礎信号を組み立てる（C# `BaseSignalExtractor`）。
pub struct BaseSignalExtractor {
    audio: Arc<dyn AudioFeatureExtractor>,
    extract_audio: bool,
}

impl BaseSignalExtractor {
    /// `audio`: 音声特徴の抽出。`extract_audio` が false のときは不要なので
    /// 何でもよい（[`Self::packet_only`] を使うこと）。
    pub fn new(audio: Arc<dyn AudioFeatureExtractor>, extract_audio: bool) -> Self {
        Self {
            audio,
            extract_audio,
        }
    }

    /// ffmpeg を起動せずパケット統計だけを作る構成（試験・CLI 用）。
    /// 音声抽出は呼ばれないため、抽出器には失敗だけする実装を入れておく。
    pub fn packet_only() -> Self {
        Self::new(Arc::new(NoAudioFeatureExtractor), false)
    }

    /// 索引から基礎信号を作る。音声の抽出に失敗しても映像統計だけで返す（I5）。
    pub fn extract(
        &self,
        index: &PacketIndex,
        header: Option<BaseSignalHeader>,
        cancel: &CancelToken,
    ) -> MediaResult<BaseSignals> {
        let grid = create_grid(index);
        let video = build_video_signals(index, &grid);
        let audio = if self.extract_audio {
            self.build_audio_signals(index, &grid, cancel)?
        } else {
            build_audio_packet_only_signals(index, &grid)
        };
        Ok(BaseSignals::new(
            grid,
            header.unwrap_or_else(|| create_header(index, None)),
            video,
            audio,
        )?)
    }

    fn build_audio_signals(
        &self,
        index: &PacketIndex,
        grid: &SegmentGrid,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<BaseSignalAudio>> {
        let packet_only = build_audio_packet_only_signals(index, grid);
        if packet_only.is_empty() {
            return Ok(packet_only);
        }

        let audio_tracks: Vec<&PacketTrack> = index
            .audio_tracks()
            .take(BaseSignals::MAXIMUM_AUDIO_TRACKS)
            .collect();
        let indices: Vec<i32> = audio_tracks
            .iter()
            .map(|track| track.descriptor().index)
            .collect();
        let time_bases: HashMap<i32, TimeBase> = audio_tracks
            .iter()
            .map(|track| (track.descriptor().index, track.time_base()))
            .collect();

        let extracted = match self.audio.extract(
            index.source_path(),
            &indices,
            &time_bases,
            index.video().time_base(),
            cancel,
        ) {
            Ok(list) => list,
            // 中止はそのまま伝える。それ以外は音声特徴が取れなくても
            // パケット統計で学習を続ける（I5）。
            Err(error) if error.is_cancelled() => return Err(error),
            Err(_) => return Ok(packet_only),
        };

        let by_stream: HashMap<i32, &TrackFeatures> = extracted
            .iter()
            .map(|track| (track.stream_index, track))
            .collect();
        let mut result = Vec::with_capacity(packet_only.len());
        for track in audio_tracks {
            let packet_bytes = build_audio_packet_bytes(track, grid, index.video().time_base());
            let Some(features) = by_stream.get(&track.descriptor().index) else {
                result.push(empty_audio(grid, packet_bytes));
                continue;
            };
            if features.frames.frame_start_pts.is_empty() {
                result.push(empty_audio(grid, packet_bytes));
                continue;
            }

            let frames = &features.frames;
            // PCM 先頭を 0 基準で生成した frame_start_pts に、音声トラックの開始 PTS オフセット
            // （映像 time_base 換算済み）を加算して映像セグメントと正確に揃える。
            let start_offset_pts = if !track.is_empty() && frames.frame_start_pts[0] == 0 {
                let audio_tb = track.time_base();
                let video_tb = index.video().time_base();
                if audio_tb == video_tb {
                    track.start_pts()
                } else {
                    rescale(track.start_pts(), audio_tb, video_tb).unwrap_or(0)
                }
            } else {
                0
            };
            let frame_start_pts = if start_offset_pts != 0 {
                frames
                    .frame_start_pts
                    .iter()
                    .map(|&pts| pts.saturating_add(start_offset_pts))
                    .collect()
            } else {
                frames.frame_start_pts.clone()
            };
            result.push(BaseSignalAudio {
                segment_count: grid.count(),
                packet_bytes,
                frame_start_pts,
                frame_length_pts: frames.frame_length_pts,
                rms_db: frames.rms_db.clone(),
                peak: frames.peak.clone(),
                zero_crossing_rate: frames.zero_crossing_rate.clone(),
                band_energy_db: frames.band_energy_db.clone(),
                spectral_flux: frames.spectral_flux.clone(),
            });
        }

        Ok(result)
    }
}

/// 索引の安全境界からセグメント列を作る（学習の単位）。
pub fn create_grid(index: &PacketIndex) -> SegmentGrid {
    SegmentGrid::new(
        index.safe_boundary_pts(),
        index.video().start_pts(),
        index.video().end_pts(),
    )
}

/// 録画レベルの情報を索引から組み立てる（ファイル名・フォルダ・解像度・fps）。
pub fn create_header(index: &PacketIndex, captured_at: Option<DateTimeOffset>) -> BaseSignalHeader {
    let path = index.source_path();
    let video = index.video().descriptor().video.as_ref();
    let (rate_numerator, rate_denominator) =
        parse_frame_rate(video.map(|v| v.average_frame_rate.as_str()));
    BaseSignalHeader {
        video_time_base_numerator: index.video().time_base().numerator() as i32,
        video_time_base_denominator: index.video().time_base().denominator() as i32,
        video_end_pts: index.video().end_pts(),
        file_name: Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        directory: Path::new(path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        width: video.map(|v| v.width).unwrap_or(0),
        height: video.map(|v| v.height).unwrap_or(0),
        frame_rate_numerator: rate_numerator,
        frame_rate_denominator: rate_denominator,
        captured_at: captured_at.unwrap_or_else(DateTimeOffset::utc_now),
    }
}

/// セグメントごとの映像パケット統計（索引から追加コスト 0 で作れる）。
pub fn build_video_signals(index: &PacketIndex, grid: &SegmentGrid) -> BaseSignalVideo {
    let count = grid.count();
    let mut total_bytes = vec![0i64; count];
    let mut key_frame_bytes = vec![0i64; count];
    let mut max_frame_bytes = vec![0i32; count];
    let mut frame_count = vec![0i32; count];
    if count == 0 {
        return BaseSignalVideo {
            segment_count: 0,
            total_bytes,
            key_frame_bytes,
            max_frame_bytes,
            frame_count,
        };
    }

    for packet in index.video().packets() {
        let segment = clamp_segment(grid, packet.pts);
        total_bytes[segment] += i64::from(packet.size);
        frame_count[segment] += 1;
        if packet.size > max_frame_bytes[segment] {
            max_frame_bytes[segment] = packet.size;
        }
        if packet.is_key() {
            key_frame_bytes[segment] += i64::from(packet.size);
        }
    }

    BaseSignalVideo {
        segment_count: count,
        total_bytes,
        key_frame_bytes,
        max_frame_bytes,
        frame_count,
    }
}

/// セグメントごとの音声パケット合計バイト。`track` の PTS は音声 time_base なので、
/// 映像 time_base の区切りへ換算してから数える（換算しないと別のセグメントに寄る）。
pub fn build_audio_packet_bytes(
    track: &PacketTrack,
    grid: &SegmentGrid,
    video_time_base: TimeBase,
) -> Vec<i64> {
    let mut bytes = vec![0i64; grid.count()];
    if grid.count() == 0 || track.is_empty() {
        return bytes;
    }

    let audio_time_base = track.time_base();
    for packet in track.packets() {
        let pts = if audio_time_base == video_time_base {
            packet.pts
        } else {
            let Ok(rescaled) = rescale(packet.pts, audio_time_base, video_time_base) else {
                continue;
            };
            rescaled
        };
        bytes[clamp_segment(grid, pts)] += i64::from(packet.size);
    }

    bytes
}

/// ffmpeg を起動せずに作る音声信号（パケット統計のみ、フレーム特徴は空）。
/// 音声特徴の抽出が使えない環境でも、学習記録の形は保つ。
pub fn build_audio_packet_only_signals(
    index: &PacketIndex,
    grid: &SegmentGrid,
) -> Vec<BaseSignalAudio> {
    let video_time_base = index.video().time_base();
    index
        .audio_tracks()
        .take(BaseSignals::MAXIMUM_AUDIO_TRACKS)
        .map(|track| BaseSignalAudio {
            segment_count: grid.count(),
            packet_bytes: build_audio_packet_bytes(track, grid, video_time_base),
            frame_start_pts: Vec::new(),
            frame_length_pts: 0,
            rms_db: Vec::new(),
            peak: Vec::new(),
            zero_crossing_rate: Vec::new(),
            band_energy_db: Vec::new(),
            spectral_flux: Vec::new(),
        })
        .collect()
}

fn empty_audio(grid: &SegmentGrid, packet_bytes: Vec<i64>) -> BaseSignalAudio {
    BaseSignalAudio {
        segment_count: grid.count(),
        packet_bytes,
        frame_start_pts: Vec::new(),
        frame_length_pts: 0,
        rms_db: Vec::new(),
        peak: Vec::new(),
        zero_crossing_rate: Vec::new(),
        band_energy_db: Vec::new(),
        spectral_flux: Vec::new(),
    }
}

/// PTS が属するセグメント。範囲外（映像より後ろの音声など）は端へ寄せる。
fn clamp_segment(grid: &SegmentGrid, pts: i64) -> usize {
    let index = grid.index_containing(pts);
    if index >= grid.count() {
        grid.count() - 1
    } else {
        index
    }
}

/// 16kHz モノラル s16le の PCM から `TrackFeatures` を組み立てる共有部
/// （ffmpeg 経路と symphonia 経路で同じ計算にする）。
pub(crate) fn track_features_from_pcm(
    pcm: &[u8],
    stream_index: i32,
    audio_time_base: Option<TimeBase>,
    video_time_base: TimeBase,
) -> MediaResult<Option<TrackFeatures>> {
    if pcm.len() < super::audio_frame::WINDOW_SAMPLES * 2 {
        return Ok(None);
    }

    let analysis = super::audio_frame::analyze(pcm);
    if analysis.frame_count() == 0 {
        return Ok(None);
    }

    // サンプル番号（1/16000）→ 映像 time_base へ直接換算する（二段階の床丸め誤差を避ける）。
    let _ = audio_time_base;
    let sample_time_base = TimeBase::new(1, super::audio_frame::SAMPLE_RATE as i64).unwrap();
    let mut frame_pts = Vec::with_capacity(analysis.frame_count());
    for &start in &analysis.frame_start_samples {
        frame_pts.push(
            rescale(start, sample_time_base, video_time_base).map_err(|e| {
                crate::error::MediaError::tool(format!("PTS 換算に失敗しました: {e}"))
            })?,
        );
    }
    let frame_length_pts = rescale(
        super::audio_frame::HOP_SAMPLES as i64,
        sample_time_base,
        video_time_base,
    )
    .map_err(|e| crate::error::MediaError::tool(format!("PTS 換算に失敗しました: {e}")))?
    .max(1);

    Ok(Some(TrackFeatures {
        stream_index,
        frames: AudioFrameSample {
            frame_start_pts: frame_pts,
            frame_length_pts,
            rms_db: analysis.rms_db,
            peak: analysis.peak,
            zero_crossing_rate: analysis.zero_crossing_rate,
            band_energy_db: analysis.band_energy_db,
            spectral_flux: analysis.spectral_flux,
        },
    }))
}

/// ffprobe の `avg_frame_rate`（"240/1" 形式）を分子・分母へ。読めなければ (0, 0)。
fn parse_frame_rate(text: Option<&str>) -> (i32, i32) {
    let Some(text) = text else { return (0, 0) };
    if text.trim().is_empty() {
        return (0, 0);
    }
    let Some(separator) = text.find('/') else {
        return (0, 0);
    };
    if separator == 0 || separator == text.len() - 1 {
        return (0, 0);
    }
    let Ok(numerator) = text[..separator].trim().parse::<i32>() else {
        return (0, 0);
    };
    let Ok(denominator) = text[separator + 1..].trim().parse::<i32>() else {
        return (0, 0);
    };
    if numerator <= 0 || denominator <= 0 {
        return (0, 0);
    }
    (numerator, denominator)
}

/// `packet_only` 構成の差し込み口。呼ばれない想定だが trait を満たすために置く。
struct NoAudioFeatureExtractor;

impl AudioFeatureExtractor for NoAudioFeatureExtractor {
    fn extract(
        &self,
        _path: &str,
        _audio_stream_indices: &[i32],
        _audio_time_bases: &HashMap<i32, TimeBase>,
        _video_time_base: TimeBase,
        _cancel: &CancelToken,
    ) -> MediaResult<Vec<TrackFeatures>> {
        Ok(Vec::new())
    }
}
