//! 画面の状態と更新（design/mock/index.html v3 の `st` / `RECS` と操作関数に相当）。
//!
//! GPUI にも Backend にも依存しない純粋な構造体。描画は `ui` が、Backend との受け渡しは
//! `controller` が行う。ここでは「何が起きるべきか」を [`Effect`] として積むだけにして、
//! 状態遷移（確認前は保存不可・範囲の重なり禁止・吸着・削除ゲートなど）を単体試験できるようにする。
//!
//! 時刻はすべて録画先頭からの秒（f64）。保存範囲の端は安全境界（キーフレーム）に吸着させる。
//! 境界の一覧は索引ができるまで空で、その間は 1 秒刻みで代用する（モックと同じ）。

use std::path::PathBuf;

// ---- 定数（モックの値） ----

/// 提案の確認再生の長さ（`autoPreview(3200)`）。
pub const PREVIEW_MS: f64 = 3200.0;
/// 端を変えたあとの確認再生（`boundaryCheck` = `autoPreview(1600)`）。
pub const CHECK_MS: f64 = 1600.0;
/// 録画を開いてから確認再生を始めるまで（`setTimeout(autoPreview, 400)`）。
pub const PREVIEW_DELAY_MS: f64 = 400.0;
/// 通知の表示時間。
pub const TOAST_MS: f64 = 2200.0;
/// 範囲の最短（秒）。
pub const MIN_LEN: f64 = 3.0;
/// 枠本体のドラッグを始めるしきい値（px）。
pub const DRAG_THRESHOLD_PX: f32 = 3.0;
/// 既定のフレームレート（←→ の 1 コマ）。録画の情報が来たら置き換える。
pub const DEFAULT_FPS: f64 = 240.0;
/// 吸着の許容差（秒）。ポインタ座標の丸めで 1 つ手前の境界へ落ちないように。
/// 240fps の 1 コマ（4.2ms）より十分小さい。
pub const SNAP_EPS: f64 = 1e-4;
/// 音量の既定（消音から戻すときの値）。
pub const DEFAULT_VOLUME: u8 = 40;

/// タイムラインの寸法（`.tl` の中の座標。px）。
pub mod tl {
    /// `.tl { height: 104px }`
    pub const HEIGHT: f32 = 104.0;
    /// 左右の余白（`.tl { margin: 0 12px }`）。端のつまみがはみ出す分。
    pub const MARGIN_X: f32 = 12.0;
    /// サムネイル帯（`ty = 16, th = 56`）。
    pub const STRIP_Y: f32 = 16.0;
    pub const STRIP_H: f32 = 56.0;
    /// 波形（`wy = ty + th + 8, wh = 24`）。
    pub const WAVE_Y: f32 = 80.0;
    pub const WAVE_H: f32 = 24.0;
    /// 波形の列（3px ごとに幅 2）。
    pub const WAVE_STEP: f32 = 3.0;
    /// 黄色の枠の上下の太さ・端のつまみの幅。
    pub const TRIM_BORDER: f32 = 3.0;
    pub const HANDLE_W: f32 = 12.0;
    /// 目盛りの間隔（秒）。
    pub const LABEL_EVERY: f64 = 30.0;
    /// ホバーのサムネイル（176×99 + 余白 4 + 時刻 20）。
    pub const TIP_W: f32 = 184.0;
    pub const TIP_H: f32 = 127.0;
}

// ---- データ ----

/// 残す範囲（秒）。`e` は排他。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub s: f64,
    pub e: f64,
}

impl Range {
    pub fn new(s: f64, e: f64) -> Self {
        Self { s, e }
    }
    pub fn len(&self) -> f64 {
        self.e - self.s
    }
    pub fn is_empty(&self) -> bool {
        self.e <= self.s
    }
    fn overlaps(&self, s: f64, e: f64) -> bool {
        s < self.e && e > self.s
    }
}

/// 録画の画面上の区分（mock の `state`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecStatus {
    /// これから（提案を確かめて保存する）。
    Todo,
    /// 録画中。開けない。
    Live,
    /// 保存を実行中（画面上は保存済みと同じく「次へ」へ進む）。
    Exporting,
    /// 保存済み。
    Saved,
    /// 元の録画を削除済み（一覧から消す）。
    Deleted,
}

impl RecStatus {
    pub fn is_saved(self) -> bool {
        matches!(self, RecStatus::Saved | RecStatus::Exporting)
    }
}

/// 枠の外の盛り上がり（片付け画面の確認ゲート）。
#[derive(Debug, Clone, PartialEq)]
pub struct Attention {
    pub at: f64,
    pub label: String,
    pub dismissed: bool,
}

/// 録画 1 本（mock の `RECS` の 1 件）。
#[derive(Debug, Clone, PartialEq)]
pub struct Rec {
    pub path: PathBuf,
    pub file_name: String,
    pub dur: f64,
    pub size: i64,
    pub status: RecStatus,
    /// 提案された範囲（基本 1 つ）。無ければ None（学習は fail-open）。
    pub sug: Option<Range>,
    /// 提案の理由（チップの文言）。
    pub conf: Option<String>,
    /// いまの範囲（時刻順）。保存済みは残した範囲。
    pub ranges: Vec<Range>,
    /// 選んでいる範囲。
    pub sel: usize,
    /// 保存後の強検証が済んだ。
    pub verified: bool,
    pub attention: Vec<Attention>,
    /// 合成の映像・サムネイルのシード。
    pub seed: u32,
}

impl Rec {
    pub fn keep_len(&self) -> f64 {
        self.ranges.iter().map(Range::len).sum()
    }
    pub fn keep_bytes(&self) -> f64 {
        if self.dur <= 0.0 {
            return 0.0;
        }
        self.keep_len() / self.dur * self.size as f64
    }
    pub fn freed_bytes(&self) -> f64 {
        self.size as f64 - self.keep_bytes()
    }
    pub fn is_multi(&self) -> bool {
        self.ranges.len() > 1
    }
    pub fn selected(&self) -> Option<Range> {
        self.ranges.get(self.sel).copied()
    }
    /// 「Replay 2026-11-07 15-19-02」（拡張子なし）。
    pub fn title(&self) -> String {
        match self.file_name.rsplit_once('.') {
            Some((stem, _)) => stem.to_string(),
            None => self.file_name.clone(),
        }
    }
    /// 一覧の名前「15:19:02」（ファイル名の最後の語の - を : に）。
    pub fn short_name(&self) -> String {
        let title = self.title();
        let last = title.rsplit(' ').next().unwrap_or(&title);
        last.replace('-', ":")
    }
    /// 枠の外の盛り上がりで、まだ確認していないもの。
    pub fn blocking_attention(&self) -> Option<&Attention> {
        self.attention.iter().find(|a| !a.dismissed)
    }
    fn sort_ranges(&mut self) {
        let sel = self.selected();
        self.ranges.sort_by(|a, b| a.s.total_cmp(&b.s));
        if let Some(sel) = sel {
            self.sel = self.ranges.iter().position(|r| *r == sel).unwrap_or(0);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// フォルダー未選択。
    Empty,
    /// 提案を確かめる（確認済み＝ready もここ。`preview` と `confirmed` で区別）。
    Review,
    /// 片付け（元の録画の削除）。
    Tidy,
}

/// 確認再生（`st.prev`）。範囲を順に見る。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preview {
    pub started_ms: f64,
    pub dur_ms: f64,
    pub p: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pop {
    Learn,
    Keys,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub text: String,
    pub shown_ms: f64,
    /// 同じ文言を続けて出しても出直しが分かるように通し番号を持つ。
    pub serial: u64,
}

/// プリセット（最後の N 秒 / 提案）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Preset {
    Last(u32),
    Suggestion,
}

/// タイムライン上の当たり。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Handle { left: bool },
    Body(usize),
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drag {
    /// 空きを押してシーク。
    Seek,
    /// 選んでいる範囲の端。`lo`/`hi` は隣の範囲（または録画の端）。
    Edge { left: bool, lo: f64, hi: f64 },
    /// 枠本体（長さを保って動かす）。
    Body {
        x0: f32,
        s0: f64,
        len: f64,
        lo: f64,
        hi: f64,
        moved: bool,
    },
}

/// キー操作（`keydown` の分岐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Space,
    Enter,
    I,
    O,
    Left { shift: bool },
    Right { shift: bool },
    N,
    Plus,
    Delete,
    Tab { shift: bool },
    M,
    Up,
    Down,
    Question,
    Escape,
}

/// 画面の外へ出す作用。`controller` が Backend・プレーヤーへ渡す。
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// 録画を開いた（Backend の open と索引・サムネイル・波形・提案の開始）。
    Open(PathBuf),
    /// 保存する。`from_suggestion` は提案をそのまま確認した（提案由来・承認済み）。
    Export {
        path: PathBuf,
        ranges: Vec<Range>,
        from_suggestion: bool,
    },
    /// プレビューの音量を設定へ保存し、プレーヤーへ渡す。
    Volume { percent: u8, muted: bool },
    /// プレーヤーの位置（利用者のシーク・確認再生の進み）。
    Seek(f64),
    /// プレーヤーの再生 / 停止。
    Play(bool),
    /// 片付け画面に入った（強検証・サムネイルを始める）。
    EnterTidy,
    /// 枠の外の盛り上がりを「不要」にした。
    DismissAttention { path: PathBuf, at: f64 },
    /// 元の録画を削除する（強検証済み・確認ゲートを通ったものだけ）。
    Delete(Vec<PathBuf>),
}

/// 画面全体の状態（mock の `st`）。
#[derive(Debug, Clone)]
pub struct Model {
    pub screen: Screen,
    pub recs: Vec<Rec>,
    pub cur: Option<usize>,
    /// 再生位置（秒）。
    pub t: f64,
    pub playing: bool,
    pub preview: Option<Preview>,
    /// 確認が済んだ範囲。いまの範囲と同じときだけ保存できる（範囲を変えたら確認し直し）。
    pub confirmed: Option<Vec<Range>>,
    /// 確認再生を始める予定の時刻（開いた直後の 400ms 待ち）。
    pub preview_at: Option<f64>,
    /// 手で調整した（チップ「手で調整」・提案ボタンの押下状態）。
    pub manual: bool,
    pub vol: u8,
    pub muted: bool,
    pub toast: Option<Toast>,
    pub pop: Option<Pop>,
    /// いまの録画の安全境界（秒、昇順）。空なら 1 秒刻みで代用。
    pub boundaries: Vec<f64>,
    pub drag: Option<Drag>,
    /// タイムライン上のポインタ（x px と時刻）。
    pub hover: Option<(f32, f64)>,
    /// 1 コマの長さ（秒）。
    pub frame: f64,
    /// 録画フォルダーの表示（「D:\obs」）。
    pub dir_label: String,
    /// ツールバーの補足（「2:59・2.29 GB・2560×1440 240fps」の解像度部分）。
    pub video_label: Option<String>,
    /// 最後の N 秒のプリセット（設定の keep_last_seconds を先頭に、30・60）。
    pub presets: Vec<u32>,
    /// 時計（ms）。`tick` で進める。
    pub now_ms: f64,
    /// 確認再生の長さを掛ける（スクリーンショット用に止めることもできる）。
    pub preview_frozen_at: Option<f64>,
    effects: Vec<Effect>,
    toast_serial: u64,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

// ---- 表示用の書式（mock の fmt / fmtMB） ----

/// `m:ss`（`ms` なら `m:ss.ss`）。
pub fn fmt_time(t: f64, ms: bool) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    let s = t - m * 60.0;
    if ms {
        // 0.005 の繰り上がりで 60.00 にならないよう、百分の一秒へ丸めてから分ける。
        let cs = (t * 100.0).round() as i64;
        let (m, cs) = (cs / 6000, cs % 6000);
        format!("{m}:{:02}.{:02}", cs / 100, cs % 100)
    } else {
        format!("{}:{:02}", m as i64, s.floor() as i64)
    }
}

/// `995 MB` 以上は GB（小数 2 桁）。1 MB = 10^6 bytes。
pub fn fmt_bytes(bytes: f64) -> String {
    let mb = bytes / 1e6;
    if mb >= 995.0 {
        format!("{:.2} GB", mb / 1000.0)
    } else {
        format!("{} MB", mb.round() as i64)
    }
}

/// 確認再生の段階（始まり 0–.3 / 中ほど .3–.8 / 終わり .8–1）。
pub const STEPS: [(f64, f64); 3] = [(0.0, 0.3), (0.3, 0.8), (0.8, 1.0)];

impl Model {
    pub fn new() -> Self {
        Self {
            screen: Screen::Empty,
            recs: Vec::new(),
            cur: None,
            t: 0.0,
            playing: false,
            preview: None,
            confirmed: None,
            preview_at: None,
            manual: false,
            vol: DEFAULT_VOLUME,
            muted: false,
            toast: None,
            pop: None,
            boundaries: Vec::new(),
            drag: None,
            hover: None,
            frame: 1.0 / DEFAULT_FPS,
            dir_label: String::new(),
            video_label: None,
            presets: vec![30, 60],
            now_ms: 0.0,
            preview_frozen_at: None,
            effects: Vec::new(),
            toast_serial: 0,
        }
    }

    /// 積まれた作用を取り出す。
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub fn peek_effects(&self) -> &[Effect] {
        &self.effects
    }

    fn emit(&mut self, e: Effect) {
        self.effects.push(e);
    }

    pub fn rec(&self) -> Option<&Rec> {
        self.cur.and_then(|i| self.recs.get(i))
    }

    fn rec_mut(&mut self) -> Option<&mut Rec> {
        self.cur.and_then(|i| self.recs.get_mut(i))
    }

    pub fn dur(&self) -> f64 {
        self.rec().map(|r| r.dur).unwrap_or(0.0)
    }

    // ---- 吸着 ----

    /// t 以下で最も近い安全境界（始まりの吸着。`snapIn`）。
    pub fn snap_in(&self, t: f64) -> f64 {
        let t = t.max(0.0);
        if self.boundaries.is_empty() {
            return (t + SNAP_EPS).floor().max(0.0);
        }
        let i = self.boundaries.partition_point(|b| *b <= t + SNAP_EPS);
        if i == 0 { 0.0 } else { self.boundaries[i - 1] }
    }

    /// t 以上で最も近い安全境界（終わりの吸着。`snapOut`）。録画の末尾も境界とみなす。
    pub fn snap_out(&self, t: f64) -> f64 {
        let d = self.dur();
        if t >= d {
            return d;
        }
        if self.boundaries.is_empty() {
            return (t - SNAP_EPS).ceil().min(d);
        }
        let i = self.boundaries.partition_point(|b| *b < t - SNAP_EPS);
        self.boundaries.get(i).copied().unwrap_or(d).min(d)
    }

    // ---- 一覧 ----

    /// 「これから」（未処理 + 録画中）。
    pub fn todo_indices(&self) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.recs.len())
            .filter(|&i| self.recs[i].status == RecStatus::Todo)
            .collect();
        v.extend((0..self.recs.len()).filter(|&i| self.recs[i].status == RecStatus::Live));
        v
    }

    /// 「保存済み」。
    pub fn saved_indices(&self) -> Vec<usize> {
        (0..self.recs.len())
            .filter(|&i| self.recs[i].status.is_saved())
            .collect()
    }

    /// 進み具合（済み / 全体。録画中と削除済みは数えない）。
    pub fn progress(&self) -> (usize, usize) {
        let done = self.saved_indices().len();
        let total = self
            .recs
            .iter()
            .filter(|r| !matches!(r.status, RecStatus::Live | RecStatus::Deleted))
            .count();
        (done, total)
    }

    /// 保存を確かめた本数と、削除で空く容量（サイドバーの片付け欄）。
    pub fn verified_summary(&self) -> (usize, f64) {
        let v: Vec<&Rec> = self
            .recs
            .iter()
            .filter(|r| r.status == RecStatus::Saved && r.verified)
            .collect();
        (v.len(), v.iter().map(|r| r.freed_bytes()).sum())
    }

    // ---- 録画の一覧を受け取る ----

    /// Backend から来た一覧で置き換える。開いている録画の編集中の範囲は保つ。
    pub fn set_recs(&mut self, mut recs: Vec<Rec>) {
        let cur_path = self.rec().map(|r| r.path.clone());
        for new in recs.iter_mut() {
            if let Some(old) = self.recs.iter().find(|o| o.path == new.path) {
                // 画面で先に進めた状態（保存した直後など）を Backend の古い状態で戻さない。
                if old.status.is_saved() && new.status == RecStatus::Todo {
                    new.status = old.status;
                }
                // 編集中の範囲は画面側が正。
                if new.status == RecStatus::Todo && !old.ranges.is_empty() {
                    new.ranges = old.ranges.clone();
                    new.sel = old.sel.min(new.ranges.len().saturating_sub(1));
                }
                if new.status.is_saved() && new.ranges.is_empty() {
                    new.ranges = old.ranges.clone();
                    new.sel = old.sel.min(new.ranges.len().saturating_sub(1));
                }
                // 「不要」にした盛り上がりは保つ（Backend が知るまでの間）。
                for a in new.attention.iter_mut() {
                    if old
                        .attention
                        .iter()
                        .any(|o| o.dismissed && (o.at - a.at).abs() < 1e-6)
                    {
                        a.dismissed = true;
                    }
                }
            }
        }
        self.recs = recs;
        self.cur = cur_path.and_then(|p| self.recs.iter().position(|r| r.path == p));
    }

    // ---- 画面の切り替え ----

    /// 最初の画面: これからの先頭を開く（無ければ保存済みの先頭、どちらも無ければ片付け）。
    pub fn start(&mut self) {
        if self.recs.is_empty() && self.dir_label.is_empty() {
            self.screen = Screen::Empty;
            return;
        }
        let first = self
            .recs
            .iter()
            .position(|r| r.status == RecStatus::Todo)
            .or_else(|| self.recs.iter().position(|r| r.status.is_saved()));
        match first {
            Some(i) => self.open(i),
            None => {
                self.screen = Screen::Review;
                self.cur = None;
            }
        }
    }

    /// 録画を開く（`setScreen('review' | 'ready')`）。
    pub fn open(&mut self, i: usize) {
        let Some(r) = self.recs.get(i) else { return };
        if r.status == RecStatus::Live {
            self.toast("録画が終わってから開けます");
            return;
        }
        if r.status == RecStatus::Deleted {
            return;
        }
        self.cur = Some(i);
        self.screen = Screen::Review;
        self.playing = false;
        self.preview = None;
        self.preview_at = None;
        self.manual = false;
        self.drag = None;
        self.hover = None;
        self.boundaries.clear();
        self.video_label = None;
        let saved = r.status.is_saved();
        let path = r.path.clone();
        {
            let r = self.recs.get_mut(i).expect("index");
            if !saved {
                r.ranges = vec![r.sug.unwrap_or(Range::new((r.dur - 30.0).max(0.0), r.dur))];
                r.sel = 0;
            } else if r.ranges.is_empty() {
                r.ranges = vec![Range::new(0.0, r.dur)];
            }
            r.sel = r.sel.min(r.ranges.len() - 1);
        }
        let r = &self.recs[i];
        self.t = r.ranges[r.sel].s;
        if saved {
            // 保存済み: 確認済みとして開く（範囲は「もう一度保存し直す」まで動かさない）。
            self.confirmed = Some(r.ranges.clone());
        } else {
            self.confirmed = None;
            self.preview_at = Some(self.now_ms + PREVIEW_DELAY_MS);
        }
        self.emit(Effect::Play(false));
        self.emit(Effect::Open(path));
        self.emit(Effect::Seek(self.t));
    }

    /// 次の「これから」へ（`goNext`）。無ければ片付けへ。
    pub fn go_next(&mut self) {
        let next = (0..self.recs.len())
            .find(|&i| Some(i) != self.cur && self.recs[i].status == RecStatus::Todo);
        match next {
            Some(i) => self.open(i),
            None => {
                self.enter_tidy();
                self.toast("すべてのリプレイを確かめました");
            }
        }
    }

    pub fn enter_tidy(&mut self) {
        self.screen = Screen::Tidy;
        self.playing = false;
        self.preview = None;
        self.preview_at = None;
        self.drag = None;
        self.hover = None;
        self.emit(Effect::Play(false));
        self.emit(Effect::EnterTidy);
    }

    /// 片付けの「あとで」: これからの先頭へ（無ければ保存済みの先頭）。
    pub fn leave_tidy(&mut self) {
        self.start();
    }

    // ---- 確認再生 ----

    /// 確認が済んでいる（いまの範囲が確認した範囲と同じ）。
    pub fn is_confirmed(&self) -> bool {
        match (self.rec(), &self.confirmed) {
            (Some(r), Some(c)) => *c == r.ranges,
            _ => false,
        }
    }

    /// 保存できる: これから・確認済み・範囲がある。
    pub fn can_save(&self) -> bool {
        self.rec().is_some_and(|r| {
            r.status == RecStatus::Todo
                && !r.ranges.is_empty()
                && r.ranges.iter().all(|x| !x.is_empty())
        }) && self.is_confirmed()
    }

    fn start_preview(&mut self, dur_ms: f64) {
        if self.screen != Screen::Review || self.rec().is_none() {
            return;
        }
        self.playing = false;
        self.preview_at = None;
        self.preview = Some(Preview {
            started_ms: self.now_ms,
            dur_ms,
            p: 0.0,
        });
        self.emit(Effect::Play(false));
        self.apply_preview_position();
    }

    /// 端を変えたあとの確認（`boundaryCheck`）。
    fn check(&mut self) {
        self.confirmed = None;
        self.start_preview(CHECK_MS);
    }

    /// 確認再生を最後まで済ませた状態にする（スクリーンショットの場面づくり用）。
    pub fn finish_preview_now(&mut self) {
        self.preview = None;
        self.preview_at = None;
        self.confirmed = self.rec().map(|r| r.ranges.clone());
    }

    /// 進行中の確認再生を止める（済んだ確認は消さない）。
    fn stop_preview(&mut self) {
        self.preview = None;
        self.preview_at = None;
    }

    /// 確認再生の進み p を、範囲を順につないだ位置に写す。
    fn preview_time(&self, p: f64) -> Option<f64> {
        let r = self.rec()?;
        let total = r.keep_len();
        if total <= 0.0 {
            return None;
        }
        let mut left = (p.clamp(0.0, 1.0) * total).min(total);
        for x in &r.ranges {
            if left <= x.len() {
                return Some(x.s + left);
            }
            left -= x.len();
        }
        r.ranges.last().map(|x| x.e)
    }

    fn apply_preview_position(&mut self) {
        if let Some(p) = self.preview.map(|p| p.p)
            && let Some(t) = self.preview_time(p)
        {
            self.t = t;
            self.emit(Effect::Seek(t));
        }
    }

    /// 時計を進める。確認再生・通常再生（プレーヤーが無いとき）・通知の期限を扱う。
    /// `player_t` はプレーヤーが報告した再生位置（あれば通常再生はそれに従う）。
    pub fn tick(&mut self, now_ms: f64, player_t: Option<f64>) {
        let dt = (now_ms - self.now_ms).max(0.0);
        self.now_ms = now_ms;
        if let Some(at) = self.preview_at
            && now_ms >= at
        {
            self.start_preview(PREVIEW_MS);
        }
        if let Some(mut pv) = self.preview {
            pv.p = match self.preview_frozen_at {
                Some(p) => p,
                None => ((now_ms - pv.started_ms) / pv.dur_ms).clamp(0.0, 1.0),
            };
            self.preview = Some(pv);
            self.apply_preview_position();
            if pv.p >= 1.0 {
                self.preview = None;
                self.confirmed = self.rec().map(|r| r.ranges.clone());
            }
        } else if self.playing {
            let d = self.dur();
            self.t = match player_t {
                Some(t) => t,
                None => self.t + dt / 1000.0,
            };
            if self.t >= d {
                self.t = d;
                self.playing = false;
                self.emit(Effect::Play(false));
            }
        }
        if let Some(t) = &self.toast
            && now_ms - t.shown_ms >= TOAST_MS
        {
            self.toast = None;
        }
    }

    /// 時計で動いているものがある（GPUI はこの間だけ毎フレーム描く）。
    pub fn is_animating(&self) -> bool {
        self.preview.is_some() || self.preview_at.is_some() || self.playing
    }

    /// 確認の進み（3 段）。保存済みは表示しない。
    pub fn steps(&self) -> [f64; 3] {
        let p = match (self.preview, self.is_confirmed()) {
            (Some(pv), _) => pv.p,
            (None, true) => 1.0,
            _ => 0.0,
        };
        STEPS.map(|(a, b)| ((p - a) / (b - a)).clamp(0.0, 1.0))
    }

    /// 中央の文言（`statusTxt`）。
    pub fn status_text(&self) -> &'static str {
        let Some(r) = self.rec() else { return "" };
        if r.status.is_saved() {
            return "保存済み";
        }
        match self.preview {
            Some(pv) if pv.p < 0.3 => "始まりを再生中",
            Some(pv) if pv.p < 0.8 => "中ほどを早送り中",
            Some(_) => "終わりを再生中",
            None if self.is_confirmed() => "確かめました",
            None => "再生して確かめます",
        }
    }

    // ---- 再生 ----

    /// 再生 / 停止。確認が済んでいない間は、再生＝確認再生のやり直し。
    pub fn toggle_play(&mut self) {
        let Some(r) = self.rec() else { return };
        if self.preview.is_some() {
            self.stop_preview();
            self.playing = false;
            self.emit(Effect::Play(false));
            return;
        }
        if r.status == RecStatus::Todo && !self.is_confirmed() {
            self.start_preview(PREVIEW_MS);
            return;
        }
        self.playing = !self.playing;
        if self.playing && self.t >= self.dur() - 1e-6 {
            self.t = 0.0;
            self.emit(Effect::Seek(0.0));
        }
        self.emit(Effect::Play(self.playing));
    }

    pub fn seek(&mut self, t: f64) {
        self.stop_preview();
        self.t = t.clamp(0.0, self.dur());
        self.emit(Effect::Seek(self.t));
    }

    /// ←→（1 コマ / Shift で 1 秒）。
    pub fn step(&mut self, dir: f64, big: bool) {
        if self.playing {
            self.playing = false;
            self.emit(Effect::Play(false));
        }
        let d = if big { 1.0 } else { self.frame };
        self.seek(self.t + dir * d);
    }

    // ---- 範囲の編集 ----

    fn editable(&self) -> bool {
        self.screen == Screen::Review && self.rec().is_some_and(|r| r.status == RecStatus::Todo)
    }

    /// プリセット（最後の N 秒 / 提案）。
    pub fn preset(&mut self, p: Preset) {
        if !self.editable() || self.rec().is_some_and(Rec::is_multi) {
            return;
        }
        self.stop_preview();
        let snapped = match p {
            Preset::Suggestion => None,
            Preset::Last(v) => Some(self.snap_in(self.dur() - v as f64)),
        };
        let r = self.rec_mut().expect("editable");
        match (p, snapped) {
            (Preset::Suggestion, _) => {
                let sug = r.sug.unwrap_or(Range::new((r.dur - 30.0).max(0.0), r.dur));
                r.ranges = vec![sug];
                r.sel = 0;
                self.manual = false;
            }
            (Preset::Last(_), Some(s)) => {
                r.ranges = vec![Range::new(s, r.dur)];
                r.sel = 0;
                self.manual = true;
            }
            _ => {}
        }
        self.t = self
            .rec()
            .and_then(Rec::selected)
            .map(|x| x.s)
            .unwrap_or(0.0);
        self.emit(Effect::Seek(self.t));
        self.check();
    }

    /// プリセットが押された状態か（`presetOn`）。
    pub fn preset_on(&self, p: Preset) -> bool {
        let Some(r) = self.rec() else { return false };
        let Some(x) = r.selected() else { return false };
        let tail = (x.e - r.dur).abs() < 0.01;
        match p {
            Preset::Last(v) => (x.len() - v as f64).abs() < 1.5 && tail,
            Preset::Suggestion => {
                !self.manual && r.sug.is_some_and(|s| (x.s - s.s).abs() < 0.01) && tail
            }
        }
    }

    /// 再生位置のまわりに範囲を足す（`addRange`）。重なるなら近くの空きに置く。
    pub fn add_range(&mut self) {
        if !self.editable() {
            return;
        }
        let t = self.t;
        let mut s0 = self.snap_in(t - 7.0);
        let mut e0 = self.snap_out(t + 8.0);
        let r = self.rec().expect("editable");
        if r.ranges.iter().any(|x| x.overlaps(s0, e0)) || e0 - s0 < MIN_LEN {
            let mut gaps = Vec::new();
            let mut cx = 0.0f64;
            let mut sorted = r.ranges.clone();
            sorted.sort_by(|a, b| a.s.total_cmp(&b.s));
            for x in &sorted {
                if x.s - cx >= 6.0 {
                    gaps.push((cx, x.s));
                }
                cx = cx.max(x.e);
            }
            if r.dur - cx >= 6.0 {
                gaps.push((cx, r.dur));
            }
            let Some(&(g0, g1)) = gaps.iter().min_by(|a, b| {
                let da = ((a.0 + a.1) / 2.0 - t).abs();
                let db = ((b.0 + b.1) / 2.0 - t).abs();
                da.total_cmp(&db)
            }) else {
                self.toast("足せる空きがありません");
                return;
            };
            let mid = (g0 + g1) / 2.0;
            let half = (7.5f64).min((g1 - g0) / 2.0 - 0.5);
            s0 = self.snap_out(mid - half).max(g0);
            e0 = self.snap_in(mid + half).min(g1);
            if e0 - s0 < MIN_LEN {
                // 境界が粗くて縮みすぎたら、空き全体を使う。
                s0 = g0;
                e0 = g1;
            }
        }
        self.stop_preview();
        let nr = Range::new(s0, e0);
        let r = self.rec_mut().expect("editable");
        r.ranges.push(nr);
        r.sel = r.ranges.len() - 1;
        r.sort_ranges();
        self.manual = true;
        self.t = s0;
        self.emit(Effect::Seek(s0));
        self.toast("範囲を足しました・2 か所以上ある録画は学習に使いません");
        self.check();
    }

    /// 選んでいる範囲を外す（`removeRange`）。最後の 1 つは外せない。
    pub fn remove_range(&mut self) {
        if !self.editable() || !self.rec().is_some_and(Rec::is_multi) {
            return;
        }
        self.stop_preview();
        let r = self.rec_mut().expect("editable");
        r.ranges.remove(r.sel);
        r.sel = r.sel.min(r.ranges.len() - 1);
        let multi = r.is_multi();
        self.t = self
            .rec()
            .and_then(Rec::selected)
            .map(|x| x.s)
            .unwrap_or(0.0);
        self.emit(Effect::Seek(self.t));
        self.toast(if multi {
            "範囲を外しました"
        } else {
            "範囲を外しました・1 か所なので学習に使います"
        });
        self.check();
    }

    /// Tab / Shift+Tab で範囲を切り替える。
    pub fn cycle_range(&mut self, back: bool) {
        let Some(r) = self.rec_mut() else { return };
        if !r.is_multi() {
            return;
        }
        let n = r.ranges.len();
        r.sel = (r.sel + if back { n - 1 } else { 1 }) % n;
        let s = r.ranges[r.sel].s;
        self.select_time(s);
    }

    fn select_time(&mut self, s: f64) {
        self.t = s;
        self.emit(Effect::Seek(s));
    }

    /// 選んでいる範囲の前後にある、ほかの範囲の端（端・本体のドラッグの止まり位置）。
    fn neighbors(&self) -> (f64, f64) {
        let Some(r) = self.rec() else {
            return (0.0, 0.0);
        };
        let Some(x) = r.selected() else {
            return (0.0, r.dur);
        };
        let mut lo = 0.0f64;
        let mut hi = r.dur;
        for (j, o) in r.ranges.iter().enumerate() {
            if j == r.sel {
                continue;
            }
            if o.e <= x.s + 1e-6 {
                lo = lo.max(o.e);
            }
            if o.s >= x.e - 1e-6 {
                hi = hi.min(o.s);
            }
        }
        (lo, hi)
    }

    /// 始まりを動かす（端のドラッグ・I）。境界へ吸着し、最短 3 秒・隣の範囲で止まる。
    fn set_start(&mut self, t: f64, lo: f64) {
        let Some(x) = self.rec().and_then(Rec::selected) else {
            return;
        };
        let mut s = self.snap_in(t.min(x.e - MIN_LEN));
        if s < lo {
            s = self.snap_out(lo).min(x.e - MIN_LEN).max(lo);
        }
        let s = s.max(0.0);
        let r = self.rec_mut().expect("rec");
        r.ranges[r.sel].s = s;
        self.t = s;
    }

    /// 終わりを動かす（端のドラッグ・O）。
    fn set_end(&mut self, t: f64, hi: f64) {
        let Some(x) = self.rec().and_then(Rec::selected) else {
            return;
        };
        let mut e = self.snap_out(t.max(x.s + MIN_LEN));
        if e > hi {
            e = self.snap_in(hi).max(x.s + MIN_LEN).min(hi);
        }
        let e = e.min(self.dur());
        let r = self.rec_mut().expect("rec");
        r.ranges[r.sel].e = e;
        self.t = e;
    }

    /// I: 始まりを再生位置に。
    pub fn mark_in(&mut self) {
        if !self.editable() {
            return;
        }
        self.stop_preview();
        let (lo, _) = self.neighbors();
        self.set_start(self.t, lo);
        self.manual = true;
        self.emit(Effect::Seek(self.t));
        self.check();
    }

    /// O: 終わりを再生位置に。
    pub fn mark_out(&mut self) {
        if !self.editable() {
            return;
        }
        self.stop_preview();
        let (_, hi) = self.neighbors();
        self.set_end(self.t, hi);
        self.manual = true;
        self.emit(Effect::Seek(self.t));
        self.check();
    }

    // ---- タイムラインのポインタ ----

    /// x（`.tl` の左端からの px）→ 時刻。
    pub fn time_at(&self, x: f32, width: f32) -> f64 {
        let d = self.dur();
        if width <= 0.0 {
            return 0.0;
        }
        ((x / width) as f64 * d).clamp(0.0, d)
    }

    /// 時刻 → x。
    pub fn x_of(&self, t: f64, width: f32) -> f32 {
        let d = self.dur();
        if d <= 0.0 {
            return 0.0;
        }
        (t / d) as f32 * width
    }

    /// 当たり判定（選んでいる範囲の端 → 枠本体 → 空き）。
    pub fn hit_test(&self, x: f32, y: f32, width: f32) -> Hit {
        let Some(r) = self.rec() else {
            return Hit::Empty;
        };
        if !(tl::STRIP_Y..=tl::STRIP_Y + tl::STRIP_H).contains(&y) {
            return Hit::Empty;
        }
        if r.status == RecStatus::Todo
            && let Some(x0) = r.selected()
        {
            let (xs, xe) = (self.x_of(x0.s, width), self.x_of(x0.e, width));
            if (xs - tl::HANDLE_W..xs).contains(&x) {
                return Hit::Handle { left: true };
            }
            if (xe..=xe + tl::HANDLE_W).contains(&x) {
                return Hit::Handle { left: false };
            }
        }
        // 選んでいる範囲を優先（細い範囲が重なって見えるとき）。
        let order = std::iter::once(r.sel).chain((0..r.ranges.len()).filter(|&j| j != r.sel));
        for j in order {
            let Some(x0) = r.ranges.get(j) else { continue };
            if (self.x_of(x0.s, width)..=self.x_of(x0.e, width)).contains(&x) {
                return Hit::Body(j);
            }
        }
        Hit::Empty
    }

    /// タイムラインで押した。
    pub fn pointer_down(&mut self, x: f32, y: f32, width: f32) {
        if self.screen != Screen::Review || self.rec().is_none() {
            return;
        }
        self.pop = None;
        match self.hit_test(x, y, width) {
            Hit::Handle { left } => {
                self.stop_preview();
                if self.playing {
                    self.playing = false;
                    self.emit(Effect::Play(false));
                }
                let (lo, hi) = self.neighbors();
                self.drag = Some(Drag::Edge { left, lo, hi });
            }
            Hit::Body(i) => {
                let was_sel = self.rec().is_some_and(|r| r.sel == i);
                let saved = self.rec().is_some_and(|r| r.status.is_saved());
                if let Some(r) = self.rec_mut() {
                    r.sel = i;
                }
                let s = self
                    .rec()
                    .and_then(Rec::selected)
                    .map(|x| x.s)
                    .unwrap_or(0.0);
                if saved {
                    // 保存済みは「もう一度保存し直す」まで動かさない。選ぶだけ。
                    self.select_time(s);
                    return;
                }
                if !was_sel {
                    self.select_time(s);
                }
                let (lo, hi) = self.neighbors();
                let len = self
                    .rec()
                    .and_then(Rec::selected)
                    .map(|x| x.len())
                    .unwrap_or(0.0);
                self.drag = Some(Drag::Body {
                    x0: x,
                    s0: s,
                    len,
                    lo,
                    hi,
                    moved: false,
                });
            }
            Hit::Empty => {
                self.drag = Some(Drag::Seek);
                let t = self.time_at(x, width);
                self.seek(t);
            }
        }
    }

    /// ドラッグ中の移動（ウィンドウ全体で追う）。
    pub fn pointer_move(&mut self, x: f32, width: f32) {
        let Some(drag) = self.drag else { return };
        match drag {
            Drag::Seek => {
                let t = self.time_at(x, width);
                self.seek(t);
            }
            Drag::Edge { left, lo, hi } => {
                let t = self.time_at(x, width);
                if left {
                    self.set_start(t, lo);
                } else {
                    self.set_end(t, hi);
                }
                self.emit(Effect::Seek(self.t));
            }
            Drag::Body {
                x0,
                s0,
                len,
                lo,
                hi,
                moved,
            } => {
                if !moved && (x - x0).abs() < DRAG_THRESHOLD_PX {
                    return;
                }
                if !moved {
                    self.stop_preview();
                    self.drag = Some(Drag::Body {
                        x0,
                        s0,
                        len,
                        lo,
                        hi,
                        moved: true,
                    });
                }
                let d = self.dur();
                let dt = if width > 0.0 {
                    ((x - x0) / width) as f64 * d
                } else {
                    0.0
                };
                let mut ns = self.snap_in(s0 + dt);
                ns = ns.min(hi - len).max(lo);
                if ns > lo && self.snap_in(ns) != ns {
                    ns = self.snap_in(ns).max(lo);
                }
                let ne = self.snap_out(ns + len).min(hi).min(d);
                if ne - ns >= MIN_LEN
                    && let Some(r) = self.rec_mut()
                {
                    let sel = r.sel;
                    r.ranges[sel] = Range::new(ns, ne);
                    self.t = ns;
                    self.emit(Effect::Seek(ns));
                }
            }
        }
    }

    /// 離した。端・本体を動かしたなら「手で調整」にして確認し直す。
    pub fn pointer_up(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Seek => {}
            Drag::Edge { .. } => {
                self.manual = true;
                self.check();
            }
            Drag::Body { moved, .. } => {
                if moved {
                    self.manual = true;
                    self.check();
                }
            }
        }
    }

    pub fn set_hover(&mut self, x: Option<f32>, width: f32) {
        self.hover = x.map(|x| (x, self.time_at(x, width)));
    }

    // ---- 保存 ----

    /// 保存して次へ（`saveNext`）。確認が済んでいなければ何もしない（不変条件 I2）。
    pub fn save_next(&mut self) -> bool {
        if !self.can_save() {
            if self.rec().is_some_and(|r| r.status == RecStatus::Todo) {
                self.toast("確かめ終わると保存できます");
            }
            return false;
        }
        let from_suggestion = !self.manual
            && self.rec().is_some_and(|r| {
                r.ranges.len() == 1
                    && r.sug.is_some_and(|s| {
                        (s.s - r.ranges[0].s).abs() < 1e-6 && (s.e - r.ranges[0].e).abs() < 1e-6
                    })
            });
        let r = self.rec_mut().expect("can_save");
        r.status = RecStatus::Exporting;
        r.verified = false;
        let (path, ranges) = (r.path.clone(), r.ranges.clone());
        let n = ranges.len();
        let msg = if n > 1 {
            format!("{n} か所を保存しました・学習には使いません")
        } else {
            format!("保存しました・{}", fmt_bytes(r.keep_bytes()))
        };
        self.emit(Effect::Export {
            path,
            ranges,
            from_suggestion,
        });
        self.toast(&msg);
        self.go_next();
        true
    }

    /// スキップ（保存せずに次へ）。
    pub fn skip(&mut self) {
        self.toast("スキップしました");
        self.go_next();
    }

    /// 保存済みを「もう一度保存し直す」: これからに戻し、範囲を動かせるようにして確認し直す。
    pub fn reopen(&mut self) {
        let Some(i) = self.cur else { return };
        if !self.recs[i].status.is_saved() {
            return;
        }
        self.recs[i].status = RecStatus::Todo;
        self.recs[i].verified = false;
        self.confirmed = None;
        self.manual = true;
        self.preview_at = Some(self.now_ms + PREVIEW_DELAY_MS);
    }

    // ---- 片付け ----

    /// 片付けの対象（保存済み）。
    pub fn tidy_rows(&self) -> Vec<usize> {
        (0..self.recs.len())
            .filter(|&i| self.recs[i].status == RecStatus::Saved)
            .collect()
    }

    /// 削除できるもの: 強検証済み（確認中は除く）。
    pub fn tidy_ready(&self) -> Vec<usize> {
        self.tidy_rows()
            .into_iter()
            .filter(|&i| self.recs[i].verified)
            .collect()
    }

    /// 枠の外の盛り上がりが未確認のものがある（削除のゲート）。
    pub fn tidy_blocked(&self) -> usize {
        self.tidy_rows()
            .into_iter()
            .filter(|&i| self.recs[i].blocking_attention().is_some())
            .count()
    }

    /// 削除ボタンが押せる（強検証済みが 1 本以上・未確認の盛り上がりが無い）。
    pub fn can_delete(&self) -> bool {
        self.screen == Screen::Tidy && self.tidy_blocked() == 0 && !self.tidy_ready().is_empty()
    }

    /// 「見る」: その録画を開いて盛り上がりの位置へ。
    pub fn tidy_look(&mut self, i: usize) {
        let Some(at) = self
            .recs
            .get(i)
            .and_then(|r| r.blocking_attention())
            .map(|a| a.at)
        else {
            return;
        };
        self.open(i);
        self.t = at;
        self.emit(Effect::Seek(at));
        self.toast("枠の外の場面です・残すなら端を広げます");
    }

    /// 「不要」。
    pub fn tidy_dismiss(&mut self, i: usize) {
        let Some(r) = self.recs.get_mut(i) else {
            return;
        };
        let Some(a) = r.attention.iter_mut().find(|a| !a.dismissed) else {
            return;
        };
        a.dismissed = true;
        let (path, at) = (r.path.clone(), a.at);
        self.emit(Effect::DismissAttention { path, at });
    }

    /// 「N 本を削除」。ゲートを通らなければ何もしない（fail-closed）。
    pub fn tidy_delete(&mut self) -> bool {
        if !self.can_delete() {
            return false;
        }
        let ready = self.tidy_ready();
        let freed: f64 = ready.iter().map(|&i| self.recs[i].freed_bytes()).sum();
        let paths = ready.iter().map(|&i| self.recs[i].path.clone()).collect();
        self.emit(Effect::Delete(paths));
        self.toast(&format!(
            "{} 本を削除しました・{} 空きました",
            ready.len(),
            fmt_bytes(freed)
        ));
        true
    }

    // ---- 音量 ----

    pub fn set_volume(&mut self, v: f64, muted: bool) {
        self.vol = v.round().clamp(0.0, 100.0) as u8;
        self.muted = muted;
        self.emit(Effect::Volume {
            percent: self.vol,
            muted,
        });
    }

    pub fn toggle_mute(&mut self) {
        let v = if self.vol == 0 {
            DEFAULT_VOLUME
        } else {
            self.vol
        };
        self.set_volume(v as f64, !self.muted);
    }

    pub fn nudge_volume(&mut self, d: f64) {
        self.set_volume(self.vol as f64 + d, false);
    }

    // ---- 浮く部品 ----

    pub fn toast(&mut self, text: &str) {
        self.toast_serial += 1;
        self.toast = Some(Toast {
            text: text.to_string(),
            shown_ms: self.now_ms,
            serial: self.toast_serial,
        });
    }

    pub fn toggle_pop(&mut self, p: Pop) {
        self.pop = if self.pop == Some(p) { None } else { Some(p) };
    }

    // ---- キー ----

    /// `keydown` の分岐。録画を開いているときだけ効く（? と Esc は常に）。
    pub fn key(&mut self, k: Key) {
        match k {
            Key::Question => {
                self.toggle_pop(Pop::Keys);
                return;
            }
            Key::Escape => {
                self.pop = None;
                return;
            }
            _ => {}
        }
        if self.screen != Screen::Review || self.rec().is_none() {
            return;
        }
        let saved = self.rec().is_some_and(|r| r.status.is_saved());
        match k {
            Key::Space => self.toggle_play(),
            Key::Enter => {
                if saved {
                    self.go_next();
                } else {
                    self.save_next();
                }
            }
            Key::I => self.mark_in(),
            Key::O => self.mark_out(),
            Key::Left { shift } => self.step(-1.0, shift),
            Key::Right { shift } => self.step(1.0, shift),
            Key::N => self.skip(),
            Key::Plus => self.add_range(),
            Key::Delete => self.remove_range(),
            Key::Tab { shift } => self.cycle_range(shift),
            Key::M => {
                self.toggle_mute();
                let msg = if self.muted {
                    "消音しました".to_string()
                } else {
                    format!("音量 {}%", self.vol)
                };
                self.toast(&msg);
            }
            Key::Up => self.nudge_volume(10.0),
            Key::Down => self.nudge_volume(-10.0),
            Key::Question | Key::Escape => {}
        }
    }

    // ---- 判定行の文言 ----

    /// 判定行（`verdict`）。
    pub fn verdict(&self) -> Option<Verdict> {
        let r = self.rec()?;
        let x = r.selected()?;
        let multi = r.is_multi();
        let tail = (x.e - r.dur).abs() < 0.01;
        let headline = if multi {
            Headline::Multi {
                count: r.ranges.len(),
                total_s: r.keep_len().round() as i64,
            }
        } else if tail {
            Headline::Tail {
                secs: x.len().round() as i64,
            }
        } else {
            Headline::Plain {
                secs: x.len().round() as i64,
            }
        };
        let span = format!(
            "{}{} – {}",
            if multi {
                format!("範囲 {}：", r.sel + 1)
            } else {
                String::new()
            },
            fmt_time(x.s, false),
            fmt_time(x.e, false)
        );
        let chip = if multi {
            Some(Chip::Warn("複数の範囲・学習には使いません".into()))
        } else if self.manual {
            Some(Chip::Plain("手で調整".into()))
        } else {
            r.conf.clone().map(Chip::Ok)
        };
        Some(Verdict {
            headline,
            span,
            keep: fmt_bytes(r.keep_bytes()),
            freed: format!("{} 減る", fmt_bytes(r.freed_bytes())),
            chip,
        })
    }
}

/// 判定行の大きな文。
#[derive(Debug, Clone, PartialEq)]
pub enum Headline {
    /// 「最後の **N 秒**を残す」
    Tail { secs: i64 },
    /// 「**N 秒**を残す」
    Plain { secs: i64 },
    /// 「**N か所**・計 M 秒を残す」
    Multi { count: usize, total_s: i64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Chip {
    /// 緑の点つき（提案の理由）。
    Ok(String),
    /// 灰の点つき（複数の範囲）。
    Warn(String),
    /// 点なし（手で調整）。
    Plain(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub headline: Headline,
    pub span: String,
    pub keep: String,
    pub freed: String,
    pub chip: Option<Chip>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// mock の RECS と同じ並び（保存済み 3・これから 4・録画中 1）。
    pub fn sample() -> Model {
        let mk = |name: &str, dur: f64, sug: Option<f64>, size: i64, seed: u32, status| Rec {
            path: PathBuf::from(format!(r"D:\obs\Replay 2026-11-07 {name}.mp4")),
            file_name: format!("Replay 2026-11-07 {name}.mp4"),
            dur,
            size,
            status,
            sug: sug.map(|s| Range::new(s, dur)),
            conf: sug.map(|_| "いつもの切り方に近い".to_string()),
            ranges: Vec::new(),
            sel: 0,
            verified: false,
            attention: Vec::new(),
            seed,
        };
        let mut recs = vec![
            mk("15-02-11", 179.1, None, 2_310_000_000, 1, RecStatus::Saved),
            mk("15-06-40", 179.0, None, 2_360_000_000, 2, RecStatus::Saved),
            mk("15-13-25", 179.1, None, 2_380_000_000, 3, RecStatus::Saved),
            mk(
                "15-19-02",
                179.0,
                Some(141.0),
                2_290_000_000,
                4,
                RecStatus::Todo,
            ),
            mk(
                "15-24-48",
                179.1,
                Some(126.0),
                2_400_000_000,
                5,
                RecStatus::Todo,
            ),
            mk(
                "15-31-15",
                179.0,
                Some(98.0),
                2_330_000_000,
                6,
                RecStatus::Todo,
            ),
            mk(
                "15-37-02",
                179.1,
                Some(147.0),
                2_350_000_000,
                7,
                RecStatus::Todo,
            ),
            mk("15-42-51", 72.3, None, 940_000_000, 8, RecStatus::Live),
        ];
        for (i, r) in recs.iter_mut().enumerate().take(3) {
            r.ranges = vec![Range::new((r.dur - 48.0 - i as f64 * 6.0).floor(), r.dur)];
            r.verified = i < 2;
        }
        recs[1].attention = vec![Attention {
            at: 62.0,
            label: "銃声が続く".into(),
            dismissed: false,
        }];
        let mut m = Model::new();
        m.dir_label = r"D:\obs".into();
        m.recs = recs;
        m
    }

    fn opened() -> Model {
        let mut m = sample();
        m.start();
        m.take_effects();
        m
    }

    /// 確認再生を最後まで進める。
    fn finish_preview(m: &mut Model) {
        let t0 = m.now_ms;
        m.tick(t0 + PREVIEW_DELAY_MS + 1.0, None);
        let t1 = m.now_ms;
        m.tick(t1 + PREVIEW_MS + 1.0, None);
    }

    #[test]
    fn fmt_matches_mock() {
        assert_eq!(fmt_time(179.1, false), "2:59");
        assert_eq!(fmt_time(141.6, true), "2:21.60");
        assert_eq!(fmt_time(59.999, true), "1:00.00");
        assert_eq!(fmt_bytes(2_290_000_000.0), "2.29 GB");
        assert_eq!(fmt_bytes(460_000_000.0), "460 MB");
        assert_eq!(fmt_bytes(996_000_000.0), "1.00 GB");
    }

    #[test]
    fn start_opens_first_todo_with_suggestion() {
        let m = opened();
        assert_eq!(m.cur, Some(3));
        assert_eq!(m.screen, Screen::Review);
        assert_eq!(m.rec().unwrap().ranges, vec![Range::new(141.0, 179.0)]);
        assert_eq!(m.t, 141.0);
        assert!(m.preview_at.is_some(), "開いて 400ms 後に確認再生");
        assert_eq!(m.status_text(), "再生して確かめます");
    }

    #[test]
    fn cannot_save_until_preview_finishes() {
        let mut m = opened();
        assert!(!m.can_save());
        assert!(!m.save_next());
        assert!(
            m.take_effects()
                .iter()
                .all(|e| !matches!(e, Effect::Export { .. }))
        );
        m.tick(m.now_ms + PREVIEW_DELAY_MS + 1.0, None);
        assert!(m.preview.is_some());
        m.tick(m.now_ms + PREVIEW_MS * 0.5, None);
        assert_eq!(m.status_text(), "中ほどを早送り中");
        assert!(!m.can_save(), "途中では保存できない");
        m.tick(m.now_ms + PREVIEW_MS, None);
        assert!(m.can_save());
        assert_eq!(m.status_text(), "確かめました");
        assert_eq!(m.steps(), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn preview_walks_the_ranges() {
        let mut m = opened();
        m.tick(m.now_ms + PREVIEW_DELAY_MS + 1.0, None);
        let start = m.now_ms;
        m.tick(start + PREVIEW_MS * 0.5, None);
        let r = m.rec().unwrap().ranges[0];
        assert!((m.t - (r.s + r.len() * 0.5)).abs() < 0.1, "{}", m.t);
    }

    #[test]
    fn editing_after_confirmation_requires_new_check() {
        let mut m = opened();
        finish_preview(&mut m);
        assert!(m.can_save());
        m.preset(Preset::Last(30));
        assert!(!m.can_save(), "範囲を変えたら確認し直し");
        assert_eq!(m.rec().unwrap().ranges, vec![Range::new(149.0, 179.0)]);
        assert!(m.manual);
        assert!(m.preview.is_some(), "端の確認再生が始まる");
        m.tick(m.now_ms + CHECK_MS + 1.0, None);
        assert!(m.can_save());
    }

    #[test]
    fn playing_after_confirmation_keeps_it() {
        let mut m = opened();
        finish_preview(&mut m);
        m.toggle_play();
        assert!(m.playing);
        m.seek(10.0);
        assert!(m.can_save(), "再生・シークでは確認は消えない");
    }

    #[test]
    fn play_before_confirmation_restarts_check() {
        let mut m = opened();
        m.toggle_play();
        assert!(m.preview.is_some());
        assert!(!m.playing);
        m.toggle_play();
        assert!(m.preview.is_none(), "確認再生中の Space は止める");
        assert_eq!(m.status_text(), "再生して確かめます");
    }

    #[test]
    fn save_emits_export_and_goes_next() {
        let mut m = opened();
        finish_preview(&mut m);
        m.take_effects();
        assert!(m.save_next());
        let fx = m.take_effects();
        let export = fx.iter().find_map(|e| match e {
            Effect::Export {
                path,
                ranges,
                from_suggestion,
            } => Some((path.clone(), ranges.clone(), *from_suggestion)),
            _ => None,
        });
        let (path, ranges, from_sug) = export.expect("保存の作用");
        assert!(path.to_string_lossy().contains("15-19-02"));
        assert_eq!(ranges.len(), 1);
        assert!(from_sug, "提案をそのまま確かめた");
        assert_eq!(m.recs[3].status, RecStatus::Exporting);
        assert_eq!(m.cur, Some(4), "次のこれからへ");
        assert!(m.toast.as_ref().unwrap().text.starts_with("保存しました・"));
    }

    #[test]
    fn last_save_goes_to_tidy() {
        let mut m = opened();
        for _ in 0..4 {
            finish_preview(&mut m);
            assert!(m.save_next());
        }
        assert_eq!(m.screen, Screen::Tidy);
        assert_eq!(
            m.toast.as_ref().unwrap().text,
            "すべてのリプレイを確かめました"
        );
    }

    #[test]
    fn live_recording_cannot_be_opened() {
        let mut m = opened();
        m.open(7);
        assert_eq!(m.cur, Some(3));
        assert_eq!(m.toast.as_ref().unwrap().text, "録画が終わってから開けます");
    }

    #[test]
    fn saved_recording_opens_ready_and_locked() {
        let mut m = opened();
        m.open(0);
        assert!(m.is_confirmed());
        assert_eq!(m.status_text(), "保存済み");
        let before = m.rec().unwrap().ranges.clone();
        m.preset(Preset::Last(60));
        m.add_range();
        m.mark_in();
        assert_eq!(m.rec().unwrap().ranges, before, "保存済みは動かない");
        // 端のつまみも出ない。
        let x = m.x_of(before[0].s, 1000.0);
        assert_eq!(m.hit_test(x - 4.0, 40.0, 1000.0), Hit::Empty);
        // 再保存は確認し直し。
        m.reopen();
        assert_eq!(m.rec().unwrap().status, RecStatus::Todo);
        assert!(!m.can_save());
        finish_preview(&mut m);
        assert!(m.can_save());
    }

    #[test]
    fn enter_on_saved_goes_next() {
        let mut m = opened();
        m.open(0);
        m.key(Key::Enter);
        assert_eq!(m.cur, Some(3));
    }

    #[test]
    fn edge_drag_snaps_and_respects_min_len() {
        let mut m = opened();
        m.boundaries = (0..=179).map(|s| s as f64).collect();
        let w = 1790.0; // 1 秒 = 10px
        let r = m.rec().unwrap().ranges[0];
        let xs = m.x_of(r.s, w);
        m.pointer_down(xs - 4.0, 40.0, w);
        assert!(matches!(m.drag, Some(Drag::Edge { left: true, .. })));
        m.pointer_move(1305.5, w); // 130.55 秒
        assert_eq!(m.rec().unwrap().ranges[0].s, 130.0, "始まりは手前の境界へ");
        m.pointer_move(1785.0, w); // 終わりの 3 秒前より後へ
        assert_eq!(m.rec().unwrap().ranges[0].s, 176.0, "最短 3 秒で止まる");
        m.pointer_up();
        assert!(m.manual);
        assert!(m.preview.is_some(), "離すと確認再生");
    }

    #[test]
    fn snap_uses_index_boundaries() {
        let mut m = opened();
        m.boundaries = vec![0.0, 2.0, 4.0, 6.0];
        assert_eq!(m.snap_in(5.9), 4.0);
        assert_eq!(m.snap_out(4.1), 6.0);
        assert_eq!(m.snap_out(170.0), 179.0, "最後の境界より後は録画の末尾");
        m.boundaries.clear();
        assert_eq!(m.snap_in(5.9), 5.0, "索引が無い間は 1 秒刻み");
    }

    #[test]
    fn body_drag_has_threshold_and_keeps_length() {
        let mut m = opened();
        m.boundaries = (0..=179).map(|s| s as f64).collect();
        m.preset(Preset::Last(60));
        m.tick(m.now_ms + CHECK_MS + 1.0, None);
        // 範囲を前へずらしておく（119..179 → 末尾から離す）。
        let w = 1790.0;
        let r0 = m.rec().unwrap().ranges[0];
        let mid = m.x_of((r0.s + r0.e) / 2.0, w);
        m.pointer_down(mid, 40.0, w);
        m.pointer_move(mid + 2.0, w);
        assert_eq!(m.rec().unwrap().ranges[0], r0, "3px 未満は動かない");
        assert!(m.can_save(), "動かしていなければ確認は保たれる");
        m.pointer_move(mid - 300.0, w); // 30 秒前へ
        let r1 = m.rec().unwrap().ranges[0];
        assert_eq!(r1.s, r0.s - 30.0);
        assert!((r1.len() - r0.len()).abs() < 1.0 + 1e-9);
        m.pointer_up();
        assert!(!m.can_save());
    }

    #[test]
    fn ranges_never_overlap() {
        let mut m = opened();
        m.boundaries = (0..=179).map(|s| s as f64).collect();
        m.seek(40.0);
        m.add_range();
        let rs = m.rec().unwrap().ranges.clone();
        assert_eq!(rs.len(), 2);
        assert_eq!(rs[0], Range::new(33.0, 48.0));
        assert_eq!(m.rec().unwrap().sel, 0, "足した範囲を選ぶ");
        // 足した範囲の終わりを後ろの範囲へぶつける。
        let w = 1790.0;
        let xe = m.x_of(48.0, w);
        m.pointer_down(xe + 4.0, 40.0, w);
        m.pointer_move(1700.0, w);
        let rs = m.rec().unwrap().ranges.clone();
        assert!(rs[0].e <= rs[1].s, "{rs:?}");
        assert_eq!(rs[0].e, 141.0, "隣の範囲で止まる");
        m.pointer_up();
        // 本体を動かしても越えない。
        let mid = m.x_of((rs[0].s + rs[0].e) / 2.0, w);
        m.pointer_down(mid, 40.0, w);
        m.pointer_move(mid + 900.0, w);
        let rs = m.rec().unwrap().ranges.clone();
        assert!(rs[0].e <= rs[1].s && rs[0].s >= 0.0, "{rs:?}");
        m.pointer_up();
        // 範囲の中で足すと空きへ置かれる。
        m.seek(150.0);
        m.add_range();
        let rs = m.rec().unwrap().ranges.clone();
        for a in 0..rs.len() {
            for b in a + 1..rs.len() {
                assert!(rs[a].e <= rs[b].s, "重なり: {rs:?}");
            }
        }
    }

    #[test]
    fn add_range_without_space_toasts() {
        let mut m = opened();
        let d = m.dur();
        m.rec_mut().unwrap().ranges = vec![Range::new(0.0, d)];
        m.add_range();
        assert_eq!(m.rec().unwrap().ranges.len(), 1);
        assert_eq!(m.toast.as_ref().unwrap().text, "足せる空きがありません");
    }

    #[test]
    fn multi_ranges_tab_remove_and_learning_chip() {
        let mut m = opened();
        m.seek(40.0);
        m.add_range();
        let v = m.verdict().unwrap();
        assert!(matches!(v.headline, Headline::Multi { count: 2, .. }));
        assert_eq!(
            v.chip,
            Some(Chip::Warn("複数の範囲・学習には使いません".into()))
        );
        assert!(v.span.starts_with("範囲 1："));
        m.key(Key::Tab { shift: false });
        assert_eq!(m.rec().unwrap().sel, 1);
        m.key(Key::Tab { shift: true });
        assert_eq!(m.rec().unwrap().sel, 0);
        m.key(Key::Delete);
        assert_eq!(m.rec().unwrap().ranges.len(), 1);
        assert_eq!(
            m.toast.as_ref().unwrap().text,
            "範囲を外しました・1 か所なので学習に使います"
        );
        m.key(Key::Delete);
        assert_eq!(m.rec().unwrap().ranges.len(), 1, "最後の 1 つは外せない");
    }

    #[test]
    fn multi_save_is_not_from_suggestion() {
        let mut m = opened();
        m.seek(40.0);
        m.add_range();
        m.tick(m.now_ms + CHECK_MS + 1.0, None);
        m.take_effects();
        assert!(m.save_next());
        let fx = m.take_effects();
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Export {
                from_suggestion: false,
                ranges,
                ..
            } if ranges.len() == 2
        )));
        assert!(
            m.toast
                .as_ref()
                .unwrap()
                .text
                .contains("学習には使いません")
        );
    }

    #[test]
    fn presets_and_pressed_state() {
        let mut m = opened();
        assert!(m.preset_on(Preset::Suggestion));
        assert!(!m.preset_on(Preset::Last(30)));
        m.preset(Preset::Last(30));
        assert!(m.preset_on(Preset::Last(30)));
        assert!(!m.preset_on(Preset::Suggestion));
        assert_eq!(
            m.verdict().unwrap().chip,
            Some(Chip::Plain("手で調整".into()))
        );
        m.preset(Preset::Suggestion);
        assert!(m.preset_on(Preset::Suggestion));
        assert!(!m.manual);
        assert!(matches!(
            m.verdict().unwrap().headline,
            Headline::Tail { secs: 38 }
        ));
    }

    #[test]
    fn in_out_keys() {
        let mut m = opened();
        m.boundaries = (0..=179).map(|s| s as f64).collect();
        m.seek(120.4);
        m.key(Key::I);
        assert_eq!(m.rec().unwrap().ranges[0].s, 120.0);
        m.seek(170.2);
        m.key(Key::O);
        assert_eq!(m.rec().unwrap().ranges[0].e, 171.0);
        assert!(matches!(
            m.verdict().unwrap().headline,
            Headline::Plain { secs: 51 }
        ));
        // O を始まりより前にしても最短 3 秒。
        m.seek(100.0);
        m.key(Key::O);
        let r = m.rec().unwrap().ranges[0];
        assert!(r.len() >= MIN_LEN, "{r:?}");
    }

    #[test]
    fn volume_keys_and_effects() {
        let mut m = opened();
        m.key(Key::Up);
        assert_eq!(m.vol, 50);
        m.key(Key::M);
        assert!(m.muted);
        assert_eq!(m.toast.as_ref().unwrap().text, "消音しました");
        m.key(Key::M);
        assert_eq!(m.toast.as_ref().unwrap().text, "音量 50%");
        for _ in 0..20 {
            m.key(Key::Down);
        }
        assert_eq!(m.vol, 0);
        let fx = m.take_effects();
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Volume {
                percent: 0,
                muted: false
            }
        )));
    }

    #[test]
    fn frame_step_and_skip() {
        let mut m = opened();
        let t0 = m.t;
        m.key(Key::Right { shift: false });
        assert!((m.t - t0 - 1.0 / 240.0).abs() < 1e-9);
        m.key(Key::Left { shift: true });
        assert!((m.t - (t0 + 1.0 / 240.0 - 1.0)).abs() < 1e-9);
        m.key(Key::N);
        assert_eq!(m.cur, Some(4));
        assert_eq!(m.toast.as_ref().unwrap().text, "スキップしました");
    }

    #[test]
    fn tidy_delete_gate() {
        let mut m = opened();
        m.enter_tidy();
        assert_eq!(m.tidy_rows(), vec![0, 1, 2]);
        assert_eq!(m.tidy_ready(), vec![0, 1], "確認中は除く");
        assert_eq!(m.tidy_blocked(), 1);
        assert!(!m.can_delete(), "盛り上がりが未確認");
        assert!(!m.tidy_delete());
        assert!(
            m.take_effects()
                .iter()
                .all(|e| !matches!(e, Effect::Delete(_)))
        );
        m.tidy_dismiss(1);
        assert!(m.can_delete());
        assert!(m.tidy_delete());
        let fx = m.take_effects();
        let del = fx.iter().find_map(|e| match e {
            Effect::Delete(p) => Some(p.clone()),
            _ => None,
        });
        assert_eq!(del.unwrap().len(), 2, "強検証済みの 2 本だけ");
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::DismissAttention { at, .. } if *at == 62.0))
        );
    }

    #[test]
    fn tidy_look_opens_scene() {
        let mut m = opened();
        m.enter_tidy();
        m.tidy_look(1);
        assert_eq!(m.screen, Screen::Review);
        assert_eq!(m.cur, Some(1));
        assert_eq!(m.t, 62.0);
    }

    #[test]
    fn nothing_verified_means_no_delete() {
        let mut m = opened();
        for r in m.recs.iter_mut() {
            r.verified = false;
        }
        m.enter_tidy();
        m.tidy_dismiss(1);
        assert!(!m.can_delete());
        assert_eq!(m.verified_summary().0, 0);
    }

    #[test]
    fn sidebar_groups_and_progress() {
        let m = opened();
        assert_eq!(m.todo_indices(), vec![3, 4, 5, 6, 7], "これから + 録画中");
        assert_eq!(m.saved_indices(), vec![0, 1, 2]);
        assert_eq!(m.progress(), (3, 7));
        assert_eq!(m.recs[3].short_name(), "15:19:02");
        assert_eq!(m.recs[3].title(), "Replay 2026-11-07 15-19-02");
    }

    #[test]
    fn set_recs_keeps_local_progress() {
        let mut m = opened();
        finish_preview(&mut m);
        m.save_next();
        let mut fresh = sample().recs;
        fresh[3].status = RecStatus::Todo; // Backend がまだ知らない
        m.set_recs(fresh);
        assert_eq!(m.recs[3].status, RecStatus::Exporting);
        assert_eq!(m.cur, Some(4));
    }

    #[test]
    fn hit_test_regions() {
        let m = opened();
        let w = 1790.0;
        let r = m.rec().unwrap().ranges[0];
        let (xs, xe) = (m.x_of(r.s, w), m.x_of(r.e, w));
        assert_eq!(m.hit_test(xs - 6.0, 40.0, w), Hit::Handle { left: true });
        assert_eq!(m.hit_test(xe + 6.0, 40.0, w), Hit::Handle { left: false });
        assert_eq!(m.hit_test((xs + xe) / 2.0, 40.0, w), Hit::Body(0));
        assert_eq!(m.hit_test(100.0, 40.0, w), Hit::Empty);
        assert_eq!(
            m.hit_test((xs + xe) / 2.0, 90.0, w),
            Hit::Empty,
            "波形はシーク"
        );
    }

    #[test]
    fn toast_expires() {
        let mut m = opened();
        m.toast("x");
        m.tick(m.now_ms + TOAST_MS + 1.0, None);
        assert!(m.toast.is_none());
    }

    #[test]
    fn question_toggles_keys_pop() {
        let mut m = opened();
        m.key(Key::Question);
        assert_eq!(m.pop, Some(Pop::Keys));
        m.key(Key::Question);
        assert_eq!(m.pop, None);
        m.toggle_pop(Pop::Learn);
        m.key(Key::Escape);
        assert_eq!(m.pop, None);
    }
}
