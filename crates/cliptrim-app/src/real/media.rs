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
/// 吹き出しのために保持する安全境界の上限。
const HOVER_MAX: usize = 480;
/// ホバー位置の前後だけを埋める 1 バッチの境界数。
const HOVER_NEIGHBORHOOD: usize = 33;
/// 提案の計算を待つ上限（音声の特徴を作るのに ffmpeg が要る。fail-open）。
const SUGGESTION_TIMEOUT: Duration = Duration::from_secs(45);
/// 先回りで提案を計算しておく「これから」の本数。
const PREFETCH_COUNT: usize = 3;
/// 録画書き込み中だけ一覧を確かめる間隔。
const WRITING_RECHECK_INTERVAL: Duration = Duration::from_secs(2);
/// 変更通知を取りこぼしたときの保険の再走査間隔。
const IDLE_RESCAN_INTERVAL: Duration = Duration::from_secs(60);
/// 変更通知を一覧の読み直しへまとめる間隔。
const NOTIFY_DEBOUNCE: Duration = Duration::from_millis(500);
/// 画像キャッシュ全体の上限。現行と直近は退避しない。
const IMAGE_CACHE_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// パケット索引キャッシュ全体の推定バイト上限。現行と直近は退避しない。
const INDEX_CACHE_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// 1 回の背景 pass で優先して埋める行数（ウィンドウに見える行数の上限寄り）。
const VISIBLE_ROW_BUDGET: usize = 12;
/// 未処理の行が残っている間の背景 pass 間隔。
const BACKGROUND_WORK_INTERVAL: Duration = Duration::from_millis(500);
/// 波形の棒の本数（1 本 3px で 3600px 幅まで足りる）。
const WAVE_BUCKETS: i32 = 1200;

pub(crate) type IndexBuilder = Arc<
    dyn Fn(&Path) -> Result<(PacketIndex, cliptrim_core::EligibilityResult), String> + Send + Sync,
>;

pub(crate) fn default_index_builder() -> IndexBuilder {
    Arc::new(build_index)
}

#[cfg(windows)]
pub(crate) struct WatchControl {
    event: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for WatchControl {}
#[cfg(windows)]
unsafe impl Sync for WatchControl {}

#[cfg(windows)]
impl WatchControl {
    pub fn new() -> Self {
        use windows_sys::Win32::System::Threading::CreateEventW;
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        Self { event }
    }

    pub fn signal(&self) {
        use windows_sys::Win32::System::Threading::SetEvent;
        unsafe {
            SetEvent(self.event);
        }
    }

    fn reset(&self) {
        use windows_sys::Win32::System::Threading::ResetEvent;
        unsafe {
            ResetEvent(self.event);
        }
    }

    fn event(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.event
    }
}

#[cfg(windows)]
impl Drop for WatchControl {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.event.is_null() {
            unsafe {
                CloseHandle(self.event);
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) struct WatchControl;

#[cfg(not(windows))]
impl WatchControl {
    pub fn new() -> Self {
        Self
    }
    pub fn signal(&self) {}
}

// ───────────────────────── 一覧 ─────────────────────────

/// フォルダーを読む（録画中の判定つき）。読めなかったときは Err（監査 ux#7:
/// 「フォルダーを開けません」と本当に空なときを区別する）。
fn read_dir(dir: &Path) -> Result<Vec<Listed>, ()> {
    let service = RecordingFolderService::default();
    // list は「このファイルと同じフォルダー」を読む口なので、フォルダーの中の名前を渡す。
    let probe = dir.join("__cliptrim__.mp4");
    match service.list(&probe.to_string_lossy()) {
        Ok(items) => Ok(items
            .into_iter()
            .map(|i| Listed {
                path: PathBuf::from(&i.path),
                file_name: i.file_name,
                size: i.size,
                last_write: i.last_write_time,
                is_writing: i.is_writing,
            })
            .collect()),
        Err(_) => Err(()),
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
    match read_dir(&dir) {
        Ok(listing) => {
            let mut st = s.st.lock().unwrap();
            let was_error = st.listing_error;
            st.listing_error = false;
            st.listing_sig = sig;
            if st.dir.as_deref() != Some(dir.as_path()) || st.listing == listing {
                // エラーが解けただけでも描画し直す。
                return was_error;
            }
            st.listing = listing;
            true
        }
        Err(_) => {
            // 読めないときは前の一覧を残し、失敗したことだけ記録する。
            let mut st = s.st.lock().unwrap();
            st.listing_sig = sig;
            let was = st.listing_error;
            st.listing_error = true;
            !was
        }
    }
}

fn image_bytes(image: &ThumbnailImage) -> usize {
    image.bgra.len()
}

fn entry_image_bytes(entry: &super::MediaEntry) -> usize {
    // 帯とホバーは同じ Arc の画像を共有するので、実体（画素の Arc）ごとに 1 回だけ数える。
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    let mut count = |img: &ThumbnailImage| {
        if seen.insert(Arc::as_ptr(&img.bgra)) {
            total += image_bytes(img);
        }
    };
    for img in entry.hover.values() {
        count(img);
    }
    for t in &entry.strip {
        count(&t.image);
    }
    if let Some(img) = &entry.row_thumb {
        count(img);
    }
    total
}

fn enforce_image_cache_limit(st: &mut super::State, limit: usize) {
    loop {
        let total: usize = st.media.values().map(entry_image_bytes).sum();
        if total <= limit {
            return;
        }
        let mut pinned = std::collections::HashSet::new();
        let current = st.current.clone();
        if let Some(current) = &current {
            pinned.insert(current.clone());
        }
        if let Some(latest) = st
            .image_recent
            .iter()
            .rev()
            .find(|&path| Some(path) != current.as_ref())
            .cloned()
        {
            pinned.insert(latest);
        }
        let mut order: Vec<PathBuf> = st
            .media
            .keys()
            .filter(|path| !st.image_recent.iter().any(|recent| recent == *path))
            .cloned()
            .collect();
        order.extend(st.image_recent.iter().cloned());
        let candidate = order.into_iter().find(|path| {
            !pinned.contains(path)
                && st.media.get(path).is_some_and(|entry| {
                    entry_image_bytes(entry) > 0 && !entry.strip_running && !entry.hover_running
                })
        });
        let Some(path) = candidate else {
            return;
        };
        if let Some(entry) = st.media.get_mut(&path) {
            entry.hover.clear();
            entry.hover_center = None;
            entry.strip.clear();
            entry.row_thumb = None;
            entry.strip_done = false;
            // row_thumb_tried は戻さない: 戻すと裏処理が退避済みの行を再生成し、
            // 別の行をさらに退避させる巡回が起きる。退避済みの再取得は
            // 可視範囲に入ったときの request_row_thumb だけが行う。
        }
        if let Some(position) = st.image_recent.iter().position(|p| p == &path) {
            st.image_recent.remove(position);
        }
    }
}

fn note_image_use_with_limit(s: &Arc<Shared>, path: &Path, limit: usize) {
    let mut st = s.st.lock().unwrap();
    if let Some(position) = st.image_recent.iter().position(|p| p == path) {
        st.image_recent.remove(position);
    }
    st.image_recent.push_back(path.to_path_buf());
    enforce_image_cache_limit(&mut st, limit);
}

fn note_image_use(s: &Arc<Shared>, path: &Path) {
    note_image_use_with_limit(s, path, IMAGE_CACHE_LIMIT_BYTES);
}

fn packet_index_bytes(index: &PacketIndex) -> usize {
    index
        .iter_tracks()
        .map(|track| track.count() * std::mem::size_of::<cliptrim_core::PacketEntry>())
        .sum::<usize>()
        + std::mem::size_of_val(index.safe_boundary_pts())
}

fn enforce_index_cache_limit(st: &mut super::State, limit: usize) {
    loop {
        let total: usize = st
            .media
            .values()
            .filter_map(|entry| entry.index.as_deref().map(packet_index_bytes))
            .sum();
        if total <= limit {
            return;
        }
        let mut pinned = std::collections::HashSet::new();
        let current = st.current.clone();
        if let Some(current) = &current {
            pinned.insert(current.clone());
        }
        if let Some(latest) = st
            .index_recent
            .iter()
            .rev()
            .find(|&path| Some(path) != current.as_ref())
            .cloned()
        {
            pinned.insert(latest);
        }
        let mut order: Vec<PathBuf> = st
            .media
            .keys()
            .filter(|path| !st.index_recent.iter().any(|recent| recent == *path))
            .cloned()
            .collect();
        order.extend(st.index_recent.iter().cloned());
        let candidate = order.into_iter().find(|path| {
            !pinned.contains(path)
                && st.media.get(path).is_some_and(|entry| {
                    entry.index.is_some() && !entry.index_running && !entry.sug_running
                })
        });
        let Some(path) = candidate else {
            return;
        };
        if let Some(entry) = st.media.get_mut(&path) {
            entry.index = None;
        }
        if let Some(position) = st.index_recent.iter().position(|p| p == &path) {
            st.index_recent.remove(position);
        }
    }
}

fn note_index_use_with_limit(s: &Arc<Shared>, path: &Path, limit: usize) {
    let mut st = s.st.lock().unwrap();
    if let Some(position) = st.index_recent.iter().position(|p| p == path) {
        st.index_recent.remove(position);
    }
    st.index_recent.push_back(path.to_path_buf());
    enforce_index_cache_limit(&mut st, limit);
}

fn note_index_use(s: &Arc<Shared>, path: &Path) {
    note_index_use_with_limit(s, path, INDEX_CACHE_LIMIT_BYTES);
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
        let exporting = st.export_keys.get(&l.path) == Some(&key)
            && st.exporting.get(&l.path).is_some_and(|e| e.running);
        let state = if l.is_writing {
            RecordingState::Recording
        } else if exporting {
            RecordingState::Exporting
        } else if record.as_ref().is_some_and(|r| r.deleted) {
            RecordingState::Deleted
        } else if saved {
            RecordingState::Saved
        } else if st.skipped.get(&l.path) == Some(&key) {
            RecordingState::Skipped
        } else if st.failed.get(&l.path) == Some(&key) {
            RecordingState::Failed
        } else if st.current.as_deref() == Some(l.path.as_path()) {
            RecordingState::Editing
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
        let verified = saved
            && st.verify.get(&l.path).is_some_and(|v| {
                v.state == VerificationState::Ready
                    && record.as_ref().is_some_and(|r| {
                        v.plan_id.as_deref() == Some(r.plan_id.as_str())
                            && v.generation == Some(r.generation)
                    })
            });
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
    let (key, cached) = s.with_media(path, |m| (m.key, m.probe.clone()));
    if let Some(p) = cached {
        return Some(p);
    }
    let p = probe(path);
    s.with_media_if_key(path, key, |m| {
        m.probe = p.clone();
        m.probe_failed = p.is_none();
    })?;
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
    note_image_use(s, path);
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
    ensure_index_with_join(s, path, || {})
}

fn ensure_index_with_join(
    s: &Arc<Shared>,
    path: &Path,
    joined: impl FnOnce(),
) -> Option<Arc<PacketIndex>> {
    let (key, have, start) = {
        let mut st = s.st.lock().unwrap();
        let key = super::file_key(path);
        let entry = st.media.entry(path.to_path_buf()).or_default();
        if entry.key != key {
            *entry = super::MediaEntry {
                key,
                ..Default::default()
            };
        }
        if let Some(index) = entry.index.clone() {
            (key, Some(index), false)
        } else if entry.index_running {
            (key, None, false)
        } else {
            entry.index_running = true;
            entry.index_failed = None;
            (key, None, true)
        }
    };
    if let Some(index) = have {
        note_index_use(s, path);
        return Some(index);
    }
    if !start {
        joined();
        let waited = wait_index(s, path, key, Duration::from_secs(120));
        if waited.is_some() {
            note_index_use(s, path);
        }
        return waited;
    }

    let built = (s.index_builder)(path);
    let applied = s.with_media_if_key(path, key, |m| {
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
    let index = applied.flatten();
    if index.is_some() {
        note_index_use(s, path);
        s.emit(BackendEvent::IndexReady {
            path: path.to_path_buf(),
        });
    }
    index
}

/// 別のスレッドが作っている同じ実体キーの索引を待つ。
fn wait_index(
    s: &Arc<Shared>,
    path: &Path,
    key: (i64, i64),
    limit: Duration,
) -> Option<Arc<PacketIndex>> {
    let t0 = Instant::now();
    loop {
        let state = s.with_media_if_key(path, key, |m| {
            (m.index.clone(), m.index_running, m.index_failed.is_some())
        })?;
        let (index, running, failed) = state;
        if index.is_some() || failed || (!running && t0.elapsed() > Duration::from_millis(50)) {
            return index;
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
    // 失敗・完了済みでは何もしない: 可視行に入るたびの呼び出し（片付け画面）で
    // スレッドを毎回起こさないようにする。退避で strip だけ消えたときは
    // strip_done が戻っているのでここで取り直せる。
    let idle = s.with_media(path, |m| m.strip_done || m.strip_running || m.strip_failed);
    if idle {
        return s.done_job();
    }
    s.with_media(path, |m| m.strip_running = true);
    let cancel = CancelToken::new();
    let job = s.new_job(Some(cancel.clone()));
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let Some(index) = ensure_index(&s2, &p) else {
            s2.with_media(&p, |m| {
                m.strip_running = false;
                m.strip_failed = true;
            });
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
            // 画像化は 1 枚につき 1 回だけ: 帯とホバーで同じ Arc を使う
            //（thumbnail_image_of は画素をコピーするので、2 回呼ぶと倍になる）。
            s2.with_media(&p, |m| {
                let mut strip: Vec<TimelineThumbnail> = Vec::with_capacity(items.len());
                for it in &items {
                    if let Some(img) = thumbnail_image_of(&it.result) {
                        m.hover.insert(it.request.video_pts, img.clone());
                        strip.push(TimelineThumbnail {
                            at: MediaTime::new(it.actual_video_pts, tb),
                            image: img,
                        });
                    }
                }
                m.strip = strip;
                m.strip_done = true;
            });
            s2.emit(BackendEvent::ThumbnailsChanged { path: p.clone() });
        } else {
            // 復号に失敗した: 可視のたびにスレッドを起こさないよう失敗を記録する。
            s2.with_media(&p, |m| m.strip_failed = true);
        }
        s2.set_job(job, JobStatus::Completed);
        s2.with_media(&p, |m| m.strip_running = false);
        maybe_start_hover(&s2, &p);
    });
    job
}

fn boundary_index(bounds: &[i64], pts: i64) -> usize {
    bounds.partition_point(|b| *b <= pts).saturating_sub(1)
}

fn hover_neighborhood(bounds: &[i64], focus: i64) -> Vec<i64> {
    if bounds.is_empty() {
        return Vec::new();
    }
    let center = boundary_index(bounds, focus);
    let half = HOVER_NEIGHBORHOOD / 2;
    let mut start = center.saturating_sub(half);
    let mut end = (start + HOVER_NEIGHBORHOOD).min(bounds.len());
    start = end.saturating_sub(HOVER_NEIGHBORHOOD);
    if end < start {
        end = start;
    }
    bounds[start..end].to_vec()
}

fn hover_covers(bounds: &[i64], center: i64, focus: i64) -> bool {
    boundary_index(bounds, center).abs_diff(boundary_index(bounds, focus)) <= HOVER_NEIGHBORHOOD / 2
}

fn insert_hover_capped(
    entry: &mut super::MediaEntry,
    center: i64,
    pts: i64,
    image: ThumbnailImage,
) {
    entry.hover.insert(pts, image);
    while entry.hover.len() > HOVER_MAX {
        let Some(farthest) = entry
            .hover
            .keys()
            .copied()
            .max_by_key(|pts| pts.abs_diff(center))
        else {
            break;
        };
        entry.hover.remove(&farthest);
    }
}

fn maybe_start_hover(s: &Arc<Shared>, path: &Path) {
    let start = s.with_media(path, |m| {
        if m.hover_focus.is_none() || m.strip_running || m.hover_running {
            false
        } else {
            m.hover_running = true;
            true
        }
    });
    if !start {
        return;
    }
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        while let Some(index) = s2.index_of(&p) {
            let tb = index.video().time_base();
            let bounds = index.safe_boundary_pts().to_vec();
            let Some(focus) = s2.with_media(&p, |m| m.hover_focus) else {
                break;
            };
            let wanted = hover_neighborhood(&bounds, focus);
            let missing: Vec<i64> = s2.with_media(&p, |m| {
                wanted
                    .iter()
                    .copied()
                    .filter(|b| !m.hover.contains_key(b))
                    .collect()
            });
            if !missing.is_empty() {
                if let Ok(items) = s2.thumbs.batch(
                    &requests(&p, tb, &missing, STRIP_WIDTH),
                    None,
                    CancelToken::none(),
                ) {
                    let mut inserted = false;
                    s2.with_media(&p, |m| {
                        for it in &items {
                            if let Some(img) = thumbnail_image_of(&it.result) {
                                insert_hover_capped(m, focus, it.request.video_pts, img);
                                inserted = true;
                            }
                        }
                        m.hover_center = Some(focus);
                    });
                    if inserted {
                        note_image_use(&s2, &p);
                    }
                    s2.emit(BackendEvent::ThumbnailsChanged { path: p.clone() });
                } else {
                    s2.with_media(&p, |m| m.hover_center = Some(focus));
                }
            } else {
                s2.with_media(&p, |m| m.hover_center = Some(focus));
            }
            let done = s2.with_media(&p, |m| {
                let covered = m
                    .hover_focus
                    .zip(m.hover_center)
                    .is_some_and(|(focus, center)| hover_covers(&bounds, center, focus));
                if covered {
                    m.hover_running = false;
                }
                covered
            });
            if done {
                note_image_use(&s2, &p);
                return;
            }
            if s2.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
        }
        s2.with_media(&p, |m| m.hover_running = false);
    });
}

pub(super) fn thumbnail_at(s: &Arc<Shared>, path: &Path, at: MediaTime) -> Option<ThumbnailImage> {
    let index = s.index_of(path)?;
    let tb = index.video().time_base();
    let pts = cliptrim_core::rescale(at.ticks(), at.time_base(), tb).ok()?;
    let bounds = index.safe_boundary_pts().to_vec();
    let needs = s.with_media(path, |m| {
        m.hover_focus = Some(pts);
        m.hover_center
            .is_none_or(|center| !hover_covers(&bounds, center, pts))
    });
    if needs {
        maybe_start_hover(s, path);
    }
    let image = s.with_media(path, |m| {
        m.hover
            .range(..=pts)
            .next_back()
            .or_else(|| m.hover.iter().next())
            .map(|(_, img)| img.clone())
    });
    if image.is_some() {
        note_image_use(s, path);
    }
    image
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
    let key = super::file_key(path);
    let Some(learning) = s.learning.get() else {
        s.with_media_if_key(path, key, |m| m.sug_done = true);
        return;
    };
    let Some(index) = ensure_index(s, path) else {
        s.with_media_if_key(path, key, |m| m.sug_done = true);
        return;
    };
    // 典型秒数は集計キャッシュを使う（提案ごとの全件読みをやめる）。
    // まだ無ければこのスレッドは裏なので、その場で読んでしまう。
    let typical = {
        let cached = s
            .learning_info
            .lock()
            .unwrap()
            .snapshot
            .as_ref()
            .and_then(|i| i.typical_keep_seconds);
        cached.or_else(|| {
            cliptrim_learn::status::learning_summary(
                &learning.service,
                &learning.examples.load_all(),
            )
            .typical_keep_seconds
        })
    };
    let c = cancel.clone();
    let task = learning
        .service
        .suggest(&index, Arc::new(move || c.is_cancelled()));
    let t0 = Instant::now();
    let c = cancel.clone();
    let outcome = task.wait_cancel(&move || c.is_cancelled() || t0.elapsed() > SUGGESTION_TIMEOUT);
    let set = match outcome {
        WaitOutcome::Done(Ok(SuggestionOutcome::Done(Some(set)))) => Some(set),
        WaitOutcome::Done(Ok(SuggestionOutcome::Done(None))) | WaitOutcome::Done(Err(_)) => None,
        // 中断・時間切れ時は完了扱いにせず、再訪時に再計算できるようにする。
        _ => return,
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
            .note_index_suggestion(&index, pending_suggestion_of(set));
    }
    let view = view.filter(|v| !v.ranges.is_empty());
    let got = view.is_some();
    let applied = s.with_media_if_key(path, key, |m| {
        m.suggestion = view;
        m.sug_done = true;
    });
    if applied.is_some() {
        if got {
            s.emit(BackendEvent::SuggestionChanged {
                path: path.to_path_buf(),
            });
        }
        s.emit(BackendEvent::RecordingsChanged);
    }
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

#[cfg(windows)]
struct DirectoryWatch {
    handle: windows_sys::Win32::Foundation::HANDLE,
    event: windows_sys::Win32::Foundation::HANDLE,
    overlapped: windows_sys::Win32::System::IO::OVERLAPPED,
    buffer: Vec<u8>,
    pending: bool,
    dir: PathBuf,
}

#[cfg(windows)]
impl DirectoryWatch {
    fn open(dir: &Path) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::Threading::CreateEventW;

        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            if event.is_null() {
                CloseHandle(handle);
                return None;
            }
            let mut overlapped: windows_sys::Win32::System::IO::OVERLAPPED = std::mem::zeroed();
            overlapped.hEvent = event;
            Some(Self {
                handle,
                event,
                overlapped,
                buffer: vec![0; 16 * 1024],
                pending: false,
                dir: dir.to_path_buf(),
            })
        }
    }

    fn arm(&mut self) -> bool {
        use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, GetLastError};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
        };
        if self.pending {
            return true;
        }
        let event = self.overlapped.hEvent;
        self.overlapped = unsafe { std::mem::zeroed() };
        self.overlapped.hEvent = event;
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_CREATION;
        let ok = unsafe {
            ReadDirectoryChangesW(
                self.handle,
                self.buffer.as_mut_ptr().cast(),
                self.buffer.len() as u32,
                0,
                filter,
                std::ptr::null_mut(),
                &mut self.overlapped,
                None,
            )
        };
        if ok == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            return false;
        }
        self.pending = true;
        true
    }

    fn finish(&mut self) {
        use windows_sys::Win32::System::IO::GetOverlappedResult;
        if !self.pending {
            return;
        }
        self.pending = false;
        let mut bytes = 0u32;
        unsafe {
            GetOverlappedResult(self.handle, &self.overlapped, &mut bytes, 0);
        }
    }

    fn event(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.event
    }
}

#[cfg(windows)]
impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult};
        unsafe {
            if self.pending {
                CancelIoEx(self.handle, &self.overlapped);
                let mut bytes = 0u32;
                GetOverlappedResult(self.handle, &self.overlapped, &mut bytes, 1);
            }
            CloseHandle(self.event);
            CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
fn spawn_folder_watcher(s: &Arc<Shared>) {
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};

    let weak = Arc::downgrade(s);
    let control = s.watch_control.clone();
    std::thread::Builder::new()
        .name("cliptrim-folder-watch".into())
        .spawn(move || {
            let mut watch: Option<DirectoryWatch> = None;
            let mut dirty = false;
            let mut last_wake = Instant::now() - NOTIFY_DEBOUNCE;
            loop {
                let Some(s) = weak.upgrade() else { return };
                control.reset();
                if s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let dir = s.st.lock().unwrap().dir.clone();
                if watch
                    .as_ref()
                    .is_none_or(|_| watch_dir_changed(watch.as_ref(), dir.as_deref()))
                {
                    watch = dir.as_deref().and_then(DirectoryWatch::open);
                }
                drop(s);
                let Some(active) = watch.as_mut() else {
                    unsafe {
                        WaitForMultipleObjects(1, &control.event(), 0, INFINITE);
                    }
                    continue;
                };
                if !active.arm() {
                    watch = None;
                    continue;
                }
                let timeout = if dirty {
                    NOTIFY_DEBOUNCE.as_millis() as u32
                } else {
                    INFINITE
                };
                let handles = [active.event(), control.event()];
                let waited = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout) };
                if waited == WAIT_OBJECT_0 {
                    active.finish();
                    if last_wake.elapsed() >= NOTIFY_DEBOUNCE {
                        if let Some(s) = weak.upgrade() {
                            s.wake_worker();
                        }
                        last_wake = Instant::now();
                        dirty = false;
                    } else {
                        dirty = true;
                    }
                } else if waited == WAIT_TIMEOUT && dirty {
                    if let Some(s) = weak.upgrade() {
                        s.wake_worker();
                    }
                    last_wake = Instant::now();
                    dirty = false;
                }
            }
        })
        .expect("フォルダー監視のスレッドを作れません");
}

#[cfg(windows)]
fn watch_dir_changed(watch: Option<&DirectoryWatch>, dir: Option<&Path>) -> bool {
    watch.is_none_or(|watch| Some(watch.dir.as_path()) != dir)
}

#[cfg(not(windows))]
fn spawn_folder_watcher(_: &Arc<Shared>) {}

/// フォルダーの見張り・一覧の長さと行のサムネイル・提案の先回り。
pub(super) fn spawn_background(s: &Arc<Shared>) {
    spawn_folder_watcher(s);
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
                let more_rows = background_pass(&s);
                let writing = s.st.lock().unwrap().listing.iter().any(|l| l.is_writing);
                let interval = if writing {
                    WRITING_RECHECK_INTERVAL
                } else if more_rows {
                    BACKGROUND_WORK_INTERVAL
                } else {
                    IDLE_RESCAN_INTERVAL
                };
                let (lock, cv) = &s.wake;
                let mut woken = lock.lock().unwrap();
                if !*woken {
                    woken = cv.wait_timeout(woken, interval).unwrap().0;
                }
                *woken = false;
            }
        })
        .expect("裏の作業のスレッドを作れません");
}

fn background_order(listing: &[Listed], current: Option<&Path>) -> Vec<usize> {
    if listing.is_empty() {
        return Vec::new();
    }
    let anchor = current
        .and_then(|path| listing.iter().position(|l| l.path == path))
        .unwrap_or(0);
    let mut order = Vec::with_capacity(listing.len());
    let mut seen = vec![false; listing.len()];
    let push_order = |order: &mut Vec<usize>, seen: &mut [bool], index: usize| {
        if !seen[index] {
            seen[index] = true;
            order.push(index);
        }
    };
    push_order(&mut order, &mut seen, anchor);
    if let Some(next) = (anchor + 1..listing.len()).find(|&i| !listing[i].is_writing) {
        push_order(&mut order, &mut seen, next);
    }
    let visible_end = (anchor + VISIBLE_ROW_BUDGET).min(listing.len());
    for i in anchor..visible_end {
        push_order(&mut order, &mut seen, i);
    }
    for i in 0..listing.len() {
        push_order(&mut order, &mut seen, i);
    }
    order
}

fn fill_row(s: &Arc<Shared>, l: &Listed, changed: &mut usize) {
    let (has_probe, failed) = s.with_media(&l.path, |m| (m.probe.is_some(), m.probe_failed));
    if !has_probe && !failed && ensure_probe(s, &l.path).is_some() {
        *changed += 1;
    }
    let (tried, probe) = s.with_media(&l.path, |m| (m.row_thumb_tried, m.probe.clone()));
    if !tried && let Some(p) = probe {
        s.with_media(&l.path, |m| m.row_thumb_tried = true);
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
            note_image_use(s, &l.path);
            *changed += 1;
        }
    }
}

/// 退避済みの行のサムネイルを、可視範囲に入ったときだけ取り直す（perf#10）。
/// 裏の巡回では取り直さないので、取得に失敗してもここでは 60 秒に 1 回まで。
pub(super) fn request_row_thumb(s: &Arc<Shared>, path: &Path) {
    const RETRY_INTERVAL: Duration = Duration::from_secs(60);
    let start = s.with_media(path, |m| {
        let ready = m.probe.is_some()
            && m.row_thumb_tried
            && m.row_thumb.is_none()
            && !m.row_thumb_running
            && m.row_thumb_refetched_at
                .is_none_or(|at| at.elapsed() >= RETRY_INTERVAL);
        if ready {
            m.row_thumb_running = true;
            m.row_thumb_refetched_at = Some(Instant::now());
        }
        ready
    });
    if !start {
        return;
    }
    let (s2, p) = (s.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let probe = s2.with_media(&p, |m| m.probe.clone());
        if let Some(probe) = probe {
            let at = (probe.duration_ticks - probe.time_base.from_seconds(3.0)).max(0);
            let req = ThumbnailRequest {
                path: p.to_string_lossy().into_owned(),
                video_pts: at,
                video_time_base: probe.time_base,
                max_width: ROW_WIDTH,
            };
            if let Ok(r) = s2.thumbs.get(&req, CancelToken::none()) {
                let img = thumbnail_image_of(&r);
                s2.with_media(&p, |m| m.row_thumb = img);
                note_image_use(&s2, &p);
                s2.emit(BackendEvent::RecordingsChanged);
            }
        }
        s2.with_media(&p, |m| m.row_thumb_running = false);
    });
}

fn entry_needs_row_work(entry: Option<&super::MediaEntry>, key: (i64, i64)) -> bool {
    let Some(entry) = entry.filter(|entry| entry.key == key) else {
        return true;
    };
    (entry.probe.is_none() && !entry.probe_failed)
        || (entry.probe.is_some() && !entry.row_thumb_tried)
}

fn row_needs_work_cached(s: &Arc<Shared>, l: &Listed) -> bool {
    let key = (l.size, l.last_write.utc_ticks());
    let st = s.st.lock().unwrap();
    entry_needs_row_work(st.media.get(&l.path), key)
}

fn row_work_remaining(s: &Arc<Shared>, listing: &[Listed]) -> bool {
    let st = s.st.lock().unwrap();
    listing.iter().filter(|l| !l.is_writing).any(|l| {
        let key = (l.size, l.last_write.utc_ticks());
        entry_needs_row_work(st.media.get(&l.path), key)
    })
}

fn background_work_indices(
    listing: &[Listed],
    current: Option<&Path>,
    mut needs_work: impl FnMut(&Listed) -> bool,
) -> Vec<usize> {
    background_order(listing, current)
        .into_iter()
        .filter(|index| {
            listing
                .get(*index)
                .is_some_and(|l| !l.is_writing && needs_work(l))
        })
        .take(VISIBLE_ROW_BUDGET)
        .collect()
}

/// 一覧の長さ（probe）と行のサムネイルを埋め、次の録画の提案を先回りする。
/// 戻り値は未処理の行が残っているか。
fn background_pass(s: &Arc<Shared>) -> bool {
    let (listing, current) = {
        let st = s.st.lock().unwrap();
        (st.listing.clone(), st.current.clone())
    };
    let work = background_work_indices(&listing, current.as_deref(), |l| {
        row_needs_work_cached(s, l)
    });
    let mut changed = 0usize;
    for index in work {
        let Some(l) = listing.get(index) else {
            continue;
        };
        if s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        fill_row(s, l, &mut changed);
        if changed >= 4 {
            s.emit(BackendEvent::RecordingsChanged);
            changed = 0;
        }
    }
    if changed > 0 {
        s.emit(BackendEvent::RecordingsChanged);
    }
    prefetch(s, &listing);
    row_work_remaining(s, &listing)
}

/// 「これから」の先頭から数本の提案を先に計算しておく（一覧の「提案 0:37」と、開いた
/// ときの待ち時間を減らす）。保存済み・録画中・いま開いている録画はしない。
fn prefetch(s: &Arc<Shared>, listing: &[Listed]) {
    let Some(learning) = s.learning.get() else {
        return;
    };
    // 収集中はモデルが無い（または提案停止中）ため先回りしない。
    if learning.service.current().level == cliptrim_core::learning::AutomationLevel::Collecting {
        return;
    }
    let targets: Vec<(PathBuf, i64, i64)> = {
        let st = s.st.lock().unwrap();
        let order = background_order(listing, st.current.as_deref());
        order
            .into_iter()
            .filter_map(|index| listing.get(index))
            .filter(|l| !l.is_writing)
            .filter(|l| {
                s.ledger
                    .get(&l.path, l.size, l.last_write.utc_ticks())
                    .is_none()
            })
            .filter(|l| st.skipped.get(&l.path) != Some(&(l.size, l.last_write.utc_ticks())))
            .take(PREFETCH_COUNT + 1)
            .filter(|l| st.current.as_deref() != Some(l.path.as_path()))
            .filter(|l| {
                !st.prefetched
                    .contains(&(l.path.clone(), l.size, l.last_write.utc_ticks()))
            })
            .map(|l| (l.path.clone(), l.size, l.last_write.utc_ticks()))
            .take(PREFETCH_COUNT)
            .collect()
    };
    for (p, size, mtime) in targets {
        if s.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        s.st.lock()
            .unwrap()
            .prefetched
            .insert((p.clone(), size, mtime));
        if s.with_media(&p, |m| m.sug_done || m.sug_running) {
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
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex, mpsc};
    use std::time::SystemTime;

    use super::super::{MediaEntry, Shared, ledger::Ledger};
    use cliptrim_media::imaging::FfmpegThumbnailService;
    use cliptrim_storage::paths::ClipTrimPaths;
    use cliptrim_storage::settings::AppSettingsStore;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "cliptrim-media-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn shared_for_test(root: &Path, index_builder: IndexBuilder) -> Arc<Shared> {
        let paths = ClipTrimPaths::from_root(root.join("data"));
        paths.ensure_directories().unwrap();
        let settings = Arc::new(AppSettingsStore::new(paths.clone()));
        let locator = Arc::new(MediaToolLocator::create_default());
        let thumbs = FfmpegThumbnailService::with(
            Some(locator.clone()),
            Some(paths.cache_directory().join("thumb")),
            None,
        );
        Arc::new(Shared {
            paths: paths.clone(),
            settings,
            locator,
            services: None,
            thumbs,
            learning: std::sync::OnceLock::new(),
            learning_info: Mutex::new(crate::real::LearningInfoState::default()),
            ledger: Ledger::open(&paths),
            index_builder,
            watch_control: Arc::new(WatchControl::new()),
            st: Mutex::new(Default::default()),
            events: Mutex::new(VecDeque::new()),
            waker: Mutex::new(None),
            next_job: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            wake: (Mutex::new(false), Condvar::new()),
            verify_queue: (Mutex::new(VecDeque::new()), Condvar::new()),
            preanalysis: crate::real::preanalysis::HighlightPreanalysis::disabled(),
            settings_dirty: AtomicBool::new(false),
        })
    }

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

    #[test]
    fn concurrent_index_calls_join_one_build() {
        let dir = TestDir::new("index-join");
        let recording = dir.0.join("a.mp4");
        std::fs::write(&recording, b"video").unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let builder_count = count.clone();
        let builder: IndexBuilder = Arc::new(move |_| {
            builder_count.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            // 負荷で joiner が間に合わずビルドが 2 回走ったときでも、2 回目は
            // 解除を待ち続けてテスト全体をハングさせないよう期限つきで待つ。
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
            Err("test index".to_string())
        });
        let s = shared_for_test(&dir.0, builder);
        let (s_first, path_first) = (s.clone(), recording.clone());
        let first = std::thread::spawn(move || {
            ensure_index(&s_first, &path_first);
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut handles = Vec::new();
        let (join_tx, join_rx) = std::sync::mpsc::channel();
        for _ in 0..2 {
            let (s, path, tx) = (s.clone(), recording.clone(), join_tx.clone());
            handles.push(std::thread::spawn(move || {
                ensure_index_with_join(&s, &path, || tx.send(()).unwrap());
            }));
        }
        for _ in 0..2 {
            join_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        release_tx.send(()).unwrap();
        first.join().unwrap();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stale_index_result_is_not_written_after_file_replacement() {
        let dir = TestDir::new("index-stale");
        let recording = dir.0.join("a.mp4");
        std::fs::write(&recording, b"video").unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let builder_count = count.clone();
        let (started, ready) = std::sync::mpsc::channel();
        let (release, proceed) = std::sync::mpsc::channel();
        let proceed = Mutex::new(proceed);
        let builder: IndexBuilder = Arc::new(move |_| {
            if builder_count.fetch_add(1, Ordering::SeqCst) == 0 {
                started.send(()).unwrap();
                proceed
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            }
            Err("test index".to_string())
        });
        let s = shared_for_test(&dir.0, builder);
        let (s2, path) = (s.clone(), recording.clone());
        let handle = std::thread::spawn(move || {
            ensure_index(&s2, &path);
        });
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        std::fs::write(&recording, b"video-with-more-bytes").unwrap();
        release.send(()).unwrap();
        handle.join().unwrap();
        let st = s.st.lock().unwrap();
        let entry = st.media.get(&recording).unwrap();
        assert!(entry.index.is_none());
        assert!(entry.index_failed.is_none());
        drop(st);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn hover_neighborhood_is_capped_around_focus() {
        let bounds: Vec<i64> = (0..1000).map(|i| i * 10).collect();
        let middle = hover_neighborhood(&bounds, 5000);
        assert_eq!(middle.len(), HOVER_NEIGHBORHOOD);
        assert!(middle.contains(&5000));
        assert!(middle.first().copied().unwrap() <= 5000);
        assert!(middle.last().copied().unwrap() >= 5000);
        let edge = hover_neighborhood(&bounds, 0);
        assert_eq!(edge.len(), HOVER_NEIGHBORHOOD);
        assert_eq!(edge.first().copied(), Some(0));
    }

    #[test]
    fn background_order_puts_current_next_and_visible_rows_first() {
        let listed = |index: usize, writing: bool| Listed {
            path: PathBuf::from(format!("r{index}.mp4")),
            file_name: format!("r{index}.mp4"),
            size: 1,
            last_write: cliptrim_core::Timestamp::from_system_time(SystemTime::UNIX_EPOCH),
            is_writing: writing,
        };
        let mut rows: Vec<Listed> = (0..20).map(|i| listed(i, false)).collect();
        rows[8].is_writing = true;
        let current = rows[7].path.clone();
        let order = background_order(&rows, Some(&current));
        assert_eq!(order[0], 7);
        assert_eq!(order[1], 9);
        let pos = |index: usize| order.iter().position(|i| *i == index).unwrap();
        assert!(pos(10) < pos(0));
        assert!(pos(18) < pos(6));
        assert_eq!(order.len(), rows.len());
        assert!(
            order
                .iter()
                .all(|index| rows[*index].is_writing || *index != 8)
        );
    }

    #[test]
    fn completed_priority_rows_do_not_starve_later_row_work() {
        let listed = |index: usize| Listed {
            path: PathBuf::from(format!("r{index}.mp4")),
            file_name: format!("r{index}.mp4"),
            size: 1,
            last_write: cliptrim_core::Timestamp::from_system_time(SystemTime::UNIX_EPOCH),
            is_writing: false,
        };
        let rows: Vec<Listed> = (0..20).map(listed).collect();
        let current = rows[7].path.clone();
        let work = background_work_indices(&rows, Some(&current), |l| l.path == rows[18].path);
        assert_eq!(work, vec![18]);
    }

    #[test]
    fn row_work_remaining_uses_cached_listing_key() {
        let dir = TestDir::new("row-work-cache");
        let s = shared_for_test(&dir.0, default_index_builder());
        let path = dir.0.join("missing.mp4");
        let row = Listed {
            path: path.clone(),
            file_name: "missing.mp4".into(),
            size: 123,
            last_write: cliptrim_core::Timestamp::from_system_time(SystemTime::UNIX_EPOCH),
            is_writing: false,
        };
        let key = (row.size, row.last_write.utc_ticks());
        s.st.lock().unwrap().media.insert(
            path,
            MediaEntry {
                key,
                probe_failed: true,
                ..Default::default()
            },
        );
        assert!(!row_work_remaining(&s, std::slice::from_ref(&row)));
    }

    fn packet_index_for_test(packets: usize) -> PacketIndex {
        use cliptrim_core::{
            PacketEntry, PacketFlags, PacketTrack, SourceIdentity, StreamDescriptor, StreamKind,
        };
        let descriptor = StreamDescriptor {
            index: 0,
            kind: StreamKind::Video,
            codec_name: "h264".to_string(),
            codec_tag: "avc1".to_string(),
            time_base: TimeBase::SECONDS,
            duration_ticks: Some(packets as i64),
            codec_config_hash: "test".to_string(),
            video: None,
            audio: None,
            language: None,
            handler_name: None,
            is_default: true,
        };
        let entries = (0..packets)
            .map(|ordinal| PacketEntry {
                ordinal: ordinal as i32,
                pts: ordinal as i64,
                dts: ordinal as i64,
                duration: 1,
                file_offset: ordinal as i64,
                size: 1,
                flags: PacketFlags::KEY.raw(),
            })
            .collect();
        PacketIndex::new(
            SourceIdentity {
                canonical_path: "test.mp4".to_string(),
                volume_serial: String::new(),
                file_id: String::new(),
                size: packets as i64,
                last_write_utc_ticks: 0,
                captured_at_utc_ticks: 0,
                sha256: String::new(),
            },
            vec![PacketTrack::new(descriptor, entries)],
            vec![0],
            TimeBase::SECONDS,
        )
        .unwrap()
    }

    #[test]
    fn quick_signature_tracks_file_creation_and_growth() {
        let dir = TestDir::new("quick-signature");
        let empty = quick_signature(&dir.0);
        let file = dir.0.join("new.mp4");
        std::fs::write(&file, [1]).unwrap();
        let created = quick_signature(&dir.0);
        std::fs::write(&file, [1, 2]).unwrap();
        let grown = quick_signature(&dir.0);
        assert_ne!(empty, created);
        assert_ne!(created, grown);
    }

    #[test]
    fn index_cache_evicts_old_entries_but_keeps_current_and_latest() {
        let dir = TestDir::new("index-cache");
        let s = shared_for_test(&dir.0, default_index_builder());
        let paths: Vec<PathBuf> = (0..3).map(|i| dir.0.join(format!("r{i}.mp4"))).collect();
        {
            let mut st = s.st.lock().unwrap();
            for path in &paths {
                st.media.insert(
                    path.clone(),
                    MediaEntry {
                        index: Some(Arc::new(packet_index_for_test(100))),
                        ..Default::default()
                    },
                );
            }
            st.current = Some(paths[0].clone());
            st.index_recent = paths.iter().cloned().collect();
        }
        let packet_size = std::mem::size_of::<cliptrim_core::PacketEntry>();
        let limit = 100 * packet_size * 2 + 1;
        {
            let mut st = s.st.lock().unwrap();
            enforce_index_cache_limit(&mut st, limit);
        }
        let st = s.st.lock().unwrap();
        assert!(st.media[&paths[0]].index.is_some());
        assert!(st.media[&paths[1]].index.is_none());
        assert!(st.media[&paths[2]].index.is_some());
    }

    #[test]
    fn image_cache_evicts_old_entries_but_keeps_current_and_latest() {
        let dir = TestDir::new("image-cache");
        let s = shared_for_test(&dir.0, default_index_builder());
        let image = || ThumbnailImage {
            width: 16,
            height: 16,
            bgra: vec![0u8; 16 * 16 * 4].into(),
        };
        let paths: Vec<PathBuf> = (0..3).map(|i| dir.0.join(format!("r{i}.mp4"))).collect();
        {
            let mut st = s.st.lock().unwrap();
            for path in &paths {
                st.media.insert(
                    path.clone(),
                    MediaEntry {
                        row_thumb: Some(image()),
                        row_thumb_tried: true,
                        ..Default::default()
                    },
                );
            }
            st.current = Some(paths[0].clone());
            st.image_recent = paths.iter().cloned().collect();
        }
        let limit = 16 * 16 * 4 * 2 + 1;
        {
            let mut st = s.st.lock().unwrap();
            enforce_image_cache_limit(&mut st, limit);
        }
        let st = s.st.lock().unwrap();
        assert!(st.media[&paths[0]].row_thumb.is_some());
        assert!(st.media[&paths[1]].row_thumb.is_none());
        // 退避で tried は戻らない: 戻すと裏処理が再生成して別の行を退避させる
        // 巡回が起きる。取り直しは可視時の request_row_thumb だけが行う。
        assert!(st.media[&paths[1]].row_thumb_tried);
        assert!(st.media[&paths[2]].row_thumb.is_some());
    }

    #[test]
    fn eviction_resets_strip_done_but_not_row_thumb_tried() {
        let dir = TestDir::new("evict-flags");
        let s = shared_for_test(&dir.0, default_index_builder());
        let image = || ThumbnailImage {
            width: 16,
            height: 16,
            bgra: vec![0u8; 16 * 16 * 4].into(),
        };
        let path = dir.0.join("r0.mp4");
        {
            let mut st = s.st.lock().unwrap();
            st.media.insert(
                path.clone(),
                MediaEntry {
                    row_thumb: Some(image()),
                    row_thumb_tried: true,
                    strip: vec![TimelineThumbnail {
                        at: MediaTime::new(0, cliptrim_core::TimeBase::SECONDS),
                        image: image(),
                    }],
                    strip_done: true,
                    ..Default::default()
                },
            );
        }
        {
            let mut st = s.st.lock().unwrap();
            enforce_image_cache_limit(&mut st, 1);
        }
        let st = s.st.lock().unwrap();
        let m = &st.media[&path];
        assert!(m.row_thumb.is_none() && m.strip.is_empty());
        assert!(m.row_thumb_tried, "行の絵は裏処理で再生成しない");
        assert!(
            !m.strip_done,
            "帯は可視トリガーで取り直せるよう未完了に戻す"
        );
    }

    #[test]
    fn shared_strip_and_hover_pixels_are_counted_once() {
        let dir = TestDir::new("dedupe-bytes");
        let s = shared_for_test(&dir.0, default_index_builder());
        let img = ThumbnailImage {
            width: 16,
            height: 16,
            bgra: vec![0u8; 16 * 16 * 4].into(),
        };
        let mut entry = MediaEntry::default();
        // 帯とホバーで同じ Arc を共有する配置（perf#9 の運用どおり）。
        entry.strip.push(TimelineThumbnail {
            at: MediaTime::new(0, cliptrim_core::TimeBase::SECONDS),
            image: img.clone(),
        });
        entry.hover.insert(0, img.clone());
        entry.hover.insert(100, img);
        // 実体は 1 枚分だけ数える（3 か所に入っていても 16*16*4 の 1 回）。
        assert_eq!(entry_image_bytes(&entry), 16 * 16 * 4);
        let _ = s;
    }
}
