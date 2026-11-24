//! 画面の状態（[`Model`]）と [`Backend`] の受け渡し。GPUI には依存しない。
//!
//! - [`Controller::apply`]: Model が積んだ [`Effect`] を Backend へ渡す（開く・保存・音量・
//!   片付け）。プレーヤー向けの作用（シーク・再生）は呼び出し側へ返す
//! - [`Controller::pump`]: Backend の通知を取り出し、一覧・索引（境界）・サムネイル・波形・
//!   提案・検証を取り込む。保存が終わったら強検証を始める
//!
//! 学習は fail-open: 提案が無い・失敗でも編集と保存は止めない。削除は Model のゲートを
//! 通ったものだけを渡し、Backend 側でも強検証と確認を再確認する（fail-closed）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use cliptrim_core::{ClipOrigin, CutRange, MediaTime, ReviewState, TimeBase};

use crate::backend::*;
use crate::model::{Attention, Effect, Model, Range, Rec, RecStatus};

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
}

/// プレーヤー（mpv または合成の映像）へ渡す作用。
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCmd {
    Load(PathBuf),
    Seek(f64),
    Play(bool),
    Volume { percent: u8, muted: bool },
}

pub struct Controller<B: Backend> {
    pub backend: B,
    pub assets: Assets,
    /// 強検証を始めた録画（重ねて始めない）。
    verifying: HashSet<PathBuf>,
    /// 保存を始めた録画（終わったら強検証へ）。
    exporting: HashSet<PathBuf>,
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

impl<B: Backend> Controller<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            assets: Assets::default(),
            verifying: HashSet::new(),
            exporting: HashSet::new(),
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
                Effect::Volume { percent, muted } => {
                    self.backend.set_preview_volume(percent, muted);
                    out.push(PlayerCmd::Volume { percent, muted });
                }
                Effect::Export {
                    path,
                    ranges,
                    from_suggestion,
                } => self.export(model, &path, &ranges, from_suggestion),
                Effect::EnterTidy => self.enter_tidy(model),
                Effect::DismissAttention { path, at } => {
                    let tb = self.time_base_for(&path);
                    self.backend
                        .dismiss_attention(&path, MediaTime::new(tb.from_seconds(at), tb));
                }
                Effect::Delete(paths) => {
                    for p in paths {
                        if let Err(err) = self.backend.delete_source(&p) {
                            model.toast(&err.to_string());
                        }
                    }
                }
            }
        }
        // 作用の処理中に Model が積んだもの（通知など）は次の apply で拾う。
        out
    }

    fn time_base_for(&self, path: &Path) -> TimeBase {
        self.assets
            .summary
            .as_ref()
            .filter(|s| s.identity.canonical_path == path.to_string_lossy())
            .map(|s| s.duration.time_base())
            .unwrap_or_else(|| TimeBase::new(1, 15360).expect("有効な time_base"))
    }

    fn open(&mut self, model: &mut Model, path: &Path) -> Vec<PlayerCmd> {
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
        self.backend.start_suggestion(path);
        // すぐ取れるもの（既にできている索引など）は取り込む。
        self.pull_media(model, path);
        vec![PlayerCmd::Load(path.to_path_buf())]
    }

    fn pull_media(&mut self, model: &mut Model, path: &Path) {
        if model.rec().is_some_and(|r| r.path == path)
            && let Some(index) = self.backend.index(path)
        {
            let tb = index.video().descriptor().time_base;
            model.boundaries = index
                .safe_boundary_pts()
                .iter()
                .map(|p| tb.to_seconds(*p))
                .collect();
        }
        let thumbs = self.backend.thumbnails(path);
        if !thumbs.is_empty() {
            self.assets.thumbs.insert(path.to_path_buf(), thumbs);
        }
        if let Some(w) = self.backend.waveform(path) {
            self.assets.waves.insert(path.to_path_buf(), w);
        }
        if let Some(s) = self.backend.suggestion(path) {
            self.assets.suggestions.insert(path.to_path_buf(), s);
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
            .filter(|s| s.identity.canonical_path == path.to_string_lossy())
            .map(|s| s.duration.ticks());
        let suggestion_id = self
            .assets
            .suggestions
            .get(path)
            .and_then(|s| s.ranges.first())
            .map(|r| r.suggestion_id);
        let clips = ranges
            .iter()
            .map(|r| {
                let mut c = CutRange::new_empty(tb);
                let s = tb.from_seconds(r.s);
                let e = match dur_ticks {
                    Some(d) if (r.e - dur).abs() < 1e-6 => d,
                    _ => tb.from_seconds(r.e),
                };
                c.requested_in_pts = Some(s);
                c.requested_out_pts = Some(e);
                c.start_pts = Some(s);
                c.end_pts = Some(e);
                if from_suggestion && suggestion_id.is_some() {
                    // 提案をそのまま最後まで確かめた（Model の保存ゲートを通った）。
                    c.origin = ClipOrigin::Suggested;
                    c.suggestion_id = suggestion_id;
                    c.review = ReviewState::Approved;
                }
                c
            })
            .collect();
        let settings = self.backend.settings();
        let output_dir = settings.last_output_dir.unwrap_or_else(|| {
            path.parent()
                .map(|p| p.join("Clips"))
                .unwrap_or_else(|| PathBuf::from("Clips"))
        });
        let req = ExportRequest {
            source: path.to_path_buf(),
            clips,
            output_dir,
            use_for_learning: ranges.len() == 1,
        };
        match self.backend.start_export(&req) {
            Ok(_) => {
                self.exporting.insert(path.to_path_buf());
            }
            Err(err) => {
                // 保存できなかった: これからに戻す。
                if let Some(r) = model.recs.iter_mut().find(|r| r.path == path) {
                    r.status = RecStatus::Todo;
                }
                model.toast(&err.to_string());
            }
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
                BackendEvent::ExportChanged { path } => {
                    refresh = true;
                    let state = self.backend.export_state(&path);
                    if !state.running && self.exporting.remove(&path) {
                        match state.result {
                            Some(r) if r.all_succeeded() => {
                                self.verifying.insert(path.clone());
                                self.backend.start_verification(&path);
                            }
                            Some(r) if r.cancelled => {}
                            _ => model.toast("保存できませんでした"),
                        }
                    }
                }
                BackendEvent::LearningChanged => {
                    self.assets.learning = Some(self.backend.learning());
                }
                BackendEvent::SettingsChanged | BackendEvent::JobChanged { .. } => {}
            }
        }
        if refresh {
            self.refresh_recs(model);
        }
        true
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
    use crate::model::{CHECK_MS, PREVIEW_DELAY_MS, PREVIEW_MS, Screen};

    fn setup() -> (Controller<FakeBackend>, Model) {
        let b = FakeBackend::instant();
        b.set_recordings_dir(PathBuf::from(r"D:\obs")).unwrap();
        let mut c = Controller::new(b);
        let mut m = Model::new();
        let cmds = c.init(&mut m);
        assert!(cmds.iter().any(|c| matches!(c, PlayerCmd::Load(_))));
        c.pump(&mut m);
        (c, m)
    }

    fn confirm(m: &mut Model) {
        let t = m.now_ms;
        m.tick(t + PREVIEW_DELAY_MS + 1.0, None);
        let t = m.now_ms;
        m.tick(t + PREVIEW_MS + 1.0, None);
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
        assert!(!m.boundaries.is_empty(), "索引の安全境界を取り込む");
        assert!((m.boundaries[1] - 1.0).abs() < 1e-9);
        assert_eq!(m.video_label.as_deref(), Some("2560×1440 240fps"));
        assert!(c.assets.thumbs.contains_key(&r.path));
        assert!(c.assets.waves.contains_key(&r.path));
        assert_eq!(m.progress(), (3, 7));
    }

    #[test]
    fn save_exports_suggested_clip_and_verifies() {
        let (mut c, mut m) = setup();
        let path = m.rec().unwrap().path.clone();
        confirm(&mut m);
        assert!(m.save_next());
        let fx = m.take_effects();
        c.apply(&mut m, fx);
        c.pump(&mut m);
        // 保存の完了 → 強検証 → 検証済み。
        c.pump(&mut m);
        let r = m.recs.iter().find(|r| r.path == path).unwrap();
        assert_eq!(r.status, RecStatus::Saved);
        assert!(r.verified);
        assert_eq!(r.ranges.len(), 1);
    }

    #[test]
    fn multi_range_export_is_excluded_from_learning() {
        let (mut c, mut m) = setup();
        m.seek(40.0);
        m.add_range();
        let t = m.now_ms;
        m.tick(t + CHECK_MS + 1.0, None);
        assert!(m.save_next());
        let fx = m.take_effects();
        // FakeBackend は use_for_learning を記録しないので、組み立てを直接確かめる。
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
        c.apply(&mut m, fx);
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
        c.apply(&mut m, fx);
        assert!(
            m.toast
                .as_ref()
                .unwrap()
                .text
                .starts_with("3 本を削除しました")
        );
        c.pump(&mut m);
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
        c.pick_folder(&mut m, PathBuf::from(r"D:\obs"));
        assert_eq!(m.screen, Screen::Review);
        assert_eq!(m.dir_label, r"D:\obs");
    }
}
