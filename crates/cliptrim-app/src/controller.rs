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
use crate::model::{Attention, Effect, Model, Range, Rec, RecStatus, Screen, fmt_bytes};

/// 画面側で保持する画素の上限（perf#9）。超えた分は現行でないものから捨て、
/// 見せるときに backend から取り直す（行の絵は可視時の再取得、帯は再 decode）。
const STRIP_CAP: usize = 8;
/// 片付けに入ったとき先回りして帯を作る行数（初期の表示より少し多め）。
const TIDY_INITIAL_THUMB_ROWS: usize = 8;
const ROW_THUMB_CAP: usize = 48;
const WAVE_CAP: usize = 8;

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

impl Assets {
    /// 画素の強参照を上限に収める。現行の録画と引数で残すものは捨てない。
    /// 1 回の呼び出しで上限まで捨て切る。
    pub(crate) fn cap_images(&mut self, current: Option<&std::path::Path>) {
        fn evict<V>(map: &mut HashMap<PathBuf, V>, cap: usize, keep: Option<&std::path::Path>) {
            while map.len() > cap {
                let victim = map.keys().find(|k| Some(k.as_path()) != keep).cloned();
                let Some(victim) = victim else { break };
                map.remove(&victim);
            }
        }
        evict(&mut self.thumbs, STRIP_CAP, current);
        evict(&mut self.waves, WAVE_CAP, current);
        evict(&mut self.row_thumbs, ROW_THUMB_CAP, None);
    }
}

pub use crate::recording::PlayerCmd;

/// まとめて削除の集計（結果がそろったら 1 回だけ通知する）。
#[derive(Default)]
struct DeleteBatch {
    pending: HashSet<PathBuf>,
    removed: usize,
    freed: i64,
    /// 失敗した本数（即時の拒否・実行時の失敗の両方。監査 ux#11）。
    failed: usize,
    failure: Option<String>,
}

pub struct Controller {
    pub backend: Box<dyn Backend>,
    pub assets: Assets,
    /// 強検証を始めた録画（重ねて始めない）。
    verifying: HashSet<PathBuf>,
    /// 書き出し中の録画。フォルダーを替えても残り、閉じるときに待つ。
    exporting: HashSet<PathBuf>,
    /// 提案の計算（開いた録画）。終わるまで確認再生を少し待つ。
    sug_job: Option<(PathBuf, JobId)>,
    index_job: Option<(PathBuf, JobId)>,
    delete_batch: Option<DeleteBatch>,
    /// まとめて削除に失敗した録画の短い理由（行に残す。監査 ux#11）。
    delete_errors: HashMap<PathBuf, String>,
    /// 保存に失敗した録画の短い理由（一覧の行に残す。監査 ux#20）。
    save_errors: HashMap<PathBuf, String>,
    /// ごみ箱への移動を頼んだ録画（終わったら通知する）。片付けのまとめて削除とは別。
    /// 録画ごとに追う（連続して頼まれた分も失敗を取りこぼさない。監査 ux#12）。
    pending_trash: HashSet<PathBuf>,
    /// ごみ箱から戻すように頼まれた録画。一覧に戻ったら開く。
    returning: HashSet<PathBuf>,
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

/// 行や通知に残せる短い理由（パス入りや長文は畳む。監査 ux#20 の規則）。
/// 畳んだときの文言は保存・削除それぞれのものを渡す。
fn short_reason(m: &str, fallback: &str) -> String {
    if m.chars().count() <= 40 && !m.contains(['/', '\\']) {
        m.to_string()
    } else {
        fallback.to_string()
    }
}

/// 前提の拒否は enum の接頭辞（「保存の前提を満たしていません: 」など）を外し、
/// 対処の文言だけを出す（監査 ux#20）。
fn rejection_reason(err: &BackendError) -> String {
    match err {
        BackendError::ExportRejected(m) | BackendError::RemovalRejected(m) => m.clone(),
        _ => err.to_string(),
    }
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
            exporting: HashSet::new(),
            sug_job: None,
            index_job: None,
            delete_batch: None,
            delete_errors: HashMap::new(),
            save_errors: HashMap::new(),
            pending_trash: HashSet::new(),
            returning: HashSet::new(),
            estimated: None,
            review_playback_active: false,
            started: Instant::now(),
        }
    }

    /// 起動時: 設定（音量・プリセット）・学習・一覧を読み、最初の録画を開く。
    pub fn init(&mut self, model: &mut Model) -> Vec<PlayerCmd> {
        let settings = self.backend.settings();
        model.restore_preferences(
            settings.preview_volume_percent,
            settings.preview_muted,
            settings.keep_last_seconds,
        );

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
        self.returning.clear();
        match self.backend.recordings_dir() {
            Some(dir) => {
                model.change_directory(Some(dir.display().to_string()));
                // 旧フォルダーの画素は世代ごと破棄する（使い回さない）。
                self.assets.thumbs.clear();
                self.assets.waves.clear();
                self.assets.row_thumbs.clear();
                self.refresh_recs(model);
                self.resume_verification(model);
                model.start();
            }
            None => {
                model.change_directory(None);
            }
        }
        self.refresh_output(model);
        let fx = model.take_effects();
        self.apply(model, fx)
    }

    /// 前回、確かめ終わる前に閉じた録画の続き。片付けの入口は確かめた録画が無いと開かないので、
    /// ここで始めないと片付けられないまま残る。
    fn resume_verification(&mut self, model: &Model) {
        for path in model.unverified_saved() {
            if self.verifying.insert(path.to_path_buf()) {
                self.backend.start_verification(path);
            }
        }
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
        model.set_destination(
            self.backend
                .output_dir()
                .map(|info| (info.dir.display().to_string(), info.problem)),
        );
    }

    /// 一覧（と片付けの盛り上がり）を取り直して Model へ。
    pub fn refresh_recs(&mut self, model: &mut Model) {
        let listing_failed = self.backend.listing_failed();
        let items = match self.backend.list_recordings() {
            Ok(items) => items,
            Err(_) => {
                model.note_listing_failed();
                return;
            }
        };
        let deletable = self.backend.deletable_recordings();
        let recs = items
            .iter()
            .map(|item| {
                let key = (item.size, item.last_write_time.utc_ticks());
                if model
                    .find_recording(&item.path)
                    .is_some_and(|old| old.file_key() != key)
                {
                    self.assets.thumbs.remove(&item.path);
                    self.assets.waves.remove(&item.path);
                    self.assets.row_thumbs.remove(&item.path);
                    self.assets.suggestions.remove(&item.path);
                    self.assets.verify_progress.remove(&item.path);
                    self.save_errors.remove(&item.path);
                    self.delete_errors.remove(&item.path);
                }
                if let Some(t) = &item.thumbnail {
                    // 同じ録画の行の絵は 1 度だけ受け取る（画像の変換を繰り返さない）。
                    self.assets
                        .row_thumbs
                        .entry(item.path.clone())
                        .or_insert_with(|| t.clone());
                }
                let status = match item.state {
                    // ごみ箱へ移し終わるまで実体は残る。「これから」へ戻して見せない。
                    _ if self.pending_trash.contains(&item.path) => RecStatus::Deleted,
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
                let verification_failed =
                    del.is_some_and(|d| matches!(d.verification, VerificationState::Failed { .. }));
                Rec {
                    path: item.path.clone(),
                    file_name: item.file_name.clone(),
                    dur: item.duration.map(MediaTime::seconds).unwrap_or(0.0),
                    size: item.size,
                    last_write_ticks: key.1,
                    status,
                    sug,
                    conf: item.suggestion.as_ref().map(|s| s.label.clone()),
                    ranges: item.saved_ranges.iter().map(range_of).collect(),
                    sel: item.saved_ranges.len().saturating_sub(1),
                    verified,
                    verification_failed,
                    delete_error: self.delete_errors.get(&item.path).cloned(),
                    save_error: self.save_errors.get(&item.path).cloned(),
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
        if listing_failed {
            model.note_listing_failed();
        }
        // 行の絵の取り込みでも上限を適用する（現行の録画は残す）。
        let current = model.rec().map(|r| r.path.clone());
        self.assets.cap_images(current.as_deref());
    }

    /// Model の作用を Backend へ渡す。プレーヤー向けは返す。
    pub fn apply(&mut self, model: &mut Model, effects: Vec<Effect>) -> Vec<PlayerCmd> {
        let mut out = Vec::new();
        for e in effects {
            match e {
                Effect::Open(path) => out.extend(self.open(model, &path)),
                Effect::Seek(t) => out.push(PlayerCmd::Seek(t)),
                Effect::Play(p) => out.push(PlayerCmd::Play(p)),
                Effect::ReloadPlayer => out.push(PlayerCmd::Reload),
                Effect::RetryIndex(path) => {
                    // 索引だけを作り直す（映像は開いたまま）。
                    let job = self.backend.start_index(&path);
                    self.track_index_job(model, &path, job);
                }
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
                    if !model.is_deleting() {
                        continue;
                    }
                    // 自分のプレーヤーが元の録画を開いたままだと削除が塞がれる。
                    let open = model.rec().map(|r| r.path.clone());
                    if model.screen == Screen::Review
                        && items.iter().any(|(p, _)| Some(p) == open.as_ref())
                    {
                        model.go_next();
                    }
                    if model.screen != Screen::Review
                        || model.rec().map(|r| &r.path) != open.as_ref()
                    {
                        out.push(PlayerCmd::Unload);
                    }
                    self.delete(model, items);
                }
                Effect::Skip(path) => self.backend.skip_recording(&path),
                Effect::Unskip(path) => self.backend.unskip_recording(&path),
                Effect::Untrash(path) => self.untrash(model, path),
                Effect::PrepareTidy => self.enter_tidy(model),
                Effect::Trash(path) => {
                    // 自分のプレーヤーが元の録画を開いたままだとごみ箱への移動が塞がれる。
                    out.push(PlayerCmd::Unload);
                    let result = self
                        .assets
                        .summary
                        .as_ref()
                        .map(|s| &s.identity)
                        .filter(|id| Path::new(&id.canonical_path) == path)
                        .ok_or_else(|| BackendError::RemovalRejected(REASON_SOURCE_CHANGED.into()))
                        .and_then(|id| self.backend.trash_source(id));
                    match result {
                        Ok(_) => {
                            self.pending_trash.insert(path);
                        }
                        Err(err) => {
                            // 即時拒否では SourceRemoved が来ない。先行した Deleted を戻す。
                            if let Some(row) = model.find_recording_mut(&path) {
                                row.status = RecStatus::Todo;
                            }
                            model.forget_put_aside(&path);
                            self.refresh_recs(model);
                            model.toast(&rejection_reason(&err));
                        }
                    }
                }
                Effect::RangesChanged => self.estimate(model, true),
            }
        }
        // 作用の処理中に Model が積んだもの（通知など）は次の apply で拾う。
        self.sync_confirmation_playback(model);
        out
    }

    /// ごみ箱から戻す。まだ移している途中なら、移し終わってから戻す。
    fn untrash(&mut self, model: &mut Model, path: PathBuf) {
        if self.pending_trash.contains(&path) {
            self.returning.insert(path);
        } else if let Err(err) = self.backend.restore_trashed(&path) {
            model.restore_failed(&path, &rejection_reason(&err));
        }
    }

    /// ごみ箱から戻す処理が終わった。
    fn note_restored(&mut self, model: &mut Model, path: &Path, message: Option<String>) {
        if let Some(why) = message {
            self.returning.remove(path);
            let why = short_reason(&why, "ごみ箱を確認してください");
            model.restore_failed(path, &why);
        } else {
            self.returning.insert(path.to_path_buf());
        }
    }

    /// ごみ箱から戻って一覧に並んだ録画を開く。
    fn open_returned(&mut self, model: &mut Model) {
        let waiting = self.returning.iter();
        let found = waiting
            .filter(|p| !self.pending_trash.contains(*p))
            .filter_map(|p| model.index_of(p))
            .find(|&i| model.recording(i).status.is_todo());
        if let Some(i) = found {
            self.returning.remove(&model.recording(i).path);
            model.open_restored(i);
        }
    }

    fn sync_confirmation_playback(&mut self, model: &Model) {
        let active = model.confirmation_playback_active();
        if active != self.review_playback_active {
            self.review_playback_active = active;
            self.backend.set_confirmation_playback_active(active);
        }
    }

    fn delete(&mut self, model: &mut Model, items: Vec<(PathBuf, u64)>) {
        // 受付から完了までは再受付を止める。先の処理をまとめて報告できなくなるため、
        // 実行中に来た依頼は捨てる（ボタンは Model 側で閉じている。監査 ux#11）。
        if self
            .delete_batch
            .as_ref()
            .is_some_and(|b| !b.pending.is_empty())
        {
            return;
        }
        let mut batch = DeleteBatch::default();
        for (p, generation) in items {
            self.delete_errors.remove(&p);
            let confirmation = RemovalConfirmation {
                user_confirmed: true,
                verification_generation: generation,
            };
            match self.backend.delete_source(&p, &confirmation) {
                Ok(_) => {
                    batch.pending.insert(p);
                }
                Err(err) => {
                    batch.failed += 1;
                    let reason = rejection_reason(&err);
                    self.delete_errors
                        .insert(p, short_reason(&reason, "削除できませんでした"));
                    batch.failure.get_or_insert(reason);
                }
            }
        }
        if batch.pending.is_empty() {
            model.finish_deletion(0, batch.failed, 0, batch.failure);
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
        if let Some(r) = model.find_recording_mut(&path) {
            r.est = est.map(|e| (e.kept_bytes as f64, e.freed_bytes as f64));
        }
        if est.is_some() {
            self.estimated = Some((path, ranges));
        }
    }

    /// 索引ジョブの終わりを追う。即座に終わっている場合もある（失敗が速い・索引が済）。
    fn track_index_job(&mut self, model: &mut Model, path: &Path, job: JobId) {
        match self.backend.job_status(job) {
            JobStatus::Failed { .. } => {
                if model.rec().is_some_and(|r| r.path == path) {
                    model.note_index_failed();
                }
            }
            s if s.is_done() => {}
            _ => self.index_job = Some((path.to_path_buf(), job)),
        }
    }

    fn open(&mut self, model: &mut Model, path: &Path) -> Vec<PlayerCmd> {
        self.estimated = None;
        match self.backend.open_recording(path) {
            Ok(summary) => {
                let key = (summary.identity.size, summary.identity.last_write_utc_ticks);
                if let Some(row) = model.find_recording_mut(path) {
                    if row.file_key() != key {
                        self.assets.summary = None;
                        model.note_open_failed();
                        model.toast(REASON_SOURCE_CHANGED);
                        return vec![PlayerCmd::Unload];
                    }
                    row.dur = summary.duration.seconds();
                }
                let fps: f64 = summary
                    .video
                    .frame_rate_label
                    .trim_end_matches("fps")
                    .parse()
                    .unwrap_or(crate::model::DEFAULT_FPS);
                let label = format!(
                    "{}×{} {}",
                    summary.video.width, summary.video.height, summary.video.frame_rate_label
                );
                let blocked = (!summary.eligibility.is_supported).then(|| {
                    summary
                        .eligibility
                        .blocking()
                        .next()
                        .map(|i| i.message.clone())
                        .unwrap_or_else(|| "この録画は保存できない形式です".to_string())
                });
                model.open_video(fps, label, blocked);
                self.assets.summary = Some(summary);
            }
            Err(err) => {
                // 開けなかった: 前の録画の映像を残すと、見ているものと操作対象がずれる。
                // プレーヤーを空にして「開けません・Enter で開き直す」の状態にする。
                model.note_open_failed();
                model.toast(&err.to_string());
                return vec![PlayerCmd::Unload];
            }
        }
        let index_job = self.backend.start_index(path);
        self.track_index_job(model, path, index_job);
        self.backend.start_thumbnails(path);
        self.backend.start_waveform(path);
        let saved = model.rec().is_some_and(|r| r.status.is_saved());
        if !saved {
            let job = self.backend.start_suggestion(path);
            let done = self.backend.job_status(job).is_done();
            model.suggestion_finished(done);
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
            model.set_timebase(tb.to_seconds(1));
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
        self.assets.cap_images(Some(path));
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
                        model.suggestion_finished(true);
                    }
                }
            }
        }
    }

    fn export(&mut self, model: &mut Model, path: &Path, ranges: &[Range], from_suggestion: bool) {
        // やり直す保存では前の失敗の理由を行から外す。
        self.save_errors.remove(path);
        let tb = self.time_base_for(path);
        let dur = model
            .find_recording(path)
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
            if let Some(r) = model.find_recording_mut(path) {
                r.status = RecStatus::Failed;
            }
            model.toast("録画が変わりました・開き直してください");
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
            exclude_from_learning: model.exclude_from_learning,
        };
        self.exporting.insert(path.to_path_buf());
        if let Err(err) = self.backend.start_export(&req) {
            self.exporting.remove(path);
            // 保存できなかった: これからに戻し、行に「保存できませんでした」。
            if let Some(r) = model.find_recording_mut(path) {
                r.status = RecStatus::Failed;
            }
            // 前提の拒否は接頭辞を外して対処を先に出す（監査 ux#20）。
            let msg = rejection_reason(&err);
            self.refresh_output(model);
            model.toast(&msg);
        }
    }

    fn enter_tidy(&mut self, model: &mut Model) {
        self.refresh_recs(model);
        // 帯の作成は最初に見える分だけここで始め、残りはスクロールで
        // 可視になった行から描画側が始める（perf#8）。検証は全件進める。
        let rows = model.tidy_rows();
        for (n, &i) in rows.iter().enumerate() {
            let path = model.recording(i).path.clone();
            if !model.recording(i).verified && self.verifying.insert(path.clone()) {
                self.backend.start_verification(&path);
            }
            if n < TIDY_INITIAL_THUMB_ROWS && !self.assets.thumbs.contains_key(&path) {
                self.backend.start_thumbnails(&path);
            }
        }
    }

    /// 片付けの可視行の帯を用意する。backend に残っていれば写すだけ、
    /// 無ければ作成を始める（perf#8・作成済み・作成中・失敗では何もしない）。
    pub fn ensure_tidy_strip(&mut self, path: &Path) {
        if self.assets.thumbs.contains_key(path) {
            return;
        }
        let thumbs = self.backend.thumbnails(path);
        if !thumbs.is_empty() {
            self.assets.thumbs.insert(path.to_path_buf(), thumbs);
            self.assets.thumbs_gen += 1;
            self.assets.cap_images(Some(path));
            return;
        }
        self.backend.start_thumbnails(path);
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
                BackendEvent::RecordingsChanged => refresh = true,
                BackendEvent::VerificationChanged { path } => {
                    refresh = true;
                    if matches!(
                        self.backend.verification(&path),
                        VerificationState::Failed { .. }
                    ) {
                        // 次に片付けを開いたとき確かめ直せるようにする。
                        self.verifying.remove(&path);
                    }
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
                    self.exporting.remove(&path);
                    if succeeded {
                        let outcome = self.backend.export_state(&path).result;
                        let done: Vec<_> = outcome
                            .map(|o| o.clips.into_iter().filter(|c| c.succeeded).collect())
                            .unwrap_or_default();
                        let bytes: i64 = done.iter().map(|c| c.size).sum();
                        let text = if done.len() > 1 {
                            format!("{} か所を保存しました・学習には使いません", done.len())
                        } else if let Some(r) = model
                            .find_recording(&path)
                            .filter(|_| model.ends_with_summary())
                        {
                            format!("{}秒の動画を保存しました", r.keep_len().round() as i64)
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
                        if let Some(r) = model.find_recording_mut(&path) {
                            r.status = RecStatus::Failed;
                            // 短い理由は一覧の行に残す（監査 ux#20）。
                            r.save_error = message
                                .as_deref()
                                .map(|m| short_reason(m, "保存できませんでした"));
                        }
                        if let Some(m) = &message {
                            self.save_errors
                                .insert(path.clone(), short_reason(m, "保存できませんでした"));
                        }
                        // パス入りや長文の内部詳細はトーストに出さない（監査 ux#20）。
                        // 短い対処の文言（空き不足・録画の変更など）だけを出す。
                        fn toastable(m: &str) -> bool {
                            m.chars().count() <= 40 && !m.contains(['/', '\\'])
                        }
                        model.toast(&match message {
                            // 理由がすでに失敗の文言を含むなら重ねない（監査 ux#20）。
                            Some(m) if m.contains("保存できませんでした") => {
                                if toastable(&m) {
                                    m
                                } else {
                                    "保存できませんでした".to_string()
                                }
                            }
                            // 対処を含む決まった理由は前置きを足さずそのまま出す
                            // （即時の拒否と同じ文言に統一。監査 ux#20）。
                            Some(m)
                                if m == crate::backend::REASON_SOURCE_CHANGED
                                    || m == crate::backend::REASON_NO_SPACE =>
                            {
                                m
                            }
                            Some(m) if toastable(&m) => format!("保存できませんでした・{m}"),
                            _ => "保存できませんでした".to_string(),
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
                BackendEvent::SourceRestored { path, message } => {
                    refresh = true;
                    self.note_restored(model, &path, message);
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
                    if let Some((p, j)) = self.index_job.clone()
                        && j == job
                        && self.backend.job_status(job).is_done()
                    {
                        self.index_job = None;
                        let failed =
                            matches!(self.backend.job_status(job), JobStatus::Failed { .. });
                        if failed {
                            // 開いている録画の索引だけを知らせる（他の録画の失敗は出さない）。
                            if model.rec().is_some_and(|r| r.path == p) {
                                model.note_index_failed();
                            }
                        } else {
                            self.pull_media(model, &p);
                        }
                    }
                }
            }
        }
        if refresh {
            self.refresh_recs(model);
            self.open_returned(model);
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
        // ごみ箱への移動（片付けのまとめて削除とは別口）。
        if self.pending_trash.remove(path) {
            if removed {
                if self.returning.remove(path) {
                    self.untrash(model, path.to_path_buf());
                } else if !model.is_put_aside(path) {
                    model.toast("ごみ箱に移しました");
                }
            } else {
                self.returning.remove(path);
                model.forget_put_aside(path);
                // 失敗は対象を示す（行は実体が残るので再読み込みで一覧に戻る。監査 ux#12）。
                let reason = match message {
                    Some(m) if !m.is_empty() => format!("・{m}"),
                    _ => String::new(),
                };
                let name = model.find_recording(path).map(|r| r.short_name());
                model.toast(&match name {
                    Some(n) => format!("{n}・ごみ箱に移せませんでした{reason}"),
                    None => format!("ごみ箱に移せませんでした{reason}"),
                });
            }
            return;
        }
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
            batch.failed += 1;
            let reason = message.unwrap_or_else(|| "削除できませんでした".into());
            batch.failure.get_or_insert_with(|| reason.clone());
            self.delete_errors.insert(
                path.to_path_buf(),
                short_reason(&reason, "削除できませんでした"),
            );
        }
        if !batch.pending.is_empty() {
            return;
        }
        let batch = self.delete_batch.take().expect("batch");
        model.finish_deletion(batch.removed, batch.failed, batch.freed, batch.failure);
    }

    /// 起動からの経過（ms）。Model の時計に使う。
    pub fn now_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }
}

impl Controller {
    /// 書き出しが残っている（閉じると保存が失われる）。
    pub(crate) fn is_exporting(&self) -> bool {
        !self.exporting.is_empty()
    }
    pub(crate) fn set_waker(&self, waker: Waker) {
        self.backend.set_waker(waker);
    }
    pub(crate) fn next_poll(&self) -> Option<std::time::Duration> {
        self.backend.next_poll()
    }
    pub(crate) fn set_theme_dark(&self, dark: Option<bool>) {
        self.backend.set_theme_dark(dark);
    }
    pub(crate) fn set_glass(&self, value: bool) {
        self.backend.set_glass(value);
    }
    pub(crate) fn set_highlight_preanalysis_enabled(&self, value: bool) {
        self.backend.set_highlight_preanalysis_enabled(value);
    }
    pub(crate) fn request_row_thumb(&self, path: &Path) {
        if !self.assets.row_thumbs.contains_key(path) {
            self.backend.request_row_thumb(path);
        }
    }
    pub(crate) fn thumbnail_at(&self, path: &Path, at: MediaTime) -> Option<ThumbnailImage> {
        self.backend.thumbnail_at(path, at)
    }
    pub(crate) fn strip(&self, path: &Path) -> Option<&[TimelineThumbnail]> {
        self.assets.thumbs.get(path).map(Vec::as_slice)
    }
    /// 保存した動画の確認の進み（分からなければ None）。
    pub(crate) fn verify_fraction(&self, path: &Path) -> Option<f64> {
        self.assets.verify_progress.get(path).copied().flatten()
    }
    pub(crate) fn row_image(&self, path: &Path) -> Option<&ThumbnailImage> {
        self.assets.row_thumbs.get(path)
    }
    pub(crate) fn waveform(&self, path: &Path) -> Option<&WaveformData> {
        self.assets.waves.get(path)
    }
    pub(crate) fn learning_info(&self) -> Option<&LearningInfo> {
        self.assets.learning.as_ref()
    }
    pub(crate) fn video_time_base(&self) -> TimeBase {
        self.assets
            .summary
            .as_ref()
            .map(|s| s.duration.time_base())
            .unwrap_or_else(|| TimeBase::new(1, 15360).expect("time_base"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeBackend;
    use crate::model::Key;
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
        // 短い理由は行に残る（監査 ux#20）。
        assert_eq!(row.save_error.as_deref(), Some("出力を書けませんでした"));
        // 失敗した行は「これから」から選び直せる。
        let i = m.recs.iter().position(|r| r.path == path).unwrap();
        m.open(i);
        assert_eq!(m.cur, Some(i));
    }

    #[test]
    fn source_changed_failure_toasts_action_first_without_prefix() {
        let (mut c, mut m, _path) = setup_export_injected(|b, path| {
            b.fail_export(path, crate::backend::REASON_SOURCE_CHANGED)
        });
        confirm(&mut c, &mut m);
        assert!(m.save_next());
        settle(&mut c, &mut m);
        // 録画の変更は前置きを足さず決まった文言だけ。即時の拒否と同じ文言に統一（監査 ux#20）。
        assert_eq!(
            m.toast.as_ref().map(|t| t.text.as_str()),
            Some(crate::backend::REASON_SOURCE_CHANGED)
        );
    }

    #[test]
    fn no_space_failure_toasts_unified_copy() {
        let (mut c, mut m, _path) =
            setup_export_injected(|b, path| b.fail_export(path, crate::backend::REASON_NO_SPACE));
        confirm(&mut c, &mut m);
        assert!(m.save_next());
        settle(&mut c, &mut m);
        assert_eq!(
            m.toast.as_ref().map(|t| t.text.as_str()),
            Some(crate::backend::REASON_NO_SPACE)
        );
    }

    #[test]
    fn long_save_failure_folds_row_reason_to_save_wording() {
        let long = "出力を書けませんでした: D:/recordings/very/long/path/that/keeps/going.mp4";
        let (mut c, mut m, path) = setup_export_injected(move |b, path| b.fail_export(path, long));
        confirm(&mut c, &mut m);
        assert!(m.save_next());
        settle(&mut c, &mut m);
        let row = m.recs.iter().find(|r| r.path == path).unwrap();
        // 長文・パス入りは畳む。保存の失敗なので削除の文言にはならない（監査 ux#20）。
        assert_eq!(row.save_error.as_deref(), Some("保存できませんでした"));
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
    fn open_failure_unloads_player_and_marks_model() {
        let (mut c, mut m) = setup();
        // 録画中の録画は backend が開かない（model は行から開かせないので、作用を直接送る）。
        let live = c
            .backend
            .list_recordings()
            .unwrap()
            .into_iter()
            .find(|r| r.is_writing)
            .unwrap()
            .path;
        let cmds = c.apply(&mut m, vec![Effect::Open(live)]);
        assert_eq!(cmds, vec![PlayerCmd::Unload], "前の映像を残さない");
        assert!(m.is_open_failed());
        assert_eq!(m.status_text(), "録画を開けません・Enter で開き直す");
    }

    #[test]
    fn index_failure_is_surfaced_and_enter_retries() {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        // 開く録画（最初の未処理）の索引を失敗させておく（init で開かれる前に注入する）。
        let first = b
            .list_recordings()
            .unwrap()
            .into_iter()
            .find(|r| r.state == crate::backend::RecordingState::Unprocessed)
            .unwrap()
            .path;
        b.fail_index(&first, "索引を作れませんでした");
        let injection = b.clone();
        let (mut c, mut m) = setup_with(b);
        assert!(
            m.is_index_failed(),
            "索引の失敗は「準備しています」のままにしない"
        );
        assert_eq!(m.status_text(), "録画を準備できません・Enter で再試行");
        assert!(!m.ready);
        // Enter で索引だけを作り直す（失敗の注入が残っている間はまた失敗する）。
        m.key(crate::model::Key::Enter);
        let fx = m.take_effects();
        assert!(
            fx.iter().any(|e| matches!(e, Effect::RetryIndex(_))),
            "Enter は RetryIndex を出す: {fx:?}"
        );
        c.apply(&mut m, fx);
        c.pump(&mut m);
        assert!(m.is_index_failed(), "失敗が続くなら状態も続く");
        // 失敗の注入を外してもう一度: 索引ができて準備完了になる。
        injection.fail_index_clear(&first);
        m.key(crate::model::Key::Enter);
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        assert!(!m.is_index_failed());
        assert!(m.ready, "索引ができれば準備完了に戻る");
    }

    #[test]
    fn ensure_tidy_strip_copies_backend_strip_without_restarting() {
        let (mut c, mut m) = setup();
        m.enter_tidy();
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        // 片付けの行の帯がそろったら、いったん手元のキャッシュから外す
        //（上限で追い出された状況の再現）。
        let i = m.tidy_rows()[0];
        let path = m.recs[i].path.clone();
        assert!(c.assets.thumbs.contains_key(&path), "前段: 帯がある");
        c.assets.thumbs.remove(&path);
        // 取り直し: backend に残っているので新しい作成を始めずに写せる。
        c.ensure_tidy_strip(&path);
        assert!(
            c.assets.thumbs.contains_key(&path),
            "backend の帯を写して戻る"
        );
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
    fn mixed_delete_counts_failures_and_keeps_reason_on_row() {
        // 監査 ux#11: まとめて削除で 1 本だけ失敗しても結果に失敗分を含め、
        // 行に理由を残す。受付から完了までは再受付を止める。
        let (mut c, mut m) = setup();
        m.enter_tidy();
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        let i = m.tidy_rows()[1];
        m.tidy_dismiss(i);
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        assert!(m.can_delete());
        // 先頭の 1 件だけ世代を崩して即時失敗にし、残りは受理させる。
        let ready = m.tidy_ready();
        assert!(ready.len() >= 2);
        let failed_path = m.recs[ready[0]].path.clone();
        m.recs[ready[0]].verify_gen += 999;
        assert!(m.tidy_delete());
        assert!(!m.tidy_delete(), "受付直後にも二重送信できない");
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        assert!(m.is_deleting(), "受付から完了まで削除中");
        assert!(!m.can_delete(), "削除中は再受付を止める");
        c.pump(&mut m);
        assert!(!m.is_deleting(), "完了で解除");
        let toast = m.toast.as_ref().unwrap();
        assert_eq!(
            toast.text,
            format!("{} 本を削除・1 本は削除できませんでした", 2),
            "{}",
            toast.text
        );
        assert!(!toast.done, "混在は成功の緑チェックにしない");
        let failed = m.recs.iter().find(|r| r.path == failed_path).unwrap();
        assert_ne!(failed.status, RecStatus::Deleted);
        assert!(
            failed.delete_error.is_some(),
            "行に理由を残す: {:?}",
            failed.delete_error
        );
        // 再実行できる（対象は押した時点で照合し直される）。
        assert!(m.can_delete());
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
        for i in m.tidy_ready() {
            if i != ok {
                m.recs[i].verified = false;
            }
            m.tidy_dismiss(i);
        }
        m.recs[ok].verify_gen = 999;
        assert!(m.tidy_delete());
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        assert_ne!(
            m.recs.iter().find(|r| r.path == path).unwrap().status,
            RecStatus::Deleted
        );
        assert_eq!(m.toast.as_ref().unwrap().text, "確かめた内容が変わりました");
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
    fn trash_rejected_for_stale_preview_restores_row_immediately() {
        let (mut c, mut m) = setup();
        let path = m.rec().unwrap().path.clone();
        c.assets
            .summary
            .as_mut()
            .unwrap()
            .identity
            .last_write_utc_ticks -= 1;
        m.trash_press();
        m.trash_press();
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        assert!(c.pending_trash.is_empty());
        assert!(m.recs.iter().any(|r| r.path == path && r.status.is_todo()));
        assert_eq!(m.toast.unwrap().text, REASON_SOURCE_CHANGED);
    }

    #[test]
    fn row_stays_hidden_while_moving_to_the_trash() {
        let (mut c, mut m) = setup();
        let path = m.rec().unwrap().path.clone();
        c.pending_trash.insert(path.clone());
        c.refresh_recs(&mut m);
        let row = m.recs.iter().find(|r| r.path == path).unwrap();
        assert_eq!(row.status, RecStatus::Deleted);
    }

    #[test]
    fn unfinished_verification_resumes_when_the_folder_opens() {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        let unfinished: Vec<_> = b
            .list_recordings()
            .unwrap()
            .into_iter()
            .filter(|r| r.state == RecordingState::Saved && !r.verified)
            .map(|r| r.path)
            .collect();
        assert!(!unfinished.is_empty());
        let (c, _) = setup_with(b);
        for path in unfinished {
            assert_eq!(c.backend.verification(&path), VerificationState::Ready);
        }
    }

    #[test]
    fn trash_failure_names_the_recording_and_row_recovers() {
        // 監査 ux#12: 失敗時は対象を示し、行は実体が残るので一覧に戻る。
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        let injection = b.clone();
        let (mut c, mut m) = setup_with(b);
        let path = m.rec().unwrap().path.clone();
        let name = m.rec().unwrap().short_name();
        injection.fail_delete(&path, "ほかのアプリが開いています");
        m.trash_press();
        m.trash_press();
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        let toast = m.toast.as_ref().expect("通知が出る");
        assert_eq!(
            toast.text,
            format!("{name}・ごみ箱に移せませんでした・ほかのアプリが開いています"),
            "{}",
            toast.text
        );
        c.refresh_recs(&mut m);
        assert_ne!(
            m.recs.iter().find(|r| r.path == path).unwrap().status,
            RecStatus::Deleted,
            "移せなかった録画は一覧に戻る"
        );
    }

    #[test]
    fn undo_retries_after_restore_rejection_or_worker_failure() {
        for immediate in [true, false] {
            let (mut c, mut m) = setup();
            let path = m.rec().unwrap().path.clone();
            m.key(Key::Lengthen(5));
            let ranges = m.rec().unwrap().ranges.clone();
            m.key(Key::Discard);
            let discard = m.take_effects();
            if !immediate {
                c.apply(&mut m, discard.clone());
                c.pump(&mut m);
                let updates = m.take_effects();
                c.apply(&mut m, updates);
            }
            m.key(Key::TakeBack);
            let fx = m.take_effects();
            assert_eq!(fx, [Effect::Untrash(path.clone())]);
            if immediate {
                // まだごみ箱に存在しないので Backend が同期で拒否する。
                c.apply(&mut m, fx.clone());
                c.apply(&mut m, discard);
                c.pump(&mut m);
                let updates = m.take_effects();
                c.apply(&mut m, updates);
            } else {
                c.note_restored(&mut m, &path, Some("同名のファイルがあります".into()));
            }
            assert!(m.toast.as_ref().unwrap().undo);
            m.key(Key::TakeBack);
            let retry = m.take_effects();
            assert_eq!(retry, fx);
            c.apply(&mut m, retry);
            c.pump(&mut m);
            assert_eq!(m.rec().unwrap().path, path);
            assert_eq!(m.rec().unwrap().ranges, ranges);
            assert!(!m.is_put_aside(&path));
        }
    }

    #[test]
    fn taking_back_from_the_trash_reopens_the_recording() {
        // 移し終わる前に戻しても、移し終わってから戻しても、同じ録画に戻る。
        for wait_for_the_move in [true, false] {
            let (mut c, mut m) = setup();
            let path = m.rec().unwrap().path.clone();
            m.key(Key::Discard);
            let fx = m.take_effects();
            c.apply(&mut m, fx);
            if wait_for_the_move {
                c.pump(&mut m);
                assert!(m.toast.as_ref().unwrap().undo, "通知を差し替えない");
            }
            m.key(Key::TakeBack);
            let fx = m.take_effects();
            c.apply(&mut m, fx);
            for _ in 0..3 {
                c.pump(&mut m);
            }
            assert_eq!(m.rec().unwrap().path, path);
            assert!(m.rec().unwrap().status.is_todo());
            assert!(c.returning.is_empty());
        }
    }

    #[test]
    fn two_pending_trashes_are_tracked_individually() {
        // 監査 ux#12: 2 本続けて頼んでも後の依頼が前の追跡を上書きしない。
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        let injection = b.clone();
        let (mut c, mut m) = setup_with(b);
        let first = m.rec().unwrap().path.clone();
        injection.fail_delete(&first, "共有違反です");
        m.trash_press();
        m.trash_press();
        let second = m.rec().unwrap().path.clone();
        assert_ne!(first, second);
        m.trash_press();
        m.trash_press();
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        c.refresh_recs(&mut m);
        assert_ne!(
            m.recs.iter().find(|r| r.path == first).unwrap().status,
            RecStatus::Deleted,
            "失敗した方は残る"
        );
        assert_eq!(
            m.recs.iter().find(|r| r.path == second).unwrap().status,
            RecStatus::Deleted,
            "成功した方は移れる"
        );
    }

    #[test]
    fn trash_goes_to_backend_and_toasts_when_done() {
        let (mut c, mut m) = setup();
        let path = m.rec().unwrap().path.clone();
        m.trash_press();
        m.trash_press();
        let fx = m.take_effects();
        let cmds = c.apply(&mut m, fx);
        assert!(
            cmds.contains(&PlayerCmd::Unload),
            "ごみ箱へ移す前にプレーヤーを閉じる"
        );
        // 通知は移動が終わってから。
        c.pump(&mut m);
        let toast = m.toast.as_ref().expect("通知が出る");
        assert!(
            toast.text.starts_with("ごみ箱に移しました"),
            "{}",
            toast.text
        );
        c.refresh_recs(&mut m);
        assert_eq!(
            m.recs.iter().find(|r| r.path == path).unwrap().status,
            RecStatus::Deleted
        );
        let item = c
            .backend
            .list_recordings()
            .unwrap()
            .into_iter()
            .find(|i| i.path == path)
            .unwrap();
        assert_eq!(item.state, RecordingState::Deleted);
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
