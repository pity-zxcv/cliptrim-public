//! 画面の状態（[`Model`]）と [`Backend`] の受け渡し。GPUI には依存しない。
//!
//! - [`Controller::apply`]: Model が積んだ [`Effect`] を Backend へ渡す（開く・保存・スキップ・音量・
//!   片付け）。プレーヤー向けの作用（シーク・再生）は呼び出し側へ返す
//! - [`Controller::pump`]: Backend の通知を取り出し、一覧・索引（境界）・サムネイル・波形・
//!   提案・検証・保存と削除の結果を取り込む
//!
//! 学習は fail-open: 提案が無い・失敗でも編集と保存は止めない。削除は Model のゲートを
//! 通ったものだけを、画面が見せた照合の世代を添えて渡し、Backend 側でも強検証と確認を
//! 再確認する（fail-closed）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use cliptrim_core::{ClipOrigin, CutRange, MediaTime, ReviewState, TimeBase};

use crate::backend::*;
use crate::model::{Attention, Effect, Model, Range, Rec, RecStatus, fmt_bytes};

/// 画面が描くために Backend から受け取った素材。
#[derive(Default)]
pub struct Assets {
    /// タイムラインのサムネイル帯（時刻順）。
    pub thumbs: HashMap<PathBuf, Vec<TimelineThumbnail>>,
    /// 波形。
    pub waves: HashMap<PathBuf, WaveformData>,
    /// 一覧の行のサムネイル。
    pub row_thumbs: HashMap<PathBuf, ThumbnailImage>,
    /// 開いている録画の probe 結果。
    pub summary: Option<RecordingSummary>,
    /// 出ている提案（提案由来のクリップの ID に使う）。
    pub suggestions: HashMap<PathBuf, SuggestionView>,
    pub learning: Option<LearningInfo>,
    /// 強検証の進み（片付け画面の「確認中…」）。
    pub verify_progress: HashMap<PathBuf, Option<f64>>,
    /// サムネイルが増えた回数（吹き出しの手元のキャッシュを取り直す合図）。
    pub thumbs_gen: u64,
}

/// プレーヤー（mpv または合成の映像）へ渡す作用。
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCmd {
    Load(PathBuf),
    /// 再生に失敗したあとの再試行で、同じ録画を開き直す。
    Reload,
    Seek(f64),
    Play(bool),
    /// 再生の速度（確認再生の中ほどの 4 倍速）。
    Speed(f64),
    Volume {
        percent: u8,
        muted: bool,
    },
    /// 読み込んでいる録画を閉じる（元の録画を削除する前。自分のハンドルが削除を塞がないように）。
    Unload,
}

/// まとめて削除の集計（結果がそろったら 1 回だけ通知する）。
#[derive(Default)]
struct DeleteBatch {
    pending: HashSet<PathBuf>,
    removed: usize,
    freed: i64,
    failure: Option<String>,
}

pub struct Controller {
    pub backend: Box<dyn Backend>,
    pub assets: Assets,
    /// 強検証を始めた録画（重ねて始めない）。
    verifying: HashSet<PathBuf>,
    /// 提案の計算（開いた録画）。終わるまで確認再生を少し待つ。
    sug_job: Option<(PathBuf, JobId)>,
    delete_batch: Option<DeleteBatch>,
    /// 最後に容量を見積もった範囲（同じなら見積もり直さない）。
    estimated: Option<(PathBuf, Vec<Range>)>,
    /// Backend へ伝えた確認再生の状態。
    review_playback_active: bool,
    started: Instant,
}

/// 文字列から決まるシード（合成の映像の見た目を録画ごとに変える）。
fn seed_of(name: &str) -> u32 {
    name.bytes()
        .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
        % 97
        + 1
}

fn range_of(r: &TimeRange) -> Range {
    Range::new(r.start.seconds(), r.end.seconds())
}

impl Controller {
    pub fn new(backend: impl Backend + 'static) -> Self {
        Self::boxed(Box::new(backend))
    }

    pub fn boxed(backend: Box<dyn Backend>) -> Self {
        Self {
            backend,
            assets: Assets::default(),
            verifying: HashSet::new(),
            sug_job: None,
            delete_batch: None,
            estimated: None,
            review_playback_active: false,
            started: Instant::now(),
        }
    }

    /// 起動時: 設定（音量・プリセット）・学習・一覧を読み、最初の録画を開く。
    pub fn init(&mut self, model: &mut Model) -> Vec<PlayerCmd> {
        let settings = self.backend.settings();
        model.vol = settings.preview_volume_percent.min(100);
        model.muted = settings.preview_muted;
        let keep = settings.keep_last_seconds.max(1);
        model.presets = if keep == 60 {
            vec![30, 60]
        } else {
            let mut p = vec![keep, 60];
            p.dedup();
            p
        };
        self.assets.learning = Some(self.backend.learning());
        let mut cmds = vec![PlayerCmd::Volume {
            percent: model.vol,
            muted: model.muted,
        }];
        cmds.extend(self.load_dir(model));
        cmds
    }

    /// フォルダーを読み直して最初の録画を開く（起動時・フォルダーを選んだとき）。
    pub fn load_dir(&mut self, model: &mut Model) -> Vec<PlayerCmd> {
        match self.backend.recordings_dir() {
            Some(dir) => {
                model.dir_label = dir.display().to_string();
                model.recs.clear();
                model.cur = None;
                self.refresh_recs(model);
                model.start();
            }
            None => {
                model.dir_label.clear();
                model.recs.clear();
                model.cur = None;
                model.screen = crate::model::Screen::Empty;
            }
        }
        self.refresh_output(model);
        let fx = model.take_effects();
        self.apply(model, fx)
    }

    pub fn pick_folder(&mut self, model: &mut Model, dir: PathBuf) -> Vec<PlayerCmd> {
        if let Err(e) = self.backend.set_recordings_dir(dir) {
            model.toast(&e.to_string());
            return Vec::new();
        }
        self.load_dir(model)
    }

    /// 保存先を変える（None で既定 = リプレイのフォルダーの Clips に戻す）。
    pub fn pick_output_dir(&mut self, model: &mut Model, dir: Option<PathBuf>) {
        self.backend.set_last_output_dir(dir);
        self.refresh_output(model);
    }

    /// 保存先の 1 行を取り直す。
    pub fn refresh_output(&mut self, model: &mut Model) {
        match self.backend.output_dir() {
            Some(info) => {
                model.output_label = Some(info.dir.display().to_string());
                model.output_problem = info.problem;
            }
            None => {
                model.output_label = None;
                model.output_problem = None;
            }
        }
    }

    /// 一覧（と片付けの盛り上がり）を取り直して Model へ。
    pub fn refresh_recs(&mut self, model: &mut Model) {
        let items = match self.backend.list_recordings() {
            Ok(items) => items,
            Err(_) => return,
        };
        let deletable = self.backend.deletable_recordings();
        let recs = items
            .iter()
            .map(|item| {
                if let Some(t) = &item.thumbnail {
                    // 同じ録画の行の絵は 1 度だけ受け取る（画像の変換を繰り返さない）。
                    self.assets
                        .row_thumbs
                        .entry(item.path.clone())
                        .or_insert_with(|| t.clone());
                }
                let status = match item.state {
                    RecordingState::Recording => RecStatus::Live,
                    RecordingState::Saved => RecStatus::Saved,
                    RecordingState::Exporting => RecStatus::Exporting,
                    RecordingState::Deleted => RecStatus::Deleted,
                    RecordingState::Skipped => RecStatus::Skipped,
                    RecordingState::Failed => RecStatus::Failed,
                    _ if item.is_writing => RecStatus::Live,
                    _ => RecStatus::Todo,
                };
                let sug = item
                    .suggestion
                    .as_ref()
                    .and_then(|s| s.ranges.first())
                    .map(range_of);
                let del = deletable.iter().find(|d| d.path == item.path);
                let verified = item.verified
                    || del.is_some_and(|d| d.verification == VerificationState::Ready);
                Rec {
                    path: item.path.clone(),
                    file_name: item.file_name.clone(),
                    dur: item.duration.map(MediaTime::seconds).unwrap_or(0.0),
                    size: item.size,
                    status,
                    sug,
                    conf: item.suggestion.as_ref().map(|s| s.label.clone()),
                    ranges: item.saved_ranges.iter().map(range_of).collect(),
                    sel: item.saved_ranges.len().saturating_sub(1),
                    verified,
                    attention: del
                        .map(|d| {
                            d.attention
                                .iter()
                                .map(|a| Attention {
                                    at: a.at.seconds(),
                                    label: a.label.clone(),
                                    dismissed: a.dismissed,
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    seed: seed_of(&item.file_name),
                    est: del.map(|d| ((item.size - d.freed_bytes) as f64, d.freed_bytes as f64)),
                    verify_gen: del.map(|d| d.verification_generation).unwrap_or(0),
                    reopened: false,
                    preparing: item.state == RecordingState::Preparing,
                }
            })
            .collect();
        model.set_recs(recs);
    }

    /// Model の作用を Backend へ渡す。プレーヤー向けは返す。
    pub fn apply(&mut self, model: &mut Model, effects: Vec<Effect>) -> Vec<PlayerCmd> {
        let mut out = Vec::new();
        for e in effects {
            match e {
                Effect::Open(path) => out.extend(self.open(model, &path)),
                Effect::Seek(t) => out.push(PlayerCmd::Seek(t)),
                Effect::Play(p) => out.push(PlayerCmd::Play(p)),
                Effect::Speed(v) => out.push(PlayerCmd::Speed(v)),
                Effect::ReloadPlayer => out.push(PlayerCmd::Reload),
                Effect::Volume { percent, muted } => {
                    self.backend.set_preview_volume(percent, muted);
                    out.push(PlayerCmd::Volume { percent, muted });
                }
                Effect::Export {
                    path,
                    ranges,
                    from_suggestion,
                } => self.export(model, &path, &ranges, from_suggestion),
                Effect::EnterTidy => {
                    // 整理画面では映像が見えない。戻るときに Model::open が位置つきで
                    // 読み直すので、デコーダーとフレーム保持はここで手放す。
                    out.push(PlayerCmd::Unload);
                    self.enter_tidy(model)
                }
                Effect::DismissAttention { path, at } => {
                    let tb = self.time_base_for(&path);
                    self.backend
                        .dismiss_attention(&path, MediaTime::new(tb.from_seconds(at), tb));
                }
                Effect::Delete(items) => {
                    // 自分のプレーヤーが元の録画を開いたままだと削除が塞がれる。
                    out.push(PlayerCmd::Unload);
                    self.delete(model, items);
                }
                Effect::Skip(path) => self.backend.skip_recording(&path),
                Effect::RangesChanged => self.estimate(model, true),
            }
        }
        // 作用の処理中に Model が積んだもの（通知など）は次の apply で拾う。
        self.sync_confirmation_playback(model);
        out
    }

    fn sync_confirmation_playback(&mut self, model: &Model) {
        let active = model.confirmation_playback_active();
        if active != self.review_playback_active {
            self.review_playback_active = active;
            self.backend.set_confirmation_playback_active(active);
        }
    }

    fn delete(&mut self, model: &mut Model, items: Vec<(PathBuf, u64)>) {
        let mut batch = DeleteBatch::default();
        for (p, generation) in items {
            let confirmation = RemovalConfirmation {
                user_confirmed: true,
                verification_generation: generation,
            };
            match self.backend.delete_source(&p, &confirmation) {
                Ok(_) => {
                    batch.pending.insert(p);
                }
                Err(err) => {
                    batch.failure.get_or_insert_with(|| err.to_string());
                }
            }
        }
        if batch.pending.is_empty() {
            if let Some(msg) = batch.failure {
                model.toast(&msg);
            }
            return;
        }
        self.delete_batch = Some(batch);
    }

    fn time_base_for(&self, path: &Path) -> TimeBase {
        self.assets
            .summary
            .as_ref()
            .filter(|s| Path::new(&s.identity.canonical_path) == path)
            .map(|s| s.duration.time_base())
            .unwrap_or_else(|| TimeBase::new(1, 15360).expect("有効な time_base"))
    }

    fn time_range(&self, path: &Path, r: &Range) -> TimeRange {
        let tb = self.time_base_for(path);
        TimeRange {
            start: MediaTime::new(tb.from_seconds(r.s), tb),
            end: MediaTime::new(tb.from_seconds(r.e), tb),
        }
    }

    /// 判定行の容量を Backend に見積もってもらう（索引が無ければ長さの割合のまま）。
    fn estimate(&mut self, model: &mut Model, force: bool) {
        let Some(r) = model.rec() else { return };
        let (path, ranges) = (r.path.clone(), r.ranges.clone());
        if !force
            && self
                .estimated
                .as_ref()
                .is_some_and(|(p, rs)| *p == path && *rs == ranges)
        {
            return;
        }
        let trs: Vec<TimeRange> = ranges.iter().map(|x| self.time_range(&path, x)).collect();
        let est = self.backend.estimate_kept_bytes(&path, &trs);
        if let Some(r) = model.recs.iter_mut().find(|r| r.path == path) {
            r.est = est.map(|e| (e.kept_bytes as f64, e.freed_bytes as f64));
        }
        if est.is_some() {
            self.estimated = Some((path, ranges));
        }
    }

    fn open(&mut self, model: &mut Model, path: &Path) -> Vec<PlayerCmd> {
        self.estimated = None;
        match self.backend.open_recording(path) {
            Ok(summary) => {
                let fps: f64 = summary
                    .video
                    .frame_rate_label
                    .trim_end_matches("fps")
                    .parse()
                    .unwrap_or(crate::model::DEFAULT_FPS);
                model.frame = 1.0 / fps.max(1.0);
                model.video_label = Some(format!(
                    "{}×{} {}",
                    summary.video.width, summary.video.height, summary.video.frame_rate_label
                ));
                model.blocked = (!summary.eligibility.is_supported).then(|| {
                    summary
                        .eligibility
                        .blocking()
                        .next()
                        .map(|i| i.message.clone())
                        .unwrap_or_else(|| "この録画は保存できない形式です".to_string())
                });
                self.assets.summary = Some(summary);
            }
            Err(err) => {
                model.toast(&err.to_string());
                return Vec::new();
            }
        }
        self.backend.start_index(path);
        self.backend.start_thumbnails(path);
        self.backend.start_waveform(path);
        let saved = model.rec().is_some_and(|r| r.status.is_saved());
        if !saved {
            let job = self.backend.start_suggestion(path);
            let done = self.backend.job_status(job).is_done();
            model.sug_pending = !done;
            self.sug_job = (!done).then(|| (path.to_path_buf(), job));
        }
        // すぐ取れるもの（既にできている索引など）は取り込む。
        self.pull_media(model, path);
        vec![PlayerCmd::Load(path.to_path_buf())]
    }

    fn pull_media(&mut self, model: &mut Model, path: &Path) {
        let is_cur = model.rec().is_some_and(|r| r.path == path);
        if is_cur
            && !model.ready
            && let Some(index) = self.backend.index(path)
        {
            let tb = index.video().descriptor().time_base;
            // 確認再生の位置の判定は素材の刻みで（C# ReviewCoordinator と同じ考え方）。
            model.tick = tb.to_seconds(1).abs().max(1e-9);
            model.set_index(
                index
                    .safe_boundary_pts()
                    .iter()
                    .map(|p| tb.to_seconds(*p))
                    .collect(),
            );
        }
        let thumbs = self.backend.thumbnails(path);
        if !thumbs.is_empty() {
            self.assets.thumbs.insert(path.to_path_buf(), thumbs);
            self.assets.thumbs_gen += 1;
        }
        if let Some(w) = self.backend.waveform(path) {
            self.assets.waves.insert(path.to_path_buf(), w);
        }
        match self.backend.suggestion(path) {
            Some(s) => {
                let first = s
                    .ranges
                    .first()
                    .map(|r| (range_of(&r.range), r.label.clone()));
                self.assets.suggestions.insert(path.to_path_buf(), s);
                if is_cur {
                    self.sug_job = None;
                }
                model.set_suggestion(path, first);
            }
            None => {
                // 計算が終わって提案が無い（学習が収集中・失敗。fail-open）。
                if let Some((p, job)) = self.sug_job.clone()
                    && p == path
                    && self.backend.job_status(job).is_done()
                {
                    self.sug_job = None;
                    if is_cur {
                        model.sug_pending = false;
                    }
                }
            }
        }
    }

    fn export(&mut self, model: &mut Model, path: &Path, ranges: &[Range], from_suggestion: bool) {
        let tb = self.time_base_for(path);
        let dur = model
            .recs
            .iter()
            .find(|r| r.path == path)
            .map(|r| r.dur)
            .unwrap_or(f64::MAX);
        let dur_ticks = self
            .assets
            .summary
            .as_ref()
            .filter(|s| Path::new(&s.identity.canonical_path) == path)
            .map(|s| s.duration.ticks());
        let suggestion_id = self
            .assets
            .suggestions
            .get(path)
            .and_then(|s| s.ranges.first())
            .map(|r| r.suggestion_id);
        let Some(summary) = self
            .assets
            .summary
            .as_ref()
            .filter(|s| Path::new(&s.identity.canonical_path) == path)
        else {
            if let Some(r) = model.recs.iter_mut().find(|r| r.path == path) {
                r.status = RecStatus::Failed;
            }
            model.toast("録画を開き直して確かめてください");
            return;
        };
        let approval_identity = summary.identity.clone();
        let mut clips = Vec::with_capacity(ranges.len());
        let mut approved_ranges = Vec::with_capacity(ranges.len());
        for r in ranges {
            let mut c = CutRange::new_empty(tb);
            let s = tb.from_seconds(r.s);
            let e = match dur_ticks {
                Some(d) if (r.e - dur).abs() < 1e-6 => d,
                _ => tb.from_seconds(r.e),
            };
            approved_ranges.push(TimeRange {
                start: MediaTime::new(s, tb),
                end: MediaTime::new(e, tb),
            });
            c.requested_in_pts = Some(s);
            c.requested_out_pts = Some(e);
            c.start_pts = Some(s);
            c.end_pts = Some(e);
            // Model の保存ゲート（全範囲の確認再生）を通った = 範囲ごとに確認済み。
            c.review = ReviewState::Approved;
            if from_suggestion && suggestion_id.is_some() {
                // 提案をそのまま最後まで確かめた。
                c.origin = ClipOrigin::Suggested;
                c.suggestion_id = suggestion_id;
            }
            clips.push(c);
        }
        let output_dir = self.backend.output_dir().map(|o| o.dir).unwrap_or_else(|| {
            path.parent()
                .map(|p| p.join("Clips"))
                .unwrap_or_else(|| PathBuf::from("Clips"))
        });
        let req = ExportRequest {
            source: path.to_path_buf(),
            clips,
            output_dir,
            approval: ExportApproval {
                path: PathBuf::from(&approval_identity.canonical_path),
                size: approval_identity.size,
                last_write_time: cliptrim_core::Timestamp::from_utc_ticks(
                    approval_identity.last_write_utc_ticks,
                ),
                ranges: approved_ranges,
            },
        };
        if let Err(err) = self.backend.start_export(&req) {
            // 保存できなかった: これからに戻し、行に「保存できませんでした」。
            if let Some(r) = model.recs.iter_mut().find(|r| r.path == path) {
                r.status = RecStatus::Failed;
            }
            let msg = err.to_string();
            self.refresh_output(model);
            model.toast(&msg);
        }
    }

    fn enter_tidy(&mut self, model: &mut Model) {
        self.refresh_recs(model);
        for i in model.tidy_rows() {
            let path = model.recs[i].path.clone();
            if !model.recs[i].verified && self.verifying.insert(path.clone()) {
                self.backend.start_verification(&path);
            }
            if !self.assets.thumbs.contains_key(&path) {
                self.backend.start_thumbnails(&path);
            }
        }
    }

    /// Backend の通知を取り込む。描き直しが要るなら true。
    pub fn pump(&mut self, model: &mut Model) -> bool {
        let events = self.backend.drain_events();
        if std::env::var_os("CLIPTRIM_DEBUG_EVENTS").is_some() && !events.is_empty() {
            eprintln!("events: {events:?}");
        }
        if events.is_empty() {
            return false;
        }
        let mut refresh = false;
        for ev in events {
            match ev {
                BackendEvent::RecordingsChanged | BackendEvent::VerificationChanged { .. } => {
                    refresh = true
                }
                BackendEvent::IndexReady { path }
                | BackendEvent::ThumbnailsChanged { path }
                | BackendEvent::WaveformReady { path }
                | BackendEvent::SuggestionChanged { path } => self.pull_media(model, &path),
                BackendEvent::VerificationProgress { path, fraction } => {
                    self.assets.verify_progress.insert(path, fraction);
                }
                BackendEvent::ExportChanged { .. } => refresh = true,
                BackendEvent::ExportFinished {
                    path,
                    succeeded,
                    message,
                } => {
                    refresh = true;
                    if succeeded {
                        let outcome = self.backend.export_state(&path).result;
                        let done: Vec<_> = outcome
                            .map(|o| o.clips.into_iter().filter(|c| c.succeeded).collect())
                            .unwrap_or_default();
                        let bytes: i64 = done.iter().map(|c| c.size).sum();
                        let text = if done.len() > 1 {
                            format!("{} か所を保存しました・学習には使いません", done.len())
                        } else if bytes > 0 {
                            format!("保存しました・{}", fmt_bytes(bytes as f64))
                        } else {
                            "保存しました".to_string()
                        };
                        model.toast_done(&text);
                        // 強検証は保存のすぐあとに裏で（Backend が重ねて始めないようにしている）。
                        self.verifying.insert(path.clone());
                        self.backend.start_verification(&path);
                    } else {
                        if let Some(r) = model.recs.iter_mut().find(|r| r.path == path) {
                            r.status = RecStatus::Failed;
                        }
                        model.toast(&match message {
                            Some(m) => format!("保存できませんでした・{m}"),
                            None => "保存できませんでした".to_string(),
                        });
                    }
                }
                BackendEvent::SourceRemoved {
                    path,
                    removed,
                    freed_bytes,
                    message,
                } => {
                    refresh = true;
                    self.note_removed(model, &path, removed, freed_bytes, message);
                }
                BackendEvent::LearningChanged => {
                    self.assets.learning = Some(self.backend.learning());
                }
                BackendEvent::Notice { message } => model.toast(&message),
                BackendEvent::SettingsChanged => self.refresh_output(model),
                BackendEvent::JobChanged { job } => {
                    if let Some((p, j)) = self.sug_job.clone()
                        && j == job
                    {
                        self.pull_media(model, &p);
                    }
                }
            }
        }
        if refresh {
            self.refresh_recs(model);
        }
        self.estimate(model, false);
        true
    }

    fn note_removed(
        &mut self,
        model: &mut Model,
        path: &Path,
        removed: bool,
        freed: i64,
        message: Option<String>,
    ) {
        let Some(batch) = self.delete_batch.as_mut() else {
            return;
        };
        if !batch.pending.remove(path) {
            return;
        }
        if removed {
            batch.removed += 1;
            batch.freed += freed;
        } else {
            batch
                .failure
                .get_or_insert_with(|| message.unwrap_or_else(|| "削除できませんでした".into()));
        }
        if !batch.pending.is_empty() {
            return;
        }
        let batch = self.delete_batch.take().expect("batch");
        if batch.removed > 0 {
            model.toast_done(&format!(
                "{} 本を削除しました・{} 空きました",
                batch.removed,
                fmt_bytes(batch.freed as f64)
            ));
        } else if let Some(msg) = batch.failure {
            model.toast(&msg);
        }
    }

    /// 起動からの経過（ms）。Model の時計に使う。
    pub fn now_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeBackend;
    use crate::model::Screen;
    use crate::review::SimPlayer;

    fn setup_with(b: FakeBackend) -> (Controller, Model) {
        let mut c = Controller::new(b);
        let mut m = Model::new();
        let cmds = c.init(&mut m);
        assert!(cmds.iter().any(|c| matches!(c, PlayerCmd::Load(_))));
        c.pump(&mut m);
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        (c, m)
    }

    fn setup() -> (Controller, Model) {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        setup_with(b)
    }

    fn setup_export_injected(
        inject: impl FnOnce(&FakeBackend, &Path),
    ) -> (Controller, Model, PathBuf) {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        let path = b
            .list_recordings()
            .unwrap()
            .into_iter()
            .find(|r| r.file_name.contains("15-19-02"))
            .unwrap()
            .path;
        inject(&b, &path);
        let (c, m) = setup_with(b);
        (c, m, path)
    }

    /// 画面と同じ道筋（Model の作用 → Controller → プレーヤーへの命令）で、模擬の再生に
    /// 確認再生を最後まで流させる。かかった時間（ms）を返す。
    fn confirm(c: &mut Controller, m: &mut Model) -> f64 {
        let mut sim = SimPlayer::default();
        sim.seek(m.t);
        let t0 = m.now_ms;
        loop {
            let fx = m.take_effects();
            for cmd in c.apply(m, fx) {
                sim.on_cmd(&cmd);
            }
            if m.can_save() && m.preview.is_none() {
                return m.now_ms - t0;
            }
            assert!(m.now_ms - t0 < 600_000.0, "確認再生が終わらない");
            sim.advance(0.016);
            let now = m.now_ms + 16.0;
            m.tick(now, Some(sim.t));
        }
    }

    /// 次の録画を開いたあと、索引・提案を取り込む（FakeBackend::instant は即座にできる）。
    fn settle(c: &mut Controller, m: &mut Model) {
        let fx = m.take_effects();
        c.apply(m, fx);
        c.pump(m);
        let fx = m.take_effects();
        c.apply(m, fx);
    }

    #[test]
    fn init_opens_first_todo_with_backend_data() {
        let (c, m) = setup();
        assert_eq!(m.screen, Screen::Review);
        let r = m.rec().unwrap();
        assert!(r.file_name.contains("15-19-02"));
        assert_eq!(r.ranges.len(), 1);
        assert!((r.ranges[0].s - 141.6).abs() < 0.01);
        assert_eq!(m.vol, 40);
        assert!(m.ready, "索引ができた");
        assert!(!m.boundaries.is_empty(), "索引の安全境界を取り込む");
        assert!((m.boundaries[1] - 1.0).abs() < 1e-9);
        assert_eq!(m.video_label.as_deref(), Some("2560×1440 240fps"));
        assert!(c.assets.thumbs.contains_key(&r.path));
        assert!(c.assets.waves.contains_key(&r.path));
        assert_eq!(m.progress(), (3, 7));
        assert_eq!(m.output_label.as_deref(), Some(r"D:\obs\Clips"));
        // 容量は索引から見積もる（長さの割合ではない）。
        let (kept, freed) = r.est.expect("索引からの見積もり");
        assert!(kept > 0.0 && freed > 0.0);
        assert!((kept + freed - r.size as f64).abs() < 1.0);
    }

    #[test]
    fn save_exports_suggested_clip_and_verifies() {
        let (mut c, mut m) = setup();
        let path = m.rec().unwrap().path.clone();
        confirm(&mut c, &mut m);
        assert!(m.save_next());
        assert_eq!(
            m.recs.iter().find(|r| r.path == path).unwrap().status,
            RecStatus::Exporting,
            "保存の開始は完了と分ける"
        );
        assert!(
            m.toast
                .as_ref()
                .is_none_or(|t| !t.text.starts_with("保存しました")),
            "開始時には成功を通知しない"
        );
        settle(&mut c, &mut m);
        assert!(
            m.toast
                .as_ref()
                .is_some_and(|t| t.text.starts_with("保存しました") && t.done),
            "完了イベントで成功を通知: {:?}",
            m.toast.as_ref().map(|t| &t.text)
        );
        // 保存の完了 → 強検証 → 検証済み。
        c.pump(&mut m);
        let r = m.recs.iter().find(|r| r.path == path).unwrap();
        assert_eq!(r.status, RecStatus::Saved);
        assert!(r.verified);
        assert_eq!(r.ranges.len(), 1);
        assert!(m.ready, "次の録画も索引を取り込む");
    }

    #[test]
    fn export_failure_returns_row_to_selectable_failed_state() {
        let (mut c, mut m, path) =
            setup_export_injected(|b, path| b.fail_export(path, "出力を書けませんでした"));
        confirm(&mut c, &mut m);
        assert!(m.save_next());
        settle(&mut c, &mut m);
        let row = m.recs.iter().find(|r| r.path == path).unwrap();
        assert_eq!(row.status, RecStatus::Failed);
        assert!(
            m.toast
                .as_ref()
                .is_some_and(|t| t.text.contains("保存できませんでした"))
        );
        // 失敗した行は「これから」から選び直せる。
        let i = m.recs.iter().position(|r| r.path == path).unwrap();
        m.open(i);
        assert_eq!(m.cur, Some(i));
    }

    #[test]
    fn export_start_rejection_is_terminal_and_not_stuck_saving() {
        let (mut c, mut m, path) =
            setup_export_injected(|b, path| b.reject_export(path, "保存を始められませんでした"));
        confirm(&mut c, &mut m);
        assert!(m.save_next());
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        let row = m.recs.iter().find(|r| r.path == path).unwrap();
        assert_eq!(row.status, RecStatus::Failed);
        assert_ne!(row.status, RecStatus::Exporting);
        assert!(
            m.toast
                .as_ref()
                .is_some_and(|t| t.text.contains("保存を始められませんでした"))
        );
    }

    #[test]
    fn multi_range_export_is_excluded_from_learning() {
        let (mut c, mut m) = setup();
        m.seek(40.0);
        m.add_range();
        // 範囲が 2 つ: どちらも最後まで流してから保存が開く。
        let ms = confirm(&mut c, &mut m);
        assert!(ms > 15_000.0, "2 つの範囲を順に流す: {ms}");
        assert!(m.save_next());
        let fx = m.take_effects();
        // FakeBackend でも保存要求の組み立てを直接確かめる。
        let export = fx.iter().find_map(|e| match e {
            Effect::Export { ranges, .. } => Some(ranges.len()),
            _ => None,
        });
        assert_eq!(export, Some(2));
        c.apply(&mut m, fx);
        c.pump(&mut m);
        c.pump(&mut m);
        let saved = m
            .recs
            .iter()
            .filter(|r| r.status == RecStatus::Saved)
            .count();
        assert_eq!(saved, 4);
    }

    #[test]
    fn confirmation_playback_state_is_forwarded_to_backend() {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        let probe = b.confirmation_playback_probe();
        let (mut c, mut m) = setup_with(b);
        let mut sim = SimPlayer::default();
        sim.seek(m.t);
        let mut saw_active = false;
        for _ in 0..20_000 {
            let fx = m.take_effects();
            for cmd in c.apply(&mut m, fx) {
                sim.on_cmd(&cmd);
            }
            if probe.load(std::sync::atomic::Ordering::SeqCst) {
                saw_active = true;
            } else if saw_active {
                break;
            }
            sim.advance(0.016);
            let now = m.now_ms + 16.0;
            m.tick(now, Some(sim.t));
        }
        assert!(saw_active, "確認再生の開始が Backend へ届く");
        assert!(
            !probe.load(std::sync::atomic::Ordering::SeqCst),
            "確認再生の終了も Backend へ届く"
        );
    }

    #[test]
    fn reload_player_effect_is_player_local() {
        let (mut c, mut m) = setup();
        let cmds = c.apply(&mut m, vec![Effect::ReloadPlayer]);
        assert_eq!(cmds, vec![PlayerCmd::Reload]);
    }

    #[test]
    fn volume_is_saved_to_backend_settings() {
        let (mut c, mut m) = setup();
        m.set_volume(72.0, true);
        let fx = m.take_effects();
        let cmds = c.apply(&mut m, fx);
        assert_eq!(c.backend.settings().preview_volume_percent, 72);
        assert!(c.backend.settings().preview_muted);
        assert!(cmds.contains(&PlayerCmd::Volume {
            percent: 72,
            muted: true
        }));
        // 次に起動したときも同じ音量。
        let mut m2 = Model::new();
        c.init(&mut m2);
        assert_eq!((m2.vol, m2.muted), (72, true));
    }

    #[test]
    fn tidy_flow_with_gate_and_backend_delete() {
        let (mut c, mut m) = setup();
        m.enter_tidy();
        let fx = m.take_effects();
        let cmds = c.apply(&mut m, fx);
        assert!(
            cmds.contains(&PlayerCmd::Unload),
            "整理画面へ入るときは見えないプレーヤーを閉じる"
        );
        c.pump(&mut m);
        // 15-13-25 の強検証が終わり、3 本とも検証済み。
        assert_eq!(m.tidy_ready().len(), 3);
        assert_eq!(m.tidy_blocked(), 1, "15-06-40 の盛り上がり");
        assert!(!m.can_delete());
        let i = m.tidy_rows()[1];
        m.tidy_dismiss(i);
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        assert!(
            m.recs[i].attention.iter().all(|a| a.dismissed),
            "Backend にも記録"
        );
        assert!(m.tidy_delete());
        let fx = m.take_effects();
        let cmds = c.apply(&mut m, fx);
        assert!(
            cmds.contains(&PlayerCmd::Unload),
            "削除の前にプレーヤーを閉じる"
        );
        // 通知は削除が終わってから。
        c.pump(&mut m);
        let toast = m.toast.as_ref().unwrap();
        assert!(
            toast.text.starts_with("3 本を削除しました"),
            "{}",
            toast.text
        );
        assert!(toast.done);
        assert!(m.tidy_rows().is_empty());
        assert_eq!(
            m.recs
                .iter()
                .filter(|r| r.status == RecStatus::Deleted)
                .count(),
            3
        );
    }

    #[test]
    fn stale_generation_is_refused_by_backend() {
        let (mut c, mut m) = setup();
        m.enter_tidy();
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        let ok = m.tidy_ready()[0];
        let path = m.recs[ok].path.clone();
        // 画面が見せた世代と Backend の世代が違う（見せたあとに照合し直した）。
        c.apply(&mut m, vec![Effect::Delete(vec![(path.clone(), 999)])]);
        c.pump(&mut m);
        assert_ne!(
            m.recs.iter().find(|r| r.path == path).unwrap().status,
            RecStatus::Deleted
        );
        assert_eq!(
            m.toast.as_ref().unwrap().text,
            "削除の前提を満たしていません: 確かめた内容が変わりました"
        );
    }

    #[test]
    fn skip_is_sent_to_backend_and_kept_in_todo() {
        let (mut c, mut m) = setup();
        let path = m.rec().unwrap().path.clone();
        m.skip();
        settle(&mut c, &mut m);
        c.refresh_recs(&mut m);
        let r = m.recs.iter().find(|r| r.path == path).unwrap();
        assert_eq!(r.status, RecStatus::Skipped);
        let item = c
            .backend
            .list_recordings()
            .unwrap()
            .into_iter()
            .find(|i| i.path == path)
            .unwrap();
        assert_eq!(item.state, RecordingState::Skipped);
    }

    #[test]
    fn opening_live_recording_is_refused() {
        let (_c, mut m) = setup();
        let live = m
            .recs
            .iter()
            .position(|r| r.status == RecStatus::Live)
            .unwrap();
        let before = m.cur;
        m.open(live);
        assert_eq!(m.cur, before);
    }

    #[test]
    fn empty_state_without_folder() {
        let b = FakeBackend::instant();
        let mut c = Controller::new(b);
        let mut m = Model::new();
        c.init(&mut m);
        assert_eq!(m.screen, Screen::Empty);
        assert!(m.output_label.is_none());
        c.pick_folder(&mut m, PathBuf::from(r"D:\obs"));
        assert_eq!(m.screen, Screen::Review);
        assert_eq!(m.dir_label, r"D:\obs");
    }

    #[test]
    fn output_dir_can_be_changed() {
        let (mut c, mut m) = setup();
        c.pick_output_dir(&mut m, Some(PathBuf::from(r"E:\clips")));
        assert_eq!(m.output_label.as_deref(), Some(r"E:\clips"));
        c.pick_output_dir(&mut m, None);
        assert_eq!(m.output_label.as_deref(), Some(r"D:\obs\Clips"));
    }
}
