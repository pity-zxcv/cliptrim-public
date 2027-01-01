//! 試験と U1 用の偽の backend。design/mock/index.html（v3）と同じ形の
//! 合成データを返す。ディスク・ffmpeg・mpv・学習には一切触れない。
//!
//! ジョブは実時間で進む（`start_*` → `job_status` で fraction が進み、
//! 時間が来ると Completed になり結果が getter から取れる）。試験では
//! [`FakeBackend::instant`] ですべてのジョブを即座に完了させられる。

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cliptrim_core::{
    AudioStreamInfo, AutomationLevel, EligibilityResult, ExportProgress, LearningStatus, MediaTime,
    PacketEntry, PacketFlags, PacketIndex, PacketTrack, ReviewState, SourceIdentity,
    StreamDescriptor, StreamKind, TimeBase, Timestamp, VideoStreamInfo,
};

use crate::backend::*;

/// 偽のジョブがかかる時間。既定値は実機の体感に近い遅延にしてある
/// （一覧が一瞬で出ないこと・進行が見えることの確認用）。
#[derive(Debug, Clone)]
pub struct FakeJobDurations {
    pub index: Duration,
    pub thumbnails: Duration,
    pub waveform: Duration,
    pub suggestion: Duration,
    pub export: Duration,
    pub verification: Duration,
    pub delete: Duration,
}

impl Default for FakeJobDurations {
    fn default() -> Self {
        Self {
            index: Duration::from_millis(400),
            thumbnails: Duration::from_millis(800),
            waveform: Duration::from_millis(500),
            suggestion: Duration::from_millis(250),
            export: Duration::from_millis(2000),
            verification: Duration::from_millis(3000),
            delete: Duration::from_millis(300),
        }
    }
}

impl FakeJobDurations {
    /// 全ジョブが最初の `job_status` で Completed になる（試験用）。
    pub fn instant() -> Self {
        Self {
            index: Duration::ZERO,
            thumbnails: Duration::ZERO,
            waveform: Duration::ZERO,
            suggestion: Duration::ZERO,
            export: Duration::ZERO,
            verification: Duration::ZERO,
            delete: Duration::ZERO,
        }
    }
}

const VIDEO_NUM: i64 = 1;
const VIDEO_DEN: i64 = 15360;
const AUDIO_DEN: i64 = 48000;
const FPS: i64 = 240;
const FRAME_TICKS: i64 = VIDEO_DEN / FPS; // 64
const AAC_FRAME_TICKS: i64 = 1024;

fn video_base() -> TimeBase {
    TimeBase::new_unchecked(VIDEO_NUM, VIDEO_DEN)
}

fn audio_base() -> TimeBase {
    TimeBase::new_unchecked(1, AUDIO_DEN)
}

#[derive(Debug, Clone)]
struct FakeRecording {
    path: PathBuf,
    file_name: String,
    size: i64,
    last_write: Timestamp,
    is_writing: bool,
    state: RecordingState,
    /// 長さ（映像 tick 数）。
    duration_ticks: i64,
    /// 提案の開始（映像 tick）。
    suggested_start_ticks: Option<i64>,
    saved_ranges: Vec<TimeRange>,
    verified: bool,
    attention: Vec<AttentionFlag>,
    thumb_seed: u32,
    /// 照合の世代（保存・強検証のたびに進む）。
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Index,
    Thumbnails,
    Waveform,
    Suggestion,
    Export,
    Verification,
    Delete,
}

struct Job {
    kind: JobKind,
    path: PathBuf,
    started: Instant,
    duration: Duration,
    done: bool,
    cancelled: bool,
}

#[derive(Default)]
struct Inner {
    dir: Option<PathBuf>,
    current: Option<PathBuf>,
    recordings: Vec<FakeRecording>,
    jobs: HashMap<u64, Job>,
    next_job: u64,
    events: VecDeque<BackendEvent>,
    indexes: HashMap<PathBuf, Arc<PacketIndex>>,
    waveform_ready: Vec<PathBuf>,
    thumbs_ready: Vec<PathBuf>,
    /// request_row_thumb の呼び出し記録（テスト用）。
    row_thumb_requests: Vec<PathBuf>,
    suggestion_ready: Vec<PathBuf>,
    export: HashMap<PathBuf, ExportState>,
    /// 保存を完了時に失敗させる試験用の理由。
    export_failures: HashMap<PathBuf, String>,
    /// 保存の起動を拒否する試験用の理由。
    export_rejections: HashMap<PathBuf, String>,
    /// 索引づくりを失敗させる試験用の理由。
    index_failures: HashMap<PathBuf, String>,
    /// 削除・ごみ箱への移動を失敗させる試験用の理由。
    delete_failures: HashMap<PathBuf, String>,
    verification: HashMap<PathBuf, VerificationState>,
    settings: AppSettings,
    learning: Option<LearningInfo>,
}

/// 合成データを返す `Backend`。U1 の画面実装と backend 呼び出しの試験用。
#[derive(Clone)]
pub struct FakeBackend {
    // Arc で共有: 試験が Controller に渡したあとも注入口を操作できるように。
    inner: Arc<Mutex<Inner>>,
    durations: FakeJobDurations,
    confirmation_playback_probe: Arc<AtomicBool>,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBackend {
    /// mock と同じ並びの録画一覧を持つ偽物。実時間でジョブが進む。
    pub fn new() -> Self {
        Self::with_durations(FakeJobDurations::default())
    }

    /// 全ジョブが即座に完了する偽物（試験用）。
    pub fn instant() -> Self {
        Self::with_durations(FakeJobDurations::instant())
    }

    /// その録画の保存を完了時に失敗させる（試験用）。
    pub fn fail_export(&self, path: &Path, message: &str) {
        self.inner
            .lock()
            .unwrap()
            .export_failures
            .insert(path.to_path_buf(), message.to_string());
    }

    /// その録画の保存の起動を拒否する（試験用）。
    pub fn reject_export(&self, path: &Path, message: &str) {
        self.inner
            .lock()
            .unwrap()
            .export_rejections
            .insert(path.to_path_buf(), message.to_string());
    }

    /// その録画の索引づくりを失敗させる（試験用）。
    pub fn fail_index(&self, path: &Path, message: &str) {
        self.inner
            .lock()
            .unwrap()
            .index_failures
            .insert(path.to_path_buf(), message.to_string());
    }

    /// 索引づくりの失敗の注入を外す（試験用）。
    pub fn fail_index_clear(&self, path: &Path) {
        self.inner.lock().unwrap().index_failures.remove(path);
    }

    /// その録画の削除・ごみ箱への移動を失敗させる（試験用）。
    pub fn fail_delete(&self, path: &Path, message: &str) {
        self.inner
            .lock()
            .unwrap()
            .delete_failures
            .insert(path.to_path_buf(), message.to_string());
    }

    #[cfg(test)]
    pub(crate) fn confirmation_playback_probe(&self) -> Arc<AtomicBool> {
        self.confirmation_playback_probe.clone()
    }

    pub fn with_durations(durations: FakeJobDurations) -> Self {
        let inner = Inner {
            settings: AppSettings::default(),
            learning: Some(LearningInfo {
                status: LearningStatus {
                    level: AutomationLevel::Suggest,
                    example_count: 34,
                    required_example_count: 40,
                    model_id: Some("fake-model-v3".to_string()),
                    last_evaluated_at_utc_ticks: None,
                    summary: "学習 34 本・提案".to_string(),
                },
                enabled: true,
                keep_length_histogram: vec![0, 1, 2, 3, 6, 9, 7, 4, 2, 1, 1, 0],
                accepted_ratio: Some(0.82),
                typical_keep_seconds: Some((40, 55)),
                histogram_bounds_seconds: Some((10.0, 120.0)),
                effectiveness: Some(cliptrim_learn::metrics::LearningEffectivenessSummary {
                    window: 10,
                    sample_count: 10,
                    proposal_count: 10,
                    adoption_rate: Some(0.7),
                    correction_median_seconds: Some(1.4),
                    series: [2.8, 1.7, 0.0, 1.2, 0.0, 2.1, 0.8, 0.0, 1.4, 0.0]
                        .iter()
                        .enumerate()
                        .map(
                            |(i, seconds)| cliptrim_learn::metrics::LearningMetricPoint {
                                correction_seconds: Some(*seconds),
                                accepted: seconds.abs() < 1e-9,
                                excluded: false,
                                has_suggestion: true,
                                restored: i < 5,
                            },
                        )
                        .collect(),
                }),
            }),
            ..Inner::default()
        };
        Self {
            inner: Arc::new(Mutex::new(inner)),
            durations,
            confirmation_playback_probe: Arc::new(AtomicBool::new(false)),
        }
    }

    /// ジョブの完了を確定させ、結果・イベントへ反映する（全 public メソッドの先頭で呼ぶ）。
    fn poll(&self, inner: &mut Inner) {
        let now = Instant::now();
        let finished: Vec<(u64, PathBuf, JobKind)> = inner
            .jobs
            .iter_mut()
            .filter(|(_, j)| !j.done && !j.cancelled && now.duration_since(j.started) >= j.duration)
            .map(|(id, j)| {
                j.done = true;
                (*id, j.path.clone(), j.kind)
            })
            .collect();
        for (id, path, kind) in finished {
            match kind {
                JobKind::Index => {
                    // 失敗の注入がある録画は ready にしない（job_status が Failed を返す）。
                    if !inner.index_failures.contains_key(&path) {
                        inner
                            .events
                            .push_back(BackendEvent::IndexReady { path: path.clone() });
                    }
                }
                JobKind::Thumbnails => {
                    inner.thumbs_ready.push(path.clone());
                    inner
                        .events
                        .push_back(BackendEvent::ThumbnailsChanged { path: path.clone() });
                }
                JobKind::Waveform => {
                    inner.waveform_ready.push(path.clone());
                    inner
                        .events
                        .push_back(BackendEvent::WaveformReady { path: path.clone() });
                }
                JobKind::Suggestion => {
                    inner.suggestion_ready.push(path.clone());
                    inner
                        .events
                        .push_back(BackendEvent::SuggestionChanged { path: path.clone() });
                }
                JobKind::Export => {
                    let failure = inner.export_failures.remove(&path);
                    Self::finish_export(inner, &path, failure.as_deref());
                    inner
                        .events
                        .push_back(BackendEvent::ExportChanged { path: path.clone() });
                    inner.events.push_back(BackendEvent::ExportFinished {
                        path: path.clone(),
                        succeeded: failure.is_none(),
                        message: failure,
                    });
                }
                JobKind::Verification => {
                    inner
                        .verification
                        .insert(path.clone(), VerificationState::Ready);
                    if let Some(rec) = inner.recordings.iter_mut().find(|r| r.path == path) {
                        rec.verified = true;
                        rec.generation += 1;
                    }
                    inner
                        .events
                        .push_back(BackendEvent::VerificationChanged { path: path.clone() });
                    inner.events.push_back(BackendEvent::RecordingsChanged);
                }
                JobKind::Delete => {
                    let failure = inner.delete_failures.remove(&path);
                    let mut freed = 0;
                    if failure.is_none()
                        && let Some(rec) = inner.recordings.iter_mut().find(|r| r.path == path)
                    {
                        rec.state = RecordingState::Deleted;
                        freed = Self::freed_of(rec);
                    }
                    inner.events.push_back(BackendEvent::SourceRemoved {
                        path: path.clone(),
                        removed: failure.is_none(),
                        freed_bytes: freed,
                        message: failure,
                    });
                    inner.events.push_back(BackendEvent::RecordingsChanged);
                }
            }
            inner
                .events
                .push_back(BackendEvent::JobChanged { job: JobId(id) });
        }
    }

    /// 保存ジョブの完了: 成功なら録画を Saved に戻し、強検証を未実施へ戻す。
    /// saved_ranges は `start_export` の時点で控えてある。
    fn finish_export(inner: &mut Inner, path: &Path, failure: Option<&str>) {
        if let Some(state) = inner.export.get_mut(path) {
            state.running = false;
            if let (Some(message), Some(result)) = (failure, state.result.as_mut())
                && let Some(first) = result.clips.first_mut()
            {
                first.succeeded = false;
                first.error_message = Some(message.to_string());
            }
        }
        if let Some(rec) = inner.recordings.iter_mut().find(|r| r.path == path) {
            if failure.is_some() {
                rec.state = RecordingState::Failed;
            } else {
                rec.state = RecordingState::Saved;
                rec.verified = false;
                rec.generation += 1;
            }
        }
        if failure.is_none() {
            inner
                .verification
                .insert(path.to_path_buf(), VerificationState::None);
        }
    }

    fn start_job(
        &self,
        inner: &mut Inner,
        kind: JobKind,
        path: &Path,
        duration: Duration,
    ) -> JobId {
        inner.next_job += 1;
        let id = inner.next_job;
        inner.jobs.insert(
            id,
            Job {
                kind,
                path: path.to_path_buf(),
                started: Instant::now(),
                duration,
                done: false,
                cancelled: false,
            },
        );
        inner
            .events
            .push_back(BackendEvent::JobChanged { job: JobId(id) });
        JobId(id)
    }

    fn freed_of(rec: &FakeRecording) -> i64 {
        let kept: i64 = rec
            .saved_ranges
            .iter()
            .map(|r| r.end.ticks() - r.start.ticks())
            .sum();
        rec.size - (rec.size as f64 * kept as f64 / rec.duration_ticks as f64) as i64
    }

    fn find_recording<'a>(inner: &'a Inner, path: &Path) -> BackendResult<&'a FakeRecording> {
        inner
            .recordings
            .iter()
            .find(|r| r.path == path)
            .ok_or_else(|| BackendError::NotFound(path.display().to_string()))
    }

    fn recording_state(inner: &Inner, rec: &FakeRecording) -> RecordingState {
        if rec.is_writing {
            RecordingState::Recording
        } else if matches!(
            rec.state,
            RecordingState::Saved
                | RecordingState::Exporting
                | RecordingState::Deleted
                | RecordingState::Failed
        ) || (inner.current.as_deref() != Some(rec.path.as_path())
            && rec.state == RecordingState::Skipped)
        {
            rec.state
        } else if inner.current.as_deref() == Some(rec.path.as_path()) {
            RecordingState::Editing
        } else if inner.suggestion_ready.contains(&rec.path) {
            RecordingState::Suggested
        } else if inner
            .jobs
            .values()
            .any(|j| j.kind == JobKind::Suggestion && j.path == rec.path && !j.done && !j.cancelled)
        {
            RecordingState::Preparing
        } else {
            RecordingState::Unprocessed
        }
    }

    fn to_item(inner: &Inner, rec: &FakeRecording) -> RecordingItem {
        let duration = MediaTime::new(rec.duration_ticks, video_base());
        RecordingItem {
            path: rec.path.clone(),
            file_name: rec.file_name.clone(),
            size: rec.size,
            last_write_time: rec.last_write,
            is_writing: rec.is_writing,
            state: Self::recording_state(inner, rec),
            duration: Some(duration),
            thumbnail: Some(fake_thumbnail(
                rec.thumb_seed,
                rec.duration_ticks - 5 * VIDEO_DEN,
            )),
            suggestion: if inner.suggestion_ready.contains(&rec.path) || !rec.is_writing {
                rec.suggested_start_ticks.map(|start| SuggestedSummary {
                    ranges: vec![TimeRange {
                        start: MediaTime::new(start, video_base()),
                        end: duration,
                    }],
                    label: "いつもの切り方に近い".to_string(),
                })
            } else {
                None
            },
            saved_ranges: rec.saved_ranges.clone(),
            verified: rec.verified,
        }
    }

    fn build_index(&self, rec: &FakeRecording) -> PacketIndex {
        let video = video_base();
        let audio = audio_base();
        let frames = rec.duration_ticks / FRAME_TICKS;
        let mut packets = Vec::with_capacity(frames as usize);
        let mut offset = 0i64;
        for i in 0..frames {
            let key = i % FPS == 0;
            let size = if key { 140_000 } else { 55_000 };
            packets.push(PacketEntry {
                ordinal: i as i32,
                pts: i * FRAME_TICKS,
                dts: i * FRAME_TICKS,
                duration: FRAME_TICKS,
                file_offset: offset,
                size,
                flags: if key { PacketFlags::KEY.bits() } else { 0 },
            });
            offset += size as i64;
        }
        let video_track = PacketTrack::new(
            StreamDescriptor {
                index: 0,
                kind: StreamKind::Video,
                codec_name: "hevc".to_string(),
                codec_tag: "hvc1".to_string(),
                time_base: video,
                duration_ticks: Some(rec.duration_ticks),
                codec_config_hash: "fake".to_string(),
                video: Some(VideoStreamInfo {
                    width: 2560,
                    height: 1440,
                    coded_width: 2560,
                    coded_height: 1440,
                    pixel_format: "yuv420p".to_string(),
                    profile: "Main".to_string(),
                    level: Some(153),
                    color_range: "limited".to_string(),
                    color_space: "bt709".to_string(),
                    color_transfer: "bt709".to_string(),
                    color_primaries: "bt709".to_string(),
                    sample_aspect_ratio: "1:1".to_string(),
                    display_aspect_ratio: "16:9".to_string(),
                    has_b_frames: true,
                    average_frame_rate: "240/1".to_string(),
                    extradata_size: 128,
                }),
                audio: None,
                language: None,
                handler_name: None,
                is_default: true,
            },
            packets,
        );
        let audio_frames = rec.duration_ticks * AUDIO_DEN / VIDEO_DEN / AAC_FRAME_TICKS;
        let audio_packets: Vec<PacketEntry> = (0..audio_frames)
            .map(|i| PacketEntry {
                ordinal: i as i32,
                pts: i * AAC_FRAME_TICKS,
                dts: i * AAC_FRAME_TICKS,
                duration: AAC_FRAME_TICKS,
                file_offset: offset + i * 480,
                size: 480,
                flags: PacketFlags::KEY.bits(),
            })
            .collect();
        let audio_track = PacketTrack::new(
            StreamDescriptor {
                index: 1,
                kind: StreamKind::Audio,
                codec_name: "aac".to_string(),
                codec_tag: "mp4a".to_string(),
                time_base: audio,
                duration_ticks: Some(rec.duration_ticks * AUDIO_DEN / VIDEO_DEN),
                codec_config_hash: "fake".to_string(),
                video: None,
                audio: Some(AudioStreamInfo {
                    sample_rate: 48000,
                    channels: 2,
                    channel_layout: "stereo".to_string(),
                    profile: "LC".to_string(),
                    initial_padding: Some(1024),
                }),
                language: None,
                handler_name: None,
                is_default: false,
            },
            audio_packets,
        );
        let safe: Vec<i64> = (0..frames)
            .filter(|i| i % FPS == 0)
            .map(|i| i * FRAME_TICKS)
            .collect();
        let identity = SourceIdentity::new(
            rec.path.to_string_lossy(),
            "FAKEVOL",
            rec.thumb_seed.to_string(),
            rec.size,
            rec.last_write,
            Timestamp::from_system_time(SystemTime::now()),
            "",
        );
        PacketIndex::new(identity, vec![video_track, audio_track], safe, video)
            .expect("fake index には必ず映像トラックがある")
    }
}

/// 擬似的なフレーム画像（mock の drawFrame 相当。時刻とシードで決定的なグラデーション）。
fn fake_thumbnail(seed: u32, ticks: i64) -> ThumbnailImage {
    const W: usize = 160;
    const H: usize = 90;
    let t = (ticks.max(0) as f64 / VIDEO_DEN as f64) as u32;
    let s = seed.wrapping_mul(31).wrapping_add(t / 22);
    let mut px = vec![0u8; W * H * 4];
    let palettes: [[u8; 3]; 4] = [
        [0x86, 0xa7, 0xc8],
        [0xc9, 0xb7, 0xd9],
        [0x3f, 0x4a, 0x5a],
        [0x94, 0xae, 0xc6],
    ];
    let top = palettes[(s as usize) % palettes.len()];
    let bottom = [top[0] / 3, top[1] / 3, top[2] / 3];
    for y in 0..H {
        for x in 0..W {
            let k = (y * 255 / H) as u32;
            let i = (y * W + x) * 4;
            px[i] = (top[2] as u32 * (255 - k) / 255 + bottom[2] as u32 * k / 255) as u8;
            px[i + 1] = (top[1] as u32 * (255 - k) / 255 + bottom[1] as u32 * k / 255) as u8;
            px[i + 2] = (top[0] as u32 * (255 - k) / 255 + bottom[0] as u32 * k / 255) as u8;
            px[i + 3] = 255;
        }
    }
    ThumbnailImage {
        width: W as u32,
        height: H as u32,
        bgra: px.into(),
    }
}

fn fake_waveform(duration_ticks: i64, suggested_start: i64, seed: u32) -> WaveformData {
    const N: usize = 1200;
    let mut peaks = Vec::with_capacity(N);
    let mut s = seed.wrapping_mul(31) | 1;
    let dur_s = duration_ticks as f64 / VIDEO_DEN as f64;
    let sug_s = suggested_start as f64 / VIDEO_DEN as f64;
    for i in 0..N {
        let t = i as f64 / N as f64 * dur_s;
        let act = 0.12f64
            .max((-((t - sug_s - 18.0).powi(2)) / 60.0).exp())
            .max((-((t - dur_s + 8.0).powi(2)) / 20.0).exp());
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        let r = (s >> 8) as f64 / 16_777_216.0;
        peaks.push(((0.08 + act * 0.85) * (0.45 + r * 0.55)).min(1.0) as f32);
    }
    WaveformData {
        peaks: peaks.into(),
    }
}

impl Backend for FakeBackend {
    fn is_demo(&self) -> bool {
        true
    }

    fn recordings_dir(&self) -> Option<PathBuf> {
        self.inner.lock().unwrap().dir.clone()
    }

    fn set_recordings_dir(&self, dir: PathBuf) -> BackendResult<()> {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .recordings
            .iter()
            .all(|r| r.path.parent() != Some(dir.as_path()))
        {
            // 初回: mock と同じ並びを合成する。
            let now = Timestamp::from_system_time(SystemTime::now());
            let mk = |name: &str,
                      secs_ago: i64,
                      dur_s: f64,
                      sug_s: Option<f64>,
                      size: i64,
                      seed: u32,
                      state: RecordingState,
                      verified: bool|
             -> FakeRecording {
                let path = dir.join(name);
                FakeRecording {
                    path,
                    file_name: name.to_string(),
                    size,
                    last_write: Timestamp::from_utc_ticks(now.utc_ticks() - secs_ago * 10_000_000),
                    is_writing: state == RecordingState::Recording,
                    state,
                    duration_ticks: (dur_s * VIDEO_DEN as f64) as i64,
                    suggested_start_ticks: sug_s.map(|s| (s * VIDEO_DEN as f64) as i64),
                    saved_ranges: Vec::new(),
                    verified,
                    attention: Vec::new(),
                    thumb_seed: seed,
                    generation: 1,
                }
            };
            let mut recs = vec![
                mk(
                    "Replay 2026-11-07 15-02-11.mp4",
                    7000,
                    179.1,
                    None,
                    2_310_000_000,
                    1,
                    RecordingState::Saved,
                    true,
                ),
                mk(
                    "Replay 2026-11-07 15-06-40.mp4",
                    6500,
                    179.0,
                    None,
                    2_360_000_000,
                    2,
                    RecordingState::Saved,
                    true,
                ),
                mk(
                    "Replay 2026-11-07 15-13-25.mp4",
                    6000,
                    179.1,
                    None,
                    2_380_000_000,
                    3,
                    RecordingState::Saved,
                    false,
                ),
                mk(
                    "Replay 2026-11-07 15-19-02.mp4",
                    5500,
                    179.0,
                    Some(141.6),
                    2_290_000_000,
                    4,
                    RecordingState::Unprocessed,
                    false,
                ),
                mk(
                    "Replay 2026-11-07 15-24-48.mp4",
                    5000,
                    179.1,
                    Some(126.0),
                    2_400_000_000,
                    5,
                    RecordingState::Unprocessed,
                    false,
                ),
                mk(
                    "Replay 2026-11-07 15-31-15.mp4",
                    4500,
                    179.0,
                    Some(98.2),
                    2_330_000_000,
                    6,
                    RecordingState::Unprocessed,
                    false,
                ),
                mk(
                    "Replay 2026-11-07 15-37-02.mp4",
                    4000,
                    179.1,
                    Some(147.9),
                    2_350_000_000,
                    7,
                    RecordingState::Unprocessed,
                    false,
                ),
                mk(
                    "Replay 2026-11-07 15-42-51.mp4",
                    500,
                    72.3,
                    None,
                    940_000_000,
                    8,
                    RecordingState::Recording,
                    false,
                ),
            ];
            // 保存済み 3 本に残した範囲を付ける（うち 1 本は枠外の盛り上がりあり）。
            for (i, rec) in recs.iter_mut().enumerate().take(3) {
                let keep_start =
                    rec.duration_ticks - ((48.0 + i as f64 * 6.0) * VIDEO_DEN as f64) as i64;
                rec.saved_ranges = vec![TimeRange {
                    start: MediaTime::new(keep_start, video_base()),
                    end: MediaTime::new(rec.duration_ticks, video_base()),
                }];
            }
            recs[1].attention = vec![AttentionFlag {
                at: MediaTime::new(62 * VIDEO_DEN, video_base()),
                label: "銃声が続く".to_string(),
                dismissed: false,
            }];
            inner.recordings = recs;
        }
        inner.dir = Some(dir);
        inner.events.push_back(BackendEvent::RecordingsChanged);
        Ok(())
    }

    fn list_recordings(&self) -> BackendResult<Vec<RecordingItem>> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if inner.dir.is_none() {
            return Err(BackendError::NoRecordingsDir);
        }
        Ok(inner
            .recordings
            .iter()
            .map(|r| Self::to_item(&inner, r))
            .collect())
    }

    fn open_recording(&self, path: &Path) -> BackendResult<RecordingSummary> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let rec = Self::find_recording(&inner, path)?;
        if rec.is_writing {
            return Err(BackendError::StillWriting(path.display().to_string()));
        }
        let summary = RecordingSummary {
            identity: SourceIdentity::new(
                rec.path.to_string_lossy(),
                "FAKEVOL",
                rec.thumb_seed.to_string(),
                rec.size,
                rec.last_write,
                Timestamp::from_system_time(SystemTime::now()),
                "",
            ),
            duration: MediaTime::new(rec.duration_ticks, video_base()),
            video: VideoSummary {
                width: 2560,
                height: 1440,
                frame_rate_label: "240fps".to_string(),
                codec_label: "HEVC".to_string(),
            },
            audio_track_count: 1,
            eligibility: EligibilityResult::supported(vec![]),
            is_writing: rec.is_writing,
        };
        inner.current = Some(path.to_path_buf());
        inner.events.push_back(BackendEvent::RecordingsChanged);
        Ok(summary)
    }

    fn start_index(&self, path: &Path) -> JobId {
        let mut inner = self.inner.lock().unwrap();
        self.start_job(&mut inner, JobKind::Index, path, self.durations.index)
    }

    fn index(&self, path: &Path) -> Option<Arc<PacketIndex>> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if let Some(index) = inner.indexes.get(path) {
            return Some(index.clone());
        }
        let done = inner
            .jobs
            .values()
            .any(|j| matches!(j.kind, JobKind::Index) && j.path.as_path() == path && j.done);
        if !done {
            return None;
        }
        if inner.index_failures.contains_key(path) {
            return None;
        }
        let rec = inner.recordings.iter().find(|r| r.path == path)?.clone();
        let index = Arc::new(self.build_index(&rec));
        inner.indexes.insert(path.to_path_buf(), index.clone());
        Some(index)
    }

    fn start_thumbnails(&self, path: &Path) -> JobId {
        let mut inner = self.inner.lock().unwrap();
        self.start_job(
            &mut inner,
            JobKind::Thumbnails,
            path,
            self.durations.thumbnails,
        )
    }

    fn request_row_thumb(&self, path: &Path) {
        self.inner
            .lock()
            .unwrap()
            .row_thumb_requests
            .push(path.to_path_buf());
    }

    fn thumbnails(&self, path: &Path) -> Vec<TimelineThumbnail> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if !inner.thumbs_ready.contains(&path.to_path_buf()) {
            return Vec::new();
        }
        let Some(rec) = inner.recordings.iter().find(|r| r.path == path) else {
            return Vec::new();
        };
        (0..12)
            .map(|i| {
                let at = MediaTime::new(rec.duration_ticks * i / 12 + FRAME_TICKS, video_base());
                TimelineThumbnail {
                    at,
                    image: fake_thumbnail(rec.thumb_seed, at.ticks()),
                }
            })
            .collect()
    }

    fn thumbnail_at(&self, path: &Path, at: MediaTime) -> Option<ThumbnailImage> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if !inner.thumbs_ready.contains(&path.to_path_buf()) {
            return None;
        }
        let rec = inner.recordings.iter().find(|r| r.path == path)?;
        Some(fake_thumbnail(rec.thumb_seed, at.ticks()))
    }

    fn start_waveform(&self, path: &Path) -> JobId {
        let mut inner = self.inner.lock().unwrap();
        self.start_job(&mut inner, JobKind::Waveform, path, self.durations.waveform)
    }

    fn waveform(&self, path: &Path) -> Option<WaveformData> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if !inner.waveform_ready.contains(&path.to_path_buf()) {
            return None;
        }
        let rec = inner.recordings.iter().find(|r| r.path == path)?;
        Some(fake_waveform(
            rec.duration_ticks,
            rec.suggested_start_ticks.unwrap_or(rec.duration_ticks / 2),
            rec.thumb_seed,
        ))
    }

    fn start_suggestion(&self, path: &Path) -> JobId {
        let mut inner = self.inner.lock().unwrap();
        self.start_job(
            &mut inner,
            JobKind::Suggestion,
            path,
            self.durations.suggestion,
        )
    }

    fn suggestion(&self, path: &Path) -> Option<SuggestionView> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if !inner.suggestion_ready.contains(&path.to_path_buf()) {
            return None;
        }
        let rec = inner.recordings.iter().find(|r| r.path == path)?;
        let start = rec.suggested_start_ticks?;
        Some(SuggestionView {
            ranges: vec![SuggestedRangeView {
                suggestion_id: uuid::Uuid::new_v4(),
                range: TimeRange {
                    start: MediaTime::new(start, video_base()),
                    end: MediaTime::new(rec.duration_ticks, video_base()),
                },
                confidence: 0.86,
                label: "いつもの切り方に近い".to_string(),
            }],
            level: AutomationLevel::Suggest,
            model_id: Some("fake-model-v3".to_string()),
            segment_scores: Vec::new(),
        })
    }

    fn estimate_kept_bytes(&self, path: &Path, ranges: &[TimeRange]) -> Option<KeptEstimate> {
        let index = self.index(path)?;
        let size = {
            let inner = self.inner.lock().unwrap();
            inner.recordings.iter().find(|r| r.path == path)?.size
        };
        Some(crate::estimate::kept_estimate(&index, size, ranges))
    }

    fn output_dir(&self) -> Option<OutputDirInfo> {
        let inner = self.inner.lock().unwrap();
        let dir = inner.dir.clone()?;
        Some(match inner.settings.last_output_dir.clone() {
            Some(d) => OutputDirInfo {
                dir: d,
                is_default: false,
                free_bytes: Some(400_000_000_000),
                problem: None,
            },
            None => OutputDirInfo {
                dir: dir.join("Clips"),
                is_default: true,
                free_bytes: Some(400_000_000_000),
                problem: None,
            },
        })
    }

    fn skip_recording(&self, path: &Path) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(rec) = inner.recordings.iter_mut().find(|r| r.path == path)
            && !matches!(
                rec.state,
                RecordingState::Saved | RecordingState::Exporting | RecordingState::Deleted
            )
        {
            rec.state = RecordingState::Skipped;
            inner.events.push_back(BackendEvent::RecordingsChanged);
        }
    }

    fn unskip_recording(&self, path: &Path) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(rec) = inner.recordings.iter_mut().find(|r| r.path == path)
            && rec.state == RecordingState::Skipped
        {
            rec.state = RecordingState::Unprocessed;
            inner.events.push_back(BackendEvent::RecordingsChanged);
        }
    }

    fn start_export(&self, request: &ExportRequest) -> BackendResult<JobId> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let rec = Self::find_recording(&inner, &request.source)?;
        if rec.is_writing {
            return Err(BackendError::StillWriting(
                request.source.display().to_string(),
            ));
        }
        if let Some(message) = inner.export_rejections.get(&request.source) {
            return Err(BackendError::ExportRejected(message.clone()));
        }
        // 未確認の範囲は拒否（提案も手で作った範囲も。I2・ui-spec v4 §13.1-11、fail-closed）。
        if request
            .clips
            .iter()
            .any(|c| c.review != ReviewState::Approved)
        {
            return Err(BackendError::ExportRejected(
                "確かめていない範囲があります".to_string(),
            ));
        }
        if request.clips.iter().all(|c| !c.is_complete()) {
            return Err(BackendError::ExportRejected(
                "保存対象の範囲がありません".to_string(),
            ));
        }
        if request.approval.path != request.source
            || request.approval.size != rec.size
            || request.approval.last_write_time != rec.last_write
        {
            return Err(BackendError::ExportRejected(
                "録画が変わりました・開き直してください".to_string(),
            ));
        }
        if request.approval.ranges.len() != request.clips.len()
            || request
                .approval
                .ranges
                .iter()
                .zip(&request.clips)
                .any(|(approved, clip)| {
                    let Ok(start) = approved.start.convert(clip.video_time_base) else {
                        return true;
                    };
                    let Ok(end) = approved.end.convert(clip.video_time_base) else {
                        return true;
                    };
                    Some(start.ticks()) != clip.start_pts || Some(end.ticks()) != clip.end_pts
                })
        {
            return Err(BackendError::ExportRejected(
                "確認した範囲と保存する範囲が違います".to_string(),
            ));
        }
        let clips: Vec<ExportedClip> = request
            .clips
            .iter()
            .filter(|c| c.is_complete())
            .enumerate()
            .map(|(i, c)| ExportedClip {
                range_id: c.id,
                output_path: request.output_dir.join(format!(
                    "{}-clip{:02}.mp4",
                    rec.file_name.trim_end_matches(".mp4"),
                    i + 1
                )),
                succeeded: true,
                size: rec.size / 4,
                error_code: None,
                error_message: None,
            })
            .collect();
        let kept: Vec<TimeRange> = request
            .clips
            .iter()
            .filter(|c| c.is_complete())
            .map(|c| TimeRange {
                start: MediaTime::new(c.start_pts.unwrap(), video_base()),
                end: MediaTime::new(c.end_pts.unwrap(), video_base()),
            })
            .collect();
        if let Some(rec) = inner
            .recordings
            .iter_mut()
            .find(|r| r.path == request.source)
        {
            rec.state = RecordingState::Exporting;
            // 完了時に saved_ranges へ移すため先に控える。
            rec.saved_ranges = kept;
        }
        inner.export.insert(
            request.source.clone(),
            ExportState {
                running: true,
                progress: ExportProgress::preparing(None),
                result: Some(ExportOutcome {
                    cancelled: false,
                    clips,
                }),
            },
        );
        Ok(self.start_job(
            &mut inner,
            JobKind::Export,
            &request.source,
            self.durations.export,
        ))
    }

    fn export_state(&self, path: &Path) -> ExportState {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let running = inner.jobs.values().any(|j| {
            matches!(j.kind, JobKind::Export) && j.path.as_path() == path && !j.done && !j.cancelled
        });
        let mut state = inner.export.get(path).cloned().unwrap_or(ExportState {
            running: false,
            progress: ExportProgress::preparing(None),
            result: None,
        });
        state.running = running;
        state
    }

    fn start_verification(&self, path: &Path) -> JobId {
        let mut inner = self.inner.lock().unwrap();
        inner.verification.insert(
            path.to_path_buf(),
            VerificationState::Running {
                fraction: Some(0.0),
            },
        );
        self.start_job(
            &mut inner,
            JobKind::Verification,
            path,
            self.durations.verification,
        )
    }

    fn verification(&self, path: &Path) -> VerificationState {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let running_fraction = inner
            .jobs
            .values()
            .find(|j| {
                matches!(j.kind, JobKind::Verification) && j.path.as_path() == path && !j.done
            })
            .map(|j| {
                (Instant::now().duration_since(j.started).as_secs_f64()
                    / j.duration.as_secs_f64().max(f64::EPSILON))
                .min(0.99)
            });
        match inner.verification.get_mut(path) {
            Some(state @ VerificationState::Running { .. }) => {
                *state = VerificationState::Running {
                    fraction: running_fraction,
                };
                state.clone()
            }
            Some(state) => state.clone(),
            None => VerificationState::None,
        }
    }

    fn deletable_recordings(&self) -> Vec<DeletableRecording> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let mut out = Vec::new();
        for rec in inner
            .recordings
            .iter()
            .filter(|r| r.state == RecordingState::Saved)
        {
            let freed = Self::freed_of(rec);
            let verification =
                inner
                    .verification
                    .get(&rec.path)
                    .cloned()
                    .unwrap_or(if rec.verified {
                        VerificationState::Ready
                    } else {
                        VerificationState::None
                    });
            out.push(DeletableRecording {
                path: rec.path.clone(),
                file_name: rec.file_name.clone(),
                saved_ranges: rec.saved_ranges.clone(),
                freed_bytes: freed,
                verification,
                verification_generation: rec.generation,
                attention: rec.attention.clone(),
            });
        }
        out
    }

    fn delete_source(
        &self,
        path: &Path,
        confirmation: &RemovalConfirmation,
    ) -> BackendResult<JobId> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let rec = Self::find_recording(&inner, path)?;
        if !confirmation.user_confirmed {
            return Err(BackendError::RemovalRejected(
                "削除の確認がありません".to_string(),
            ));
        }
        if confirmation.verification_generation != rec.generation {
            return Err(BackendError::RemovalRejected(
                "確かめた内容が変わりました".to_string(),
            ));
        }
        // fail-closed: 強検証 Ready と枠外の確認が揃っていなければ拒否。
        let verified =
            matches!(inner.verification.get(path), Some(VerificationState::Ready)) || rec.verified;
        if !verified {
            return Err(BackendError::RemovalRejected(
                "強検証がまだ済んでいません".to_string(),
            ));
        }
        if rec.attention.iter().any(|a| !a.dismissed) {
            return Err(BackendError::RemovalRejected(
                "枠の外の盛り上がりが未確認です".to_string(),
            ));
        }
        Ok(self.start_job(&mut inner, JobKind::Delete, path, self.durations.delete))
    }

    fn trash_source(&self, source: &SourceIdentity) -> BackendResult<JobId> {
        let path = Path::new(&source.canonical_path);
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        let rec = Self::find_recording(&inner, path)?;
        if rec.size != source.size
            || rec.last_write.utc_ticks() != source.last_write_utc_ticks
            || source.volume_serial != "FAKEVOL"
            || source.file_id != rec.thumb_seed.to_string()
        {
            return Err(BackendError::RemovalRejected(REASON_SOURCE_CHANGED.into()));
        }
        if rec.is_writing {
            return Err(BackendError::RemovalRejected(
                "録画を書き込み中です".to_string(),
            ));
        }
        // 完了時の処理は片付けの削除と同じ（Deleted にして SourceRemoved を出す）。
        // 強検証や照合のゲートだけが無い。
        Ok(self.start_job(&mut inner, JobKind::Delete, path, self.durations.delete))
    }

    fn restore_trashed(&self, path: &Path) -> BackendResult<()> {
        let mut inner = self.inner.lock().unwrap();
        let rec = inner
            .recordings
            .iter_mut()
            .find(|r| r.path == path && r.state == RecordingState::Deleted)
            .ok_or_else(|| BackendError::NotFound(path.display().to_string()))?;
        rec.state = RecordingState::Unprocessed;
        inner.events.push_back(BackendEvent::SourceRestored {
            path: path.to_path_buf(),
            message: None,
        });
        inner.events.push_back(BackendEvent::RecordingsChanged);
        Ok(())
    }

    fn dismiss_attention(&self, path: &Path, at: MediaTime) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(rec) = inner.recordings.iter_mut().find(|r| r.path == path) {
            for flag in rec.attention.iter_mut() {
                if (flag.at.seconds() - at.seconds()).abs() < 1e-6 {
                    flag.dismissed = true;
                }
            }
            inner.events.push_back(BackendEvent::RecordingsChanged);
        }
    }

    fn learning(&self) -> LearningInfo {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        inner.learning.clone().unwrap_or_else(|| LearningInfo {
            status: LearningStatus {
                level: AutomationLevel::Collecting,
                example_count: 0,
                required_example_count: 0,
                model_id: None,
                last_evaluated_at_utc_ticks: None,
                summary: String::new(),
            },
            enabled: true,
            keep_length_histogram: Vec::new(),
            accepted_ratio: None,
            typical_keep_seconds: None,
            histogram_bounds_seconds: None,
            effectiveness: None,
        })
    }

    fn settings(&self) -> AppSettings {
        self.inner.lock().unwrap().settings.clone()
    }

    fn set_preview_volume(&self, volume_percent: u8, muted: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.preview_volume_percent = volume_percent.min(100);
        inner.settings.preview_muted = muted;
        inner.events.push_back(BackendEvent::SettingsChanged);
    }

    fn set_keep_last_seconds(&self, seconds: u32) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.keep_last_seconds = seconds;
        inner.events.push_back(BackendEvent::SettingsChanged);
    }

    fn set_last_output_dir(&self, dir: Option<PathBuf>) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.last_output_dir = dir;
        inner.events.push_back(BackendEvent::SettingsChanged);
    }

    fn set_theme_dark(&self, dark: Option<bool>) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.theme_dark = dark;
        inner.events.push_back(BackendEvent::SettingsChanged);
    }

    fn set_glass(&self, enabled: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.glass = enabled;
        inner.events.push_back(BackendEvent::SettingsChanged);
    }

    fn set_highlight_preanalysis_enabled(&self, enabled: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.settings.highlight_preanalysis_enabled = enabled;
        inner.events.push_back(BackendEvent::SettingsChanged);
    }

    fn set_confirmation_playback_active(&self, active: bool) {
        self.confirmation_playback_probe
            .store(active, Ordering::SeqCst);
    }

    fn job_status(&self, job: JobId) -> JobStatus {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        match inner.jobs.get(&job.0) {
            None => JobStatus::Cancelled,
            Some(j) if j.cancelled => JobStatus::Cancelled,
            Some(j) if j.done => {
                if matches!(j.kind, JobKind::Index)
                    && let Some(message) = inner.index_failures.get(&j.path)
                {
                    JobStatus::Failed {
                        message: message.clone(),
                    }
                } else {
                    JobStatus::Completed
                }
            }
            Some(j) => JobStatus::Running {
                fraction: Some(
                    (Instant::now().duration_since(j.started).as_secs_f64()
                        / j.duration.as_secs_f64().max(f64::EPSILON))
                    .clamp(0.0, 0.99),
                ),
                message: None,
            },
        }
    }

    fn cancel_job(&self, job: JobId) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(j) = inner.jobs.get_mut(&job.0) {
            j.cancelled = true;
        }
        inner.events.push_back(BackendEvent::JobChanged { job });
    }

    fn drain_events(&self) -> Vec<BackendEvent> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        inner.events.drain(..).collect()
    }

    /// ジョブは時間で終わる（スレッドを持たない）ので、次に終わる時刻を知らせる。
    fn next_poll(&self) -> Option<Duration> {
        let mut inner = self.inner.lock().unwrap();
        self.poll(&mut inner);
        if !inner.events.is_empty() {
            return Some(Duration::ZERO);
        }
        let now = Instant::now();
        inner
            .jobs
            .values()
            .filter(|j| !j.done && !j.cancelled)
            .map(|j| (j.started + j.duration).saturating_duration_since(now))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cliptrim_core::{ClipOrigin, CutRange};

    fn fake() -> FakeBackend {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        b
    }

    #[test]
    fn lists_recordings_like_the_mock() {
        let b = fake();
        let items = b.list_recordings().unwrap();
        assert_eq!(items.len(), 8);
        assert!(items.iter().any(|r| r.is_writing));
        assert_eq!(
            items
                .iter()
                .filter(|r| r.state == RecordingState::Saved)
                .count(),
            3
        );
        let todo: Vec<_> = items
            .iter()
            .filter(|r| r.state == RecordingState::Unprocessed)
            .collect();
        assert_eq!(todo.len(), 4);
        assert!(todo.iter().all(|r| r.suggestion.is_some()));
        assert!(
            items
                .iter()
                .all(|r| r.thumbnail.is_some() && r.duration.is_some())
        );
    }

    #[test]
    fn open_rejects_recording_and_unknown() {
        let b = fake();
        let items = b.list_recordings().unwrap();
        let live = items.iter().find(|r| r.is_writing).unwrap();
        assert!(matches!(
            b.open_recording(&live.path),
            Err(BackendError::StillWriting(_))
        ));
        assert!(matches!(
            b.open_recording(Path::new(r"D:\obs\none.mp4")),
            Err(BackendError::NotFound(_))
        ));
    }

    #[test]
    fn request_row_thumb_is_recorded() {
        let b = fake();
        let path = b.list_recordings().unwrap()[0].path.clone();
        b.request_row_thumb(&path);
        assert_eq!(b.inner.lock().unwrap().row_thumb_requests, vec![path]);
    }

    #[test]
    fn index_waveform_thumbnails_flow() {
        let b = fake();
        let path = b.list_recordings().unwrap()[3].path.clone();
        b.open_recording(&path).unwrap();
        let index_job = b.start_index(&path);
        assert!(matches!(b.job_status(index_job), JobStatus::Completed));
        let index = b.index(&path).expect("索引がある");
        assert!(!index.safe_boundary_pts().is_empty());
        b.start_waveform(&path);
        b.start_thumbnails(&path);
        assert!(b.waveform(&path).is_some());
        assert_eq!(b.thumbnails(&path).len(), 12);
        assert!(
            b.thumbnail_at(&path, MediaTime::new(100, video_base()))
                .is_some()
        );
    }

    #[test]
    fn suggestion_is_fail_open() {
        let b = fake();
        let path = b.list_recordings().unwrap()[4].path.clone();
        b.start_suggestion(&path);
        let view = b.suggestion(&path).expect("提案がある");
        assert_eq!(view.ranges.len(), 1);
        // 保存済み（提案の無い）録画は提案なし。
        let saved = b.list_recordings().unwrap();
        let saved_path = saved[0].path.clone();
        b.start_suggestion(&saved_path);
        assert!(b.suggestion(&saved_path).is_none());
    }

    #[test]
    fn export_marks_saved_and_rejects_unreviewed() {
        let b = fake();
        let path = b.list_recordings().unwrap()[3].path.clone();
        b.open_recording(&path).unwrap();
        let mut clip = CutRange::new_empty(video_base());
        clip.start_pts = Some(1_000_000);
        clip.end_pts = Some(2_000_000);
        clip.review = ReviewState::Approved;
        let clips = vec![clip];
        let req = ExportRequest {
            source: path.clone(),
            approval: approval_for(&b, &path, &clips),
            clips,
            output_dir: PathBuf::from(r"D:\obs\Clips"),
            exclude_from_learning: false,
        };
        let job = b.start_export(&req).unwrap();
        assert!(matches!(b.job_status(job), JobStatus::Completed));
        let state = b.export_state(&path);
        assert!(!state.running);
        assert!(state.result.as_ref().unwrap().all_succeeded());
        assert_eq!(b.list_recordings().unwrap()[3].state, RecordingState::Saved);
        assert!(b.drain_events().iter().any(|e| matches!(
            e,
            BackendEvent::ExportFinished {
                succeeded: true,
                ..
            }
        )));
        // 手で作った範囲でも、確かめていなければ拒否（§13.1-11）。
        let path3 = b.list_recordings().unwrap()[5].path.clone();
        let mut manual = CutRange::new_empty(video_base());
        manual.start_pts = Some(1);
        manual.end_pts = Some(2);
        let clips = vec![manual];
        assert!(matches!(
            b.start_export(&ExportRequest {
                approval: approval_for(&b, &path3, &clips),
                source: path3,
                clips,
                output_dir: PathBuf::from(r"D:\obs\Clips"),
                exclude_from_learning: false,
            }),
            Err(BackendError::ExportRejected(_))
        ));
        // 提案由来で未確認のクリップは拒否。
        let path2 = b.list_recordings().unwrap()[4].path.clone();
        let mut pending = CutRange::new_empty(video_base());
        pending.origin = ClipOrigin::Suggested;
        pending.review = ReviewState::Pending;
        pending.start_pts = Some(1);
        pending.end_pts = Some(2);
        let clips = vec![pending];
        assert!(matches!(
            b.start_export(&ExportRequest {
                approval: approval_for(&b, &path2, &clips),
                source: path2,
                clips,
                output_dir: PathBuf::from(r"D:\obs\Clips"),
                exclude_from_learning: false,
            }),
            Err(BackendError::ExportRejected(_))
        ));
    }

    fn approval_for(b: &FakeBackend, path: &Path, clips: &[CutRange]) -> ExportApproval {
        let item = b
            .list_recordings()
            .unwrap()
            .into_iter()
            .find(|r| r.path == path)
            .expect("録画");
        ExportApproval {
            path: path.to_path_buf(),
            size: item.size,
            last_write_time: item.last_write_time,
            ranges: clips
                .iter()
                .map(|c| TimeRange {
                    start: MediaTime::new(c.start_pts.unwrap(), c.video_time_base),
                    end: MediaTime::new(c.end_pts.unwrap(), c.video_time_base),
                })
                .collect(),
        }
    }

    fn confirm(b: &FakeBackend, path: &Path) -> RemovalConfirmation {
        let generation = b
            .deletable_recordings()
            .into_iter()
            .find(|d| d.path == path)
            .map(|d| d.verification_generation)
            .unwrap_or(0);
        RemovalConfirmation {
            user_confirmed: true,
            verification_generation: generation,
        }
    }

    #[test]
    fn delete_is_fail_closed() {
        let b = fake();
        let items = b.list_recordings().unwrap();
        // 未検証の保存済み（15-13-25）は削除できない。
        let unverified = items
            .iter()
            .find(|r| r.state == RecordingState::Saved && !r.verified)
            .unwrap();
        assert!(matches!(
            b.delete_source(&unverified.path, &confirm(&b, &unverified.path)),
            Err(BackendError::RemovalRejected(_))
        ));
        // 検証済みでも枠外の盛り上がりが未確認なら拒否（15-06-40）。
        let with_flag = &items[1];
        assert!(matches!(
            b.delete_source(&with_flag.path, &confirm(&b, &with_flag.path)),
            Err(BackendError::RemovalRejected(_))
        ));
        // 「不要」にすれば削除できる。
        b.dismiss_attention(
            &with_flag.path,
            MediaTime::new(62 * VIDEO_DEN, video_base()),
        );
        assert!(
            b.delete_source(&with_flag.path, &confirm(&b, &with_flag.path))
                .is_ok()
        );
        // 利用者の確認が無い・見せた世代が古いものは拒否。
        let ok = &items[0];
        let mut stale = confirm(&b, &ok.path);
        stale.verification_generation += 1;
        assert!(b.delete_source(&ok.path, &stale).is_err());
        let mut unconfirmed = confirm(&b, &ok.path);
        unconfirmed.user_confirmed = false;
        assert!(b.delete_source(&ok.path, &unconfirmed).is_err());
        // 確認済み・フラグ無しは削除できる（15-02-11）。
        let job = b.delete_source(&ok.path, &confirm(&b, &ok.path)).unwrap();
        assert!(matches!(b.job_status(job), JobStatus::Completed));
        assert_eq!(
            b.list_recordings().unwrap()[0].state,
            RecordingState::Deleted
        );
    }

    #[test]
    fn settings_roundtrip_and_events() {
        let b = fake();
        b.set_preview_volume(75, true);
        assert_eq!(b.settings().preview_volume_percent, 75);
        assert!(b.settings().preview_muted);
        let events = b.drain_events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, BackendEvent::SettingsChanged))
        );
        assert!(b.drain_events().is_empty());
    }

    #[test]
    fn next_poll_tells_when_jobs_finish_and_preparing_shows() {
        let b = FakeBackend::with_durations(FakeJobDurations {
            suggestion: Duration::from_millis(300),
            ..FakeJobDurations::instant()
        });
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        b.drain_events();
        assert_eq!(b.next_poll(), None, "何も動いていなければ起こさなくてよい");
        let path = b.list_recordings().unwrap()[4].path.clone();
        b.start_suggestion(&path);
        // 積んだ通知（JobChanged）はすぐ。
        assert_eq!(b.next_poll(), Some(Duration::ZERO));
        b.drain_events();
        let wait = b.next_poll().expect("提案のジョブが終わる時刻");
        assert!(wait > Duration::ZERO && wait <= Duration::from_millis(300));
        let row = |b: &FakeBackend| {
            b.list_recordings()
                .unwrap()
                .into_iter()
                .find(|r| r.path == path)
                .unwrap()
                .state
        };
        assert_eq!(row(&b), RecordingState::Preparing);
        for job in b.inner.lock().unwrap().jobs.values_mut() {
            job.started -= Duration::from_millis(300);
        }
        assert_eq!(b.next_poll(), Some(Duration::ZERO), "終わったら通知がある");
        assert!(
            b.drain_events()
                .iter()
                .any(|e| matches!(e, BackendEvent::SuggestionChanged { .. }))
        );
        assert_eq!(row(&b), RecordingState::Suggested);
    }
}
