//! 一覧・probe・索引・サムネイル・波形・提案（読み取り側）。計算は cliptrim-media と
//! cliptrim-learn の部品をそのまま使い、ここはスレッドとキャッシュの面倒だけを見る。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cliptrim_core::{MediaTime, PacketIndex, ThumbnailRequest, TimeBase};
use cliptrim_learn::recorder::pending_suggestion_of;
use cliptrim_learn::shared_task::WaitOutcome;
use cliptrim_learn::suggestion::SuggestionOutcome;
use cliptrim_media::CancelToken;
use cliptrim_media::imaging::SymphoniaWaveformService;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::library::RecordingFolderService;
use cliptrim_media::native::{NativePacketIndexer, NativeProbe};
use cliptrim_media::probe::ProbeOutcome;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::tools::MediaToolLocator;

use super::{Listed, Probed, Shared, thumbnail_image_of};
use crate::backend::*;

/// 帯のサムネイルの枚数（タイムラインの幅に 16:9 で並ぶくらい）。
const STRIP_COUNT: usize = 24;
/// 帯・吹き出しのサムネイルの幅（px。吹き出しは 176 で描く）。
const STRIP_WIDTH: i32 = 192;
/// 行のサムネイルの幅（72×40 を高精細で描く）。
const ROW_WIDTH: i32 = 160;
/// 吹き出しのために前もって作る安全境界の上限（これを超えたら間引く）。
const HOVER_MAX: usize = 480;
/// 提案の計算を待つ上限（音声の特徴を作るのに ffmpeg が要る。fail-open）。
const SUGGESTION_TIMEOUT: Duration = Duration::from_secs(45);
/// 先回りで提案を計算しておく「これから」の本数。
const PREFETCH_COUNT: usize = 3;
/// フォルダーを見張る間隔。
const WATCH_INTERVAL: Duration = Duration::from_secs(2);
/// 波形の棒の本数（1 本 3px で 3600px 幅まで足りる）。
const WAVE_BUCKETS: i32 = 1200;

// ───────────────────────── 一覧 ─────────────────────────

/// フォルダーを読む（録画中の判定つき）。
fn read_dir(dir: &Path) -> Vec<Listed> {
    let service = RecordingFolderService::default();
    // list は「このファイルと同じフォルダー」を読む口なので、フォルダーの中の名前を渡す。
    let probe = dir.join("__cliptrim__.mp4");
    match service.list(&probe.to_string_lossy()) {
        Ok(items) => items
            .into_iter()
            .map(|i| Listed {
                path: PathBuf::from(&i.path),
                file_name: i.file_name,
                size: i.size,
                last_write: i.last_write_time,
                is_writing: i.is_writing,
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// フォルダーの軽い指紋（名前・大きさ・更新時刻）。録画中かどうかの判定（ファイルを開く）は
/// これが変わったとき・録画中のものがあるときだけにする（待機中の負荷を下げる）。
fn quick_signature(dir: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut v: Vec<(String, u64, u128)> = entries
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                let t = m
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                Some((e.file_name().to_string_lossy().into_owned(), m.len(), t))
            })
            .collect();
        v.sort();
        v.hash(&mut h);
    }
    h.finish()
}

/// 一覧を読み直す。変わったら true。
pub(super) fn refresh_listing(s: &Arc<Shared>) -> bool {
    let Some(dir) = s.st.lock().unwrap().dir.clone() else {
        return false;
    };
    let sig = quick_signature(&dir);
    {
        let st = s.st.lock().unwrap();
        let writing = st.listing.iter().any(|l| l.is_writing);
        if !st.listing.is_empty() && !writing && st.listing_sig == sig {
            return false;
        }
    }
    let listing = read_dir(&dir);
    s.st.lock().unwrap().listing_sig = sig;
    let mut st = s.st.lock().unwrap();
    if st.dir.as_deref() != Some(dir.as_path()) || st.listing == listing {
        return false;
    }
    st.listing = listing;
    true
}

/// 「提案 0:37」などの一覧の行。
pub(super) fn items(s: &Arc<Shared>) -> Vec<RecordingItem> {
    let st = s.st.lock().unwrap();
    let listing = st.listing.clone();
    let mut out = Vec::with_capacity(listing.len());
    for l in listing {
        let key = (l.size, l.last_write.utc_ticks());
        let media = st.media.get(&l.path).filter(|m| m.key == key);
        let record = s.ledger.get(&l.path, l.size, l.last_write.utc_ticks());
        let saved = record.as_ref().is_some_and(|r| !r.deleted);
        let exporting = st.exporting.get(&l.path).is_some_and(|e| e.running);
        let state = if l.is_writing {
            RecordingState::Recording
        } else if exporting {
            RecordingState::Exporting
        } else if record.as_ref().is_some_and(|r| r.deleted) {
            RecordingState::Deleted
        } else if saved {
            RecordingState::Saved
        } else if st.failed.contains_key(&l.path) {
            RecordingState::Failed
        } else if st.current.as_deref() == Some(l.path.as_path()) {
            RecordingState::Editing
        } else if st.skipped.contains(&l.path) {
            RecordingState::Skipped
        } else if media.is_some_and(|m| m.sug_running || m.index_running) {
            RecordingState::Preparing
        } else if media.is_some_and(|m| m.suggestion.is_some()) {
            RecordingState::Suggested
        } else {
            RecordingState::Unprocessed
        };
        let duration = media
            .and_then(|m| m.probe.as_ref())
            .map(|p| p.duration())
            .or_else(|| {
                record.as_ref().map(|r| {
                    MediaTime::new(
                        r.duration_ticks,
                        TimeBase::new(r.time_base.0, r.time_base.1).unwrap_or(TimeBase::SECONDS),
                    )
                })
            });
        let suggestion = media
            .and_then(|m| m.suggestion.as_ref())
            .map(|v| SuggestedSummary {
                ranges: v.ranges.iter().map(|r| r.range).collect(),
                label: v
                    .ranges
                    .first()
                    .map(|r| r.label.clone())
                    .unwrap_or_default(),
            });
        let saved_ranges = record
            .as_ref()
            .filter(|r| !r.deleted)
            .map(|r| {
                let tb = TimeBase::new(r.time_base.0, r.time_base.1).unwrap_or(TimeBase::SECONDS);
                r.ranges
                    .iter()
                    .map(|(a, b)| TimeRange {
                        start: MediaTime::new(*a, tb),
                        end: MediaTime::new(*b, tb),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let verified = matches!(
            st.verify.get(&l.path).map(|v| &v.state),
            Some(VerificationState::Ready)
        );
        out.push(RecordingItem {
            path: l.path.clone(),
            file_name: l.file_name.clone(),
            size: l.size,
            last_write_time: l.last_write,
            is_writing: l.is_writing,
            state,
            duration,
            thumbnail: media.and_then(|m| m.row_thumb.clone()),
            suggestion,
            saved_ranges,
            verified,
        });
    }
    out
}

// ───────────────────────── probe・開く ─────────────────────────

fn frame_rate_label(rate: &str) -> String {
    let fps = cliptrim_media::probe::parse_rational(rate)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    if fps <= 0.0 {
        return String::new();
    }
    format!("{}fps", fps.round() as i64)
}

fn probed_of(outcome: &ProbeOutcome) -> Option<Probed> {
    let r = &outcome.result;
    let video = r.video()?;
    let info = video.video.as_ref()?;
    let duration_ticks = video.duration_ticks.filter(|d| *d > 0).or_else(|| {
        outcome
            .document
            .format
            .duration
            .as_deref()
            .and_then(|d| d.trim().parse::<f64>().ok())
            .map(|secs| video.time_base.from_seconds(secs))
    })?;
    Some(Probed {
        identity: r.identity.clone(),
        time_base: video.time_base,
        duration_ticks,
        video: VideoSummary {
            width: info.width as u32,
            height: info.height as u32,
            frame_rate_label: frame_rate_label(&info.average_frame_rate),
            codec_label: video.codec_name.to_uppercase(),
        },
        audio_track_count: r.audio_streams().len(),
        eligibility: r.eligibility.clone(),
    })
}

/// probe（ネイティブ → だめなら ffprobe）。
pub(super) fn probe(path: &Path) -> Option<Probed> {
    let text = path.to_string_lossy();
    if let Ok(o) = NativeProbe::new().probe_document(&text)
        && let Some(p) = probed_of(&o)
    {
        return Some(p);
    }
    let ff = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    ff.probe_document(&text).ok().as_ref().and_then(probed_of)
}

fn ensure_probe(s: &Arc<Shared>, path: &Path) -> Option<Probed> {
    if let Some(p) = s.with_media(path, |m| m.probe.clone()) {
        return Some(p);
    }
    let p = probe(path);
    s.with_media(path, |m| {
        m.probe = p.clone();
        m.probe_failed = p.is_none();
    });
    p
}

pub(super) fn open(s: &Arc<Shared>, path: &Path) -> BackendResult<RecordingSummary> {
    if !path.is_file() {
        return Err(BackendError::NotFound(path.display().to_string()));
    }
    let listed = s.listed(path);
    let writing = listed.as_ref().is_some_and(|l| l.is_writing);
    if writing {
        return Err(BackendError::StillWriting(path.display().to_string()));
    }
    let Some(p) = ensure_probe(s, path) else {
        return Err(BackendError::Unsupported(
            "映像の情報を読み取れませんでした".to_string(),
        ));
    };
    s.st.lock().unwrap().current = Some(path.to_path_buf());
    s.emit(BackendEvent::RecordingsChanged);
    Ok(RecordingSummary {
        identity: p.identity.clone(),
        duration: p.duration(),
        video: p.video.clone(),
        audio_track_count: p.audio_track_count,
        eligibility: p.eligibility.clone(),
        is_writing: writing,
    })
}

// ───────────────────────── 索引 ─────────────────────────

/// 索引を作る（ネイティブ → だめなら ffprobe。どちらも cliptrim-media の実装）。
pub(crate) fn build_index(
    path: &Path,
) -> Result<(PacketIndex, cliptrim_core::EligibilityResult), String> {
    let text = path.to_string_lossy();
    match NativePacketIndexer::new().build_detailed(&text, None) {
        Ok(r) => {
            let e = r.eligibility();
            Ok((r.index, e))
        }
        Err(native) => {
            let ff = FfprobePacketIndexer::new(
                Some(FfprobeProbe::new(Some(MediaToolLocator::create_default()))),
                None,
            );
            match ff.build_detailed(&text, None) {
                Ok(r) => {
                    let e = r.eligibility();
                    Ok((r.index, e))
                }
                Err(e) => Err(format!("{native} / {e}")),
            }
        }
    }
}

/// 索引を作る（済んでいれば何もしない）。呼び出したスレッドで走る。
fn ensure_index(s: &Arc<Shared>, path: &Path) -> Option<Arc<PacketIndex>> {
    let (have, running) = s.with_media(path, |m| (m.index.clone(), m.index_running));
    if let Some(i) = have {
        return Some(i);
    }
    if running {
        return wait_index(s, path, Duration::from_secs(120));
    }
    s.with_media(path, |m| m.index_running = true);
    let built = build_index(path);
    let index = s.with_media(path, |m| {
        m.index_running = false;
        match built {
            Ok((i, e)) => {
                let i = Arc::new(i);
                m.index = Some(i.clone());
                m.index_eligibility = Some(e);
                m.index_failed = None;
                Some(i)
            }
            Err(e) => {
                m.index_failed = Some(e);
                None
            }
        }
    });
    if index.is_some() {
        s.emit(BackendEvent::IndexReady {
            path: path.to_path_buf(),
        });
    }
    index
}

/// 別のスレッドが作っている索引を待つ。
fn wait_index(s: &Arc<Shared>, path: &Path, limit: Duration) -> Option<Arc<PacketIndex>> {
    let t0 = Instant::now();
    loop {
        let (i, running, failed) = s.with_media(path, |m| {
            (m.index.clone(), m.index_running, m.index_failed.is_some())
        });
        if i.is_some() || failed || (!running && t0.elapsed() > Duration::from_millis(50)) {
            return i;
        }
        if t0.elapsed() > limit || s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn start_index(s: &Arc<Shared>, path: &Path) -> JobId {
    if s.index_of(path).is_some() {
        return s.done_job();
    }
    let job = s.new_job(None);
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        s2.set_job(
            job,
            JobStatus::Running {
                fraction: None,
                message: None,
            },
        );
        match ensure_index(&s2, &p) {
            Some(_) => s2.set_job(job, JobStatus::Completed),
            None => {
                let msg = s2
                    .with_media(&p, |m| m.index_failed.clone())
                    .unwrap_or_else(|| "索引を作れませんでした".to_string());
                s2.set_job(job, JobStatus::Failed { message: msg });
            }
        }
    });
    job
}

// ───────────────────────── サムネイル ─────────────────────────

fn requests(path: &Path, tb: TimeBase, pts: &[i64], width: i32) -> Vec<ThumbnailRequest> {
    pts.iter()
        .map(|p| ThumbnailRequest {
            path: path.to_string_lossy().into_owned(),
            video_pts: *p,
            video_time_base: tb,
            max_width: width,
        })
        .collect()
}

pub(super) fn start_thumbnails(s: &Arc<Shared>, path: &Path) -> JobId {
    let (have, running) = s.with_media(path, |m| (!m.strip.is_empty(), m.strip_running));
    if have || running {
        return s.done_job();
    }
    s.with_media(path, |m| m.strip_running = true);
    let cancel = CancelToken::new();
    let job = s.new_job(Some(cancel.clone()));
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let Some(index) = ensure_index(&s2, &p) else {
            s2.with_media(&p, |m| m.strip_running = false);
            s2.set_job(
                job,
                JobStatus::Failed {
                    message: "索引がありません".into(),
                },
            );
            return;
        };
        let tb = index.video().time_base();
        let bounds = index.safe_boundary_pts().to_vec();
        let dur = index
            .video()
            .descriptor()
            .duration_ticks
            .unwrap_or_else(|| bounds.last().copied().unwrap_or(0));
        // 1) 帯: 全体を等分した位置の手前の境界（キーフレーム）。
        let mut pts: Vec<i64> = (0..STRIP_COUNT)
            .filter_map(|i| {
                let t = dur * (2 * i as i64 + 1) / (2 * STRIP_COUNT as i64);
                let k = bounds.partition_point(|b| *b <= t);
                (k > 0).then(|| bounds[k - 1])
            })
            .collect();
        pts.dedup();
        if let Ok(items) = s2
            .thumbs
            .batch(&requests(&p, tb, &pts, STRIP_WIDTH), None, &cancel)
        {
            let strip: Vec<TimelineThumbnail> = items
                .iter()
                .filter_map(|it| {
                    Some(TimelineThumbnail {
                        at: MediaTime::new(it.actual_video_pts, tb),
                        image: thumbnail_image_of(&it.result)?,
                    })
                })
                .collect();
            s2.with_media(&p, |m| {
                for it in &items {
                    if let Some(img) = thumbnail_image_of(&it.result) {
                        m.hover.insert(it.request.video_pts, img);
                    }
                }
                m.strip = strip;
            });
            s2.emit(BackendEvent::ThumbnailsChanged { path: p.clone() });
        }
        s2.set_job(job, JobStatus::Completed);
        // 2) 吹き出し: 安全境界すべて（多すぎれば間引く）。キーフレームだけの復号を 1 回。
        let step = bounds.len().div_ceil(HOVER_MAX).max(1);
        let all: Vec<i64> = bounds.iter().step_by(step).copied().collect();
        let missing: Vec<i64> = s2.with_media(&p, |m| {
            all.iter()
                .copied()
                .filter(|b| !m.hover.contains_key(b))
                .collect()
        });
        if !missing.is_empty()
            && let Ok(items) =
                s2.thumbs
                    .batch(&requests(&p, tb, &missing, STRIP_WIDTH), None, &cancel)
        {
            s2.with_media(&p, |m| {
                for it in &items {
                    if let Some(img) = thumbnail_image_of(&it.result) {
                        m.hover.insert(it.request.video_pts, img);
                    }
                }
            });
            s2.emit(BackendEvent::ThumbnailsChanged { path: p.clone() });
        }
        s2.with_media(&p, |m| m.strip_running = false);
    });
    job
}

pub(super) fn thumbnail_at(s: &Arc<Shared>, path: &Path, at: MediaTime) -> Option<ThumbnailImage> {
    let index = s.index_of(path)?;
    let tb = index.video().time_base();
    let pts = cliptrim_core::rescale(at.ticks(), at.time_base(), tb).ok()?;
    s.with_media(path, |m| {
        m.hover
            .range(..=pts)
            .next_back()
            .or_else(|| m.hover.iter().next())
            .map(|(_, img)| img.clone())
    })
}

// ───────────────────────── 波形 ─────────────────────────

pub(super) fn start_waveform(s: &Arc<Shared>, path: &Path) -> JobId {
    let (have, running) = s.with_media(path, |m| (m.wave.is_some(), m.wave_running));
    if have || running {
        return s.done_job();
    }
    s.with_media(path, |m| m.wave_running = true);
    let cancel = CancelToken::new();
    let job = s.new_job(Some(cancel.clone()));
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let text = p.to_string_lossy().into_owned();
        let native = SymphoniaWaveformService::new().get(&text, WAVE_BUCKETS, &cancel);
        let wave = match native {
            Ok(Some(w)) => Some(w),
            // ネイティブで読めない音声は ffmpeg で（C# と同じ経路）。
            _ => cliptrim_media::imaging::FfmpegWaveformService::new()
                .get(&text, WAVE_BUCKETS, &cancel)
                .ok()
                .flatten(),
        };
        s2.with_media(&p, |m| {
            m.wave_running = false;
            m.wave = wave.as_ref().map(|w| WaveformData {
                peaks: w.peaks.clone().into(),
            });
        });
        match wave {
            Some(_) => {
                s2.emit(BackendEvent::WaveformReady { path: p.clone() });
                s2.set_job(job, JobStatus::Completed);
            }
            None => s2.set_job(
                job,
                JobStatus::Failed {
                    message: "音声がありません".into(),
                },
            ),
        }
    });
    job
}

// ───────────────────────── 提案 ─────────────────────────

/// 提案の理由（チップ）。backend の文をそのまま出す約束だが、学習の理由文は長いので
/// 画面の短い文に直す（「いつもの切り方に近い」「少し長めの提案」）。
fn chip_label(len_s: f64, typical: Option<(u32, u32)>) -> String {
    match typical {
        Some((_, hi)) if len_s > hi as f64 * 1.15 + 1.0 => "少し長めの提案".to_string(),
        Some((lo, _)) if len_s < lo as f64 * 0.85 - 1.0 => "少し短めの提案".to_string(),
        _ => "いつもの切り方に近い".to_string(),
    }
}

/// 提案を計算する（索引を待ってから。学習は fail-open: 失敗・時間切れは「提案なし」）。
fn compute_suggestion(s: &Arc<Shared>, path: &Path, cancel: &CancelToken) {
    let Some(learning) = s.learning.get() else {
        s.with_media(path, |m| m.sug_done = true);
        return;
    };
    let Some(index) = ensure_index(s, path) else {
        s.with_media(path, |m| m.sug_done = true);
        return;
    };
    let typical =
        cliptrim_learn::status::learning_summary(&learning.service, &learning.examples.load_all())
            .typical_keep_seconds;
    let c = cancel.clone();
    let task = learning
        .service
        .suggest(&index, Arc::new(move || c.is_cancelled()));
    let t0 = Instant::now();
    let c = cancel.clone();
    let outcome = task.wait_cancel(&move || c.is_cancelled() || t0.elapsed() > SUGGESTION_TIMEOUT);
    let set = match outcome {
        WaitOutcome::Done(Ok(SuggestionOutcome::Done(Some(set)))) => Some(set),
        _ => None,
    };
    let view = set.as_ref().map(|set| {
        let tb = index.video().time_base();
        SuggestionView {
            ranges: set
                .ranges
                .iter()
                .map(|r| {
                    let len = tb.to_seconds(r.end_pts - r.start_pts);
                    SuggestedRangeView {
                        suggestion_id: r.suggestion_id,
                        range: TimeRange {
                            start: MediaTime::new(r.start_pts, tb),
                            end: MediaTime::new(r.end_pts, tb),
                        },
                        confidence: r.confidence,
                        label: chip_label(len, typical),
                    }
                })
                .collect(),
            level: set.level,
            model_id: (!set.model_id.is_empty()).then(|| set.model_id.clone()),
            segment_scores: set.segment_scores.clone(),
        }
    });
    if let Some(set) = &set {
        // 保存のときに「提案をそのまま保存した」かを数えるための控え（学習の記録係）。
        learning
            .recorder
            .note_suggestion(index.source(), Some(pending_suggestion_of(set)));
    }
    let view = view.filter(|v| !v.ranges.is_empty());
    let got = view.is_some();
    s.with_media(path, |m| {
        m.suggestion = view;
        m.sug_done = true;
    });
    if got {
        s.emit(BackendEvent::SuggestionChanged {
            path: path.to_path_buf(),
        });
    }
    s.emit(BackendEvent::RecordingsChanged);
}

pub(super) fn start_suggestion(s: &Arc<Shared>, path: &Path) -> JobId {
    let (done, running) = s.with_media(path, |m| (m.sug_done, m.sug_running));
    if done {
        return s.done_job();
    }
    let cancel = CancelToken::new();
    let job = s.new_job(Some(cancel.clone()));
    let (s2, p) = (s.clone(), path.to_path_buf());
    if !running {
        s.with_media(path, |m| m.sug_running = true);
    }
    std::thread::spawn(move || {
        s2.set_job(
            job,
            JobStatus::Running {
                fraction: None,
                message: None,
            },
        );
        if running {
            // 先回りが計算中: 終わるのを待つ。
            while !s2.with_media(&p, |m| m.sug_done) {
                if cancel.is_cancelled() || s2.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        } else {
            compute_suggestion(&s2, &p, &cancel);
            s2.with_media(&p, |m| m.sug_running = false);
        }
        s2.set_job(job, JobStatus::Completed);
    });
    job
}

// ───────────────────────── 裏の作業 ─────────────────────────

/// フォルダーの見張り・一覧の長さと行のサムネイル・提案の先回り（1 本のスレッド）。
pub(super) fn spawn_background(s: &Arc<Shared>) {
    let weak = Arc::downgrade(s);
    std::thread::Builder::new()
        .name("cliptrim-background".into())
        .spawn(move || {
            loop {
                let Some(s) = weak.upgrade() else { return };
                if s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                if refresh_listing(&s) {
                    s.emit(BackendEvent::RecordingsChanged);
                }
                background_pass(&s);
                // 次の見張りまで寝る（フォルダーが変わったら起こされる）。
                let (lock, cv) = &s.wake;
                let mut woken = lock.lock().unwrap();
                if !*woken {
                    woken = cv.wait_timeout(woken, WATCH_INTERVAL).unwrap().0;
                }
                *woken = false;
            }
        })
        .expect("裏の作業のスレッドを作れません");
}

/// 一覧の長さ（probe）と行のサムネイルを埋め、次の録画の提案を先回りする。
fn background_pass(s: &Arc<Shared>) {
    let listing = s.st.lock().unwrap().listing.clone();
    let mut changed = 0usize;
    for l in listing.iter().filter(|l| !l.is_writing) {
        if s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let (has_probe, failed) = s.with_media(&l.path, |m| (m.probe.is_some(), m.probe_failed));
        if !has_probe && !failed && ensure_probe(s, &l.path).is_some() {
            changed += 1;
        }
        let (tried, probe) = s.with_media(&l.path, |m| (m.row_thumb_tried, m.probe.clone()));
        if !tried && let Some(p) = probe {
            s.with_media(&l.path, |m| m.row_thumb_tried = true);
            // 録画の終わり近くの 1 枚（ディスクにキャッシュされる）。
            let at = (p.duration_ticks - p.time_base.from_seconds(3.0)).max(0);
            let req = ThumbnailRequest {
                path: l.path.to_string_lossy().into_owned(),
                video_pts: at,
                video_time_base: p.time_base,
                max_width: ROW_WIDTH,
            };
            if let Ok(r) = s.thumbs.get(&req, CancelToken::none()) {
                let img = thumbnail_image_of(&r);
                s.with_media(&l.path, |m| m.row_thumb = img);
                changed += 1;
            }
        }
        if changed >= 4 {
            s.emit(BackendEvent::RecordingsChanged);
            changed = 0;
        }
    }
    if changed > 0 {
        s.emit(BackendEvent::RecordingsChanged);
    }
    prefetch(s, &listing);
}

/// 「これから」の先頭から数本の提案を先に計算しておく（一覧の「提案 0:37」と、開いた
/// ときの待ち時間を減らす）。保存済み・録画中・いま開いている録画はしない。
fn prefetch(s: &Arc<Shared>, listing: &[Listed]) {
    if s.learning.get().is_none() {
        return;
    }
    let targets: Vec<PathBuf> = {
        let st = s.st.lock().unwrap();
        listing
            .iter()
            .filter(|l| !l.is_writing)
            .filter(|l| {
                s.ledger
                    .get(&l.path, l.size, l.last_write.utc_ticks())
                    .is_none()
            })
            .filter(|l| !st.skipped.contains(&l.path))
            .take(PREFETCH_COUNT + 1)
            .filter(|l| st.current.as_deref() != Some(l.path.as_path()))
            .filter(|l| !st.prefetched.contains(&l.path))
            .map(|l| l.path.clone())
            .take(PREFETCH_COUNT)
            .collect()
    };
    for p in targets {
        if s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        s.st.lock().unwrap().prefetched.insert(p.clone());
        let (done, running) = s.with_media(&p, |m| (m.sug_done, m.sug_running));
        if done || running {
            continue;
        }
        s.with_media(&p, |m| m.sug_running = true);
        s.emit(BackendEvent::RecordingsChanged);
        compute_suggestion(s, &p, CancelToken::none());
        s.with_media(&p, |m| m.sug_running = false);
        s.emit(BackendEvent::RecordingsChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_label_follows_typical_band() {
        assert_eq!(chip_label(48.0, Some((40, 55))), "いつもの切り方に近い");
        assert_eq!(chip_label(80.0, Some((40, 55))), "少し長めの提案");
        assert_eq!(chip_label(20.0, Some((40, 55))), "少し短めの提案");
        assert_eq!(chip_label(20.0, None), "いつもの切り方に近い");
        assert_eq!(frame_rate_label("240/1"), "240fps");
        assert_eq!(frame_rate_label("60000/1001"), "60fps");
        assert_eq!(frame_rate_label("0/0"), "");
    }
}
