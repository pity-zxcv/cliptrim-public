//! 画面の状態と更新（design/mock/index.html v3 の `st` / `RECS` と操作関数に相当）。
//!
//! GPUI にも Backend にも依存しない純粋な構造体。描画は `ui` が、Backend との受け渡しは
//! `controller` が行う。ここでは「何が起きるべきか」を [`Effect`] として積むだけにして、
//! 状態遷移（確認前は保存不可・範囲の重なり禁止・吸着・削除ゲートなど）を単体試験できるようにする。
//!
//! 時刻はすべて録画先頭からの秒（f64）。保存範囲の端は安全境界（キーフレーム）に吸着させる。
//! 境界の一覧は索引ができるまで空で、その間は枠を出さず「準備しています」とする
//! （ui-spec v4 §13.1-6）。試験などで境界を与えないときは 1 秒刻みで代用する。
//! 範囲の最短は安全境界 1 区間（§13.1-14）。範囲の編集は録画ごとに 50 段まで元に戻せる（§13.1-8）。

use std::path::PathBuf;

use crate::presentation::snap;
use crate::recording;
use crate::review::{self, Abort, Plan, Run, Step, Tolerance};

/// タイムラインの寸法（`.tl` の中の座標。px）。
pub use crate::tl;

// ---- データ ----

pub use crate::recording::{Attention, Range, Rec, RecStatus};

pub use crate::presentation::state::*;

pub use crate::recording::Effect;

/// 画面全体の状態（mock の `st`）。
#[derive(Debug, Clone)]
pub struct Model {
    pub screen: Screen,
    pub recs: Vec<Rec>,
    pub cur: Option<usize>,
    /// 再生位置（秒）。
    pub t: f64,
    pub playing: bool,
    /// 進行中の確認再生（1 つの範囲。プレーヤーの位置で進む）。
    pub preview: Option<Run>,
    /// 直前の確認再生が再生失敗で終わった（Enter の再試行でプレーヤーを開き直す）。
    playback_failed: bool,
    /// 録画を開けなかった（プレーヤーは空。Enter で開き直す）。この間は前の録画の映像を
    /// 見せないので、編集・保存・ごみ箱移動も閉じる。
    open_failed: bool,
    /// 索引を作れなかった（映像は開けるが、安全境界が無いので準備が終わらない）。
    /// Enter で索引だけを作り直す。
    index_failed: bool,
    /// 最後まで流して確かめた範囲（いま開いている録画）。いまの範囲がすべてここにあるときだけ
    /// 保存できる。範囲を変えると値が変わるので確認し直しになる（ui-spec v4 §3.3）。
    pub confirmed: Vec<Range>,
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
    /// 「削除」を 1 度押した状態（録画のパスと、確定の期限）。期限までにもう一度押すと実行。
    trash_armed: Option<(PathBuf, f64)>,
    /// タイムライン上のポインタ（x px と時刻）。
    pub hover: Option<(f32, f64)>,
    /// 1 コマの長さ（秒）。
    pub frame: f64,
    /// 映像の time_base の 1 tick（秒）。索引から取る（確認再生の位置の判定）。
    pub tick: f64,
    /// 通常再生で位置が最後に動いた時刻（ms）。
    play_moved_ms: f64,
    /// 録画フォルダーの一覧の読み取りに失敗した（監査 ux#7）。
    list_failed: bool,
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
    /// 索引ができて安全境界が分かった（枠を出し、確認再生を始められる）。
    pub ready: bool,
    /// 索引ができた時刻（提案を待つ上限の起点）。
    pub ready_ms: f64,
    /// 提案の計算が終わっていない（索引のあと少しだけ待ってから確認再生を始める）。
    pub sug_pending: bool,
    /// 保存できない録画（対応していない形式など）の理由。保存ボタンは閉じる。
    pub blocked: Option<String>,
    /// 保存先の 1 行（「D:\obs\Clips」）と、保存できない理由。
    pub output_label: Option<String>,
    pub output_problem: Option<String>,
    /// 保存に失敗した録画の依頼時点の編集（監査 ux#5）。セッション内だけの保持。
    pub failed_attempts: Vec<FailedAttempt>,
    /// まとめて削除を実行中（終わるまで再受付を止める。監査 ux#11）。
    deleting: bool,
    /// 復元した編集を遅れて届く提案・索引で上書きしない。
    restored_edit: bool,
    /// 片付けの「見る」で開いた（「もう一度保存し直す」で自動再生せず場面を保つ。監査 ux#10）。
    look_pause: bool,
    /// 元に戻す / やり直す（いま開いている録画の範囲の編集だけ。最大 50 段）。
    pub undo: Vec<Snap>,
    pub redo: Vec<Snap>,
    /// 最後まで確かめると結果の画面が出る（終わりを通知では知らせない）。
    ends_with_summary: bool,
    /// ごみ箱・保留にした録画（新しいものが後ろ）。
    put_aside: Vec<PutAside>,
    /// ごみ箱からの復元が完了するまでは、再試行用に控えを残す。
    restoring: Vec<PutAside>,
    /// 編集の途中（ドラッグ中など）の開始時点。
    edit_base: Option<Snap>,
    /// 「再生後に保存」の予約。予約した時点の範囲を控え、違う範囲は保存しない。
    save_booked: Option<Vec<Range>>,
    effects: Vec<Effect>,
    toast_serial: u64,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    // ---- 吸着 ----

    fn snap_in(&self, t: f64) -> f64 {
        snap::before_or_at(&self.boundaries, t)
    }

    fn snap_out(&self, t: f64) -> f64 {
        snap::after_or_at(&self.boundaries, t, self.dur())
    }

    pub fn new() -> Self {
        Self {
            screen: Screen::Empty,
            recs: Vec::new(),
            cur: None,
            t: 0.0,
            playing: false,
            preview: None,
            playback_failed: false,
            open_failed: false,
            index_failed: false,
            confirmed: Vec::new(),
            preview_at: None,
            manual: false,
            vol: DEFAULT_VOLUME,
            muted: false,
            toast: None,
            pop: None,
            boundaries: Vec::new(),
            drag: None,
            trash_armed: None,
            hover: None,
            frame: 1.0 / DEFAULT_FPS,
            tick: 1.0 / 15360.0,
            play_moved_ms: 0.0,
            dir_label: String::new(),
            video_label: None,
            presets: vec![30, 60],
            now_ms: 0.0,
            preview_frozen_at: None,
            ready: false,
            ready_ms: 0.0,
            sug_pending: false,
            blocked: None,
            output_label: None,
            output_problem: None,
            undo: Vec::new(),
            redo: Vec::new(),
            failed_attempts: Vec::new(),
            deleting: false,
            restored_edit: false,
            look_pause: false,
            list_failed: false,
            ends_with_summary: false,
            put_aside: Vec::new(),
            restoring: Vec::new(),
            edit_base: None,
            save_booked: None,
            effects: Vec::new(),
            toast_serial: 0,
        }
    }

    /// 積まれた作用を取り出す。
    pub fn take_effects(&mut self) -> Vec<Effect> {
        let mut pending = Vec::new();
        pending.append(&mut self.effects);
        pending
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

    // ---- 録画の一覧を受け取る ----

    /// Backend から来た一覧で置き換える。開いている録画の編集中の範囲は保つ。
    pub fn set_recs(&mut self, mut recs: Vec<Rec>) {
        self.list_failed = false;
        let current = self.rec().map(|r| (r.path.clone(), r.file_key()));
        recording::merge_rows(&self.recs, &mut recs);
        self.recs = recs;
        let Some((path, key)) = current else { return };
        self.cur = self.recs.iter().position(|r| r.path == path);
        if self.rec().is_none_or(|r| r.file_key() != key) {
            // 同じパスの新しい録画には確認・予約・編集履歴を引き継がない。
            self.pause();
            self.ready = false;
            self.confirmed.clear();
            self.undo.clear();
            self.redo.clear();
            self.drag = None;
            if let Some(i) = self.cur.take()
                && self.screen == Screen::Review
                && !matches!(self.recs[i].status, RecStatus::Live | RecStatus::Deleted)
            {
                self.open(i);
            }
        }
    }

    /// 開ける録画が無いときの理由（監査 ux#7）。中央に出す。理由が無ければ None。
    pub fn empty_message(&self) -> Option<&'static str> {
        if self.dir_label.is_empty() || self.screen != Screen::Review || self.cur.is_some() {
            return None;
        }
        if self.list_failed {
            return Some("フォルダーを開けません");
        }
        recording::empty_reason(&self.recs)
    }

    // ---- 画面の切り替え ----

    /// 最初の画面: これからの先頭を開く（無ければ保存済みの先頭、どちらも無ければ片付け）。
    pub fn start(&mut self) {
        if self.recs.is_empty() && self.dir_label.is_empty() {
            self.screen = Screen::Empty;
            return;
        }
        let first = recording::todo_order(&self.recs)
            .into_iter()
            .find(|&i| self.recs[i].status != RecStatus::Live)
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
        self.open_with_edit(i, None);
    }

    fn open_with_edit(&mut self, i: usize, edit: Option<Snap>) {
        let Some(r) = self.recs.get(i) else { return };
        if r.status == RecStatus::Live {
            self.toast("録画が終わってから開けます");
            return;
        }
        if r.status == RecStatus::Deleted {
            return;
        }
        self.look_pause = false;
        // 選択の変更はごみ箱移動の 1 回目の押下を取り消す（監査 ux#12）。
        self.trash_armed = None;
        // いま開いている同じ録画の行を押し直しても、調整した範囲や確認を崩さない。
        // 開き直しは失敗からの再試行（Enter）・片付けの「見る」など、開き方が分かれている口だけ。
        if self.cur == Some(i)
            && edit.is_none()
            && self.screen == Screen::Review
            && !self.open_failed
            && !self.playback_failed
        {
            return;
        }
        // 流していた確認再生は止める。
        self.stop_preview();
        self.cur = Some(i);
        self.screen = Screen::Review;
        self.playing = false;
        self.manual = false;
        self.drag = None;
        self.hover = None;
        self.boundaries.clear();
        self.video_label = None;
        self.ready = false;
        self.sug_pending = false;
        self.blocked = None;
        self.playback_failed = false;
        self.open_failed = false;
        self.index_failed = false;
        self.undo.clear();
        self.redo.clear();
        self.edit_base = None;
        let r = &self.recs[i];
        let saved = r.status.is_saved();
        let path = r.path.clone();
        // 保存に失敗した同じ実体なら、依頼時点の範囲・選択・手動調整を復元する（監査 ux#5）。
        let edit = edit.or_else(|| {
            self.failed_attempts
                .iter()
                .find(|a| r.status == RecStatus::Failed && a.path == path && a.key == r.file_key())
                .map(|a| a.edit.clone())
        });
        self.restored_edit = edit.is_some();
        let keep = self.presets.first().copied().unwrap_or(30) as f64;
        {
            let r = self.recs.get_mut(i).expect("index");
            if let Some(a) = edit {
                r.ranges = a.ranges;
                r.sel = a.sel;
                self.manual = a.manual;
            } else if !saved {
                if !r.reopened {
                    r.ranges = vec![r.sug.unwrap_or(Range::new((r.dur - keep).max(0.0), r.dur))];
                }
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
            self.confirmed = r.ranges.clone();
        } else {
            self.confirmed.clear();
            self.preview_at = Some(self.now_ms + PREVIEW_DELAY_MS);
        }
        self.emit(Effect::Play(false));
        self.emit(Effect::Open(path));
        self.emit(Effect::Seek(self.t));
    }

    /// 索引ができた（安全境界が分かった）。枠を出し、確認再生を始められるようにする。
    /// 提案の無い初期の範囲（最後の N 秒）は境界へ吸着し直す。
    pub fn set_index(&mut self, boundaries: Vec<f64>) {
        self.boundaries = boundaries;
        if !self.ready {
            self.ready = true;
            self.ready_ms = self.now_ms;
        }
        let keep = self.presets.first().copied().unwrap_or(30) as f64;
        let editable = self.editable();
        let manual = self.manual || self.restored_edit;
        let snapped = self.snap_in(self.dur() - keep);
        if let Some(r) = self.rec_mut()
            && editable
            && !manual
            && !r.reopened
            && r.sug.is_none()
            && r.ranges.len() == 1
        {
            let d = r.dur;
            r.ranges = vec![Range::new(snapped, d)];
            r.sel = 0;
            self.t = snapped;
            self.emit(Effect::Seek(snapped));
        }
        self.emit(Effect::RangesChanged);
    }

    /// 提案が届いた（無ければ None = 提案なしで確定）。まだ触っていなければ提案へ置き換え、
    /// 確認再生を流し直す。届いたのが別の録画なら一覧の表示だけを更新する。
    pub fn set_suggestion(&mut self, path: &std::path::Path, sug: Option<(Range, String)>) {
        let Some(i) = self.recs.iter().position(|r| r.path == path) else {
            return;
        };
        let is_cur = self.cur == Some(i);
        {
            let r = &mut self.recs[i];
            r.preparing = false;
            if r.status.is_saved() {
                return;
            }
            match &sug {
                Some((range, label)) => {
                    r.sug = Some(*range);
                    r.conf = Some(label.clone());
                }
                None => {
                    r.sug = None;
                    r.conf = None;
                }
            }
        }
        if !is_cur {
            return;
        }
        self.sug_pending = false;
        let untouched = !self.manual
            && !self.restored_edit
            && self.undo.is_empty()
            && self.edit_base.is_none()
            && self
                .rec()
                .is_some_and(|r| !r.reopened && r.ranges.len() == 1);
        if let (true, Some((range, _))) = (self.editable() && untouched, sug) {
            let changed = self.rec().is_some_and(|r| r.ranges[0] != range);
            if changed {
                let r = self.rec_mut().expect("cur");
                r.ranges = vec![range];
                r.sel = 0;
                self.t = range.s;
                self.emit(Effect::Seek(range.s));
                self.emit(Effect::RangesChanged);
                if self.preview.is_some() || !self.confirmed.is_empty() {
                    // 流していた確認再生は古い範囲のもの。新しい範囲で流し直す。
                    self.stop_preview();
                    self.start_review(None);
                }
            }
        }
    }

    /// 次の「これから」へ（`goNext`）。無ければ片付けへ。
    pub fn go_next(&mut self) {
        self.go_next_inner(false);
    }

    fn go_next_inner(&mut self, after_skip: bool) {
        let next = (0..self.recs.len())
            .find(|&i| Some(i) != self.cur && self.recs[i].status == RecStatus::Todo);
        match next {
            Some(i) => self.open(i),
            None => {
                self.enter_tidy();
                if self.ends_with_summary {
                    return;
                }
                // 監査 ux#6: 画面遷移と通知を分ける。保存できなかった録画が残るなら
                // 件数を示し、最後の操作がスキップならその文言を残す。
                // 全部を保存し終えたときだけ従来の文言にする。
                let failed = self
                    .recs
                    .iter()
                    .filter(|r| r.status == RecStatus::Failed)
                    .count();
                if failed > 0 {
                    self.toast(&format!("保存できなかった録画が {failed} 本あります"));
                } else if after_skip {
                    self.toast("スキップしました");
                } else {
                    self.toast("すべてのリプレイを確かめました");
                }
            }
        }
    }

    pub fn enter_tidy(&mut self) {
        self.stop_preview();
        self.undo.clear();
        self.redo.clear();
        // 片付けへの移動でも 1 回目の押下を取り消す（監査 ux#12）。
        self.trash_armed = None;
        self.screen = Screen::Tidy;
        self.playing = false;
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

    /// その範囲を最後まで流して確かめた。
    fn range_confirmed(&self, x: &Range) -> bool {
        self.confirmed.iter().any(|c| c == x)
    }

    /// 確認が済んでいる（いまの範囲がすべて確かめた範囲）。
    fn is_confirmed(&self) -> bool {
        self.rec().is_some_and(|r| {
            !r.ranges.is_empty() && r.ranges.iter().all(|x| self.range_confirmed(x))
        })
    }

    /// 選んでいる範囲の確認が済んでいる（状態の文言と進みの線は選んでいる範囲のもの）。
    pub(crate) fn sel_confirmed(&self) -> bool {
        self.rec()
            .and_then(Rec::selected)
            .is_some_and(|x| self.range_confirmed(&x))
    }

    /// 保存できる: これから・索引あり・保存できる録画・確認済み・範囲がある。
    pub fn can_save(&self) -> bool {
        self.ready
            && self.blocked.is_none()
            && self.rec().is_some_and(|r| {
                r.status.is_todo() && !r.ranges.is_empty() && r.ranges.iter().all(|x| !x.is_empty())
            })
            && self.is_confirmed()
    }

    /// 位置の判定に使う素材の刻み（1 コマ・time_base の 1 tick）。
    fn tolerance(&self) -> Tolerance {
        Tolerance {
            frame: self.frame,
            tick: self.tick,
        }
    }

    /// 確認再生を始める。選んでいる範囲が未確認ならそれを、済んでいれば次の未確認の範囲を選んで流す。
    /// `edge_from` は端だけを動かす前の範囲。それを確かめ済みなら端の確認再生（始まりと終わり）にする。
    /// 確かめていない範囲の端を動かしたときは、中ほどもまだ見ていないので 3 段すべてを流す。
    fn start_review(&mut self, edge_from: Option<Range>) {
        if self.screen != Screen::Review || self.rec().is_none() {
            return;
        }
        if !self.ready {
            // 索引ができるまでは端が吸着できない。できたら始める。
            self.preview_at = Some(self.now_ms);
            return;
        }
        self.preview_at = None;
        self.preview = None;
        self.playing = false;
        let Some(r) = self.rec() else { return };
        if !r.status.is_todo() || self.blocked.is_some() {
            return;
        }
        let n = r.ranges.len();
        let Some(i) = (0..n)
            .map(|k| (r.sel + k) % n)
            .find(|&i| !self.range_confirmed(&r.ranges[i]) && !r.ranges[i].is_empty())
        else {
            return;
        };
        let range = r.ranges[i];
        let edge_only = i == r.sel && edge_from.is_some_and(|b| self.range_confirmed(&b));
        let duration = r.dur;
        if let Some(r) = self.rec_mut() {
            r.sel = i;
        }
        let mut run = Run::for_recording(Plan::new(range, edge_only), self.now_ms, duration);
        if let Some(p) = self.preview_frozen_at {
            // スクリーンショット用: 進みを止めた絵（再生しない）。
            let t = run.freeze(p);
            self.t = t;
            self.preview = Some(run);
            self.emit(Effect::Play(false));
            self.emit(Effect::Seek(t));
            return;
        }
        let first = run.current();
        let retry = self.playback_failed;
        self.playback_failed = false;
        self.t = first.s;
        self.preview = Some(run);
        if retry {
            self.emit(Effect::ReloadPlayer);
        }
        self.emit(Effect::Seek(first.s));
        self.emit(Effect::Play(true));
    }

    /// 確認再生を最後まで済ませた状態にする（スクリーンショットの場面づくり用）。
    pub(crate) fn finish_preview_now(&mut self) {
        self.stop_preview();
        self.confirmed = self.rec().map(|r| r.ranges.clone()).unwrap_or_default();
    }

    /// 計測用に、確認再生の自動表示を止めて指定割合の静止画へ移す。
    pub fn freeze_frame_at_fraction(&mut self, f: f64) {
        self.preview_at = None;
        self.seek(self.dur() * f.clamp(0.0, 1.0));
    }

    /// 進行中の確認再生を止める（済んだ確認は消さない）。プレーヤーは止める。
    fn stop_preview(&mut self) {
        self.preview_at = None;
        self.save_booked = None;
        if self.preview.take().is_some() {
            self.emit(Effect::Play(false));
        }
    }

    /// 確認再生中に、プレーヤーが報告した位置を取り込む。区間を進め、最後まで流れたら確認済みにする。
    fn review_position(&mut self, t: f64) {
        let tol = self.tolerance();
        let now = self.now_ms;
        let still_there = self
            .preview
            .as_ref()
            .is_some_and(|run| self.rec().is_some_and(|r| r.ranges.contains(&run.range())));
        if !still_there {
            // 範囲が変わった（編集の口はどれも止めてから変えるが、念のため）。
            self.stop_preview();
            return;
        }
        let Some(run) = self.preview.as_mut() else {
            return;
        };
        let step = run.on_position(t, now, tol);
        let (shown, range) = (run.t, run.range());
        self.t = shown;
        match step {
            Step::Continue => {}
            Step::Next { seek } => {
                self.emit(Effect::Seek(seek));
            }
            Step::Done => {
                self.preview = None;
                if !self.range_confirmed(&range) {
                    self.confirmed.push(range);
                }
                self.emit(Effect::Play(false));
                // 確かめていない範囲が残っていれば続けて流す。
                if !self.is_confirmed() {
                    self.start_review(None);
                }
            }
            Step::Abort(why) => self.abort_review(why),
        }
    }

    /// 位置を取れないままの確認再生を進める。猶予を過ぎたら失敗として中断する。
    fn review_missing_position(&mut self) {
        let still_there = self
            .preview
            .as_ref()
            .is_some_and(|run| self.rec().is_some_and(|r| r.ranges.contains(&run.range())));
        if !still_there {
            self.stop_preview();
            return;
        }
        let step = self
            .preview
            .as_ref()
            .map(|run| run.on_missing_position(self.now_ms));
        if let Some(Step::Abort(why)) = step {
            self.abort_review(why);
        }
    }

    fn abort_review(&mut self, why: Abort) {
        self.stop_preview();
        self.playback_failed = matches!(why, Abort::Stalled | Abort::Unavailable);
        self.toast(match why {
            Abort::Jumped | Abort::WentBack => "再生が飛んだので確認は済んでいません",
            Abort::Stalled => "再生が止まったので確認は済んでいません",
            Abort::Unavailable => "再生できません・Enter で再試行",
        });
    }

    /// 時計を進める。確認再生・通常再生・通知の期限を扱う。
    /// `player_t` はプレーヤー（mpv、無ければ模擬の再生）が報告した再生位置。確認再生も通常再生も
    /// これに従う（Model は自分で時間を進めない。合成の映像でも実再生でも同じ流れになる）。
    pub fn tick(&mut self, now_ms: f64, player_t: Option<f64>) {
        self.now_ms = now_ms;
        if self
            .trash_armed
            .as_ref()
            .is_some_and(|(_, deadline)| now_ms >= *deadline)
        {
            self.trash_armed = None;
        }
        let waiting_sug = self.sug_pending && now_ms < self.ready_ms + SUGGESTION_WAIT_MS;
        if let Some(at) = self.preview_at
            && now_ms >= at
            && self.ready
            && !waiting_sug
        {
            self.start_review(None);
        }
        if self.preview.is_some() {
            match player_t {
                Some(t) => self.review_position(t),
                None => self.review_missing_position(),
            }
        } else if self.playing {
            let d = self.dur();
            match player_t {
                Some(t) => {
                    if (t - self.t).abs() > 1e-9 {
                        self.play_moved_ms = now_ms;
                    }
                    self.t = t;
                }
                // シークの途中（位置はまだ古い）は止まったとみなさない。
                None => self.play_moved_ms = now_ms,
            }
            // 末尾に着いた、または位置が動かなくなった（mpv は録画の末尾で最後のフレームに止まる）。
            // 止めないと毎フレームの描画が続く。
            let stalled = now_ms - self.play_moved_ms >= PLAY_STALL_MS;
            if self.t >= d - self.frame || stalled {
                self.t = self.t.min(d);
                self.playing = false;
                self.emit(Effect::Play(false));
            }
        }
        self.run_booked_save();
        if let Some(t) = &self.toast
            && now_ms >= t.until_ms
        {
            self.toast = None;
        }
    }

    /// 時計で動いているものがある（GPUI はこの間だけ毎フレーム描く）。
    /// 実際に映像を流している確認再生。予約中・静止画場面づくりは含めない。
    pub fn confirmation_playback_active(&self) -> bool {
        self.preview.as_ref().is_some_and(|run| !run.is_frozen())
    }

    /// 索引待ちの確認再生の予約は含めない（索引ができたら Backend の通知で起きる）。
    pub fn is_animating(&self) -> bool {
        self.preview.is_some() || (self.preview_at.is_some() && self.ready) || self.playing
    }

    /// 次に時計を進める必要がある時刻（通知の期限）。動いているものが無いときの起こし方に使う。
    pub fn next_deadline_ms(&self) -> Option<f64> {
        let mut due = self.toast.as_ref().map(|t| t.until_ms);
        if let Some((_, deadline)) = self.trash_armed
            && deadline > self.now_ms
        {
            due = Some(due.map_or(deadline, |t: f64| t.min(deadline)));
        }
        due
    }

    /// 確認の進み（3 段）。選んでいる範囲のもの。
    pub fn steps(&self) -> [f64; 3] {
        match &self.preview {
            Some(run) => run.lines(),
            None if self.sel_confirmed() => [1.0; 3],
            None => [0.0; 3],
        }
    }

    // ---- 再生 ----

    /// 再生 / 停止。確認が済んでいない間は、再生＝確認再生のやり直し。
    pub fn toggle_play(&mut self) {
        let Some(r) = self.rec() else { return };
        if self.preview.is_some() {
            self.stop_preview();
            self.playing = false;
            return;
        }
        if r.status.is_todo() && !self.is_confirmed() && self.blocked.is_none() {
            self.start_review(None);
            return;
        }
        self.set_normal_playback(!self.playing);
    }

    /// 計測用の通常再生は確認済み範囲を増やさない。
    pub(crate) fn play_for_measurement(&mut self, fraction: f64) {
        if self.rec().is_some() && fraction.is_finite() {
            self.freeze_frame_at_fraction(fraction);
            self.set_normal_playback(true);
        }
    }

    fn set_normal_playback(&mut self, playing: bool) {
        self.playing = playing;
        self.play_moved_ms = self.now_ms;
        if self.playing && self.t >= self.dur() - self.frame {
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
        // 形式など録画自体の理由で保存できないときは、調整できても保存に進めないため
        // 端の編集・I / O・範囲の追加をそろえて閉じる（監査 ux#22）。再生・シーク・スキップは残す。
        self.screen == Screen::Review
            && self.ready
            && self.blocked.is_none()
            && self.rec().is_some_and(|r| r.status.is_todo())
    }

    // ---- 元に戻す ----

    fn snap(&self) -> Option<Snap> {
        self.rec().map(|r| Snap {
            ranges: r.ranges.clone(),
            sel: r.sel,
            manual: self.manual,
        })
    }

    /// 範囲の編集を始める（その前の状態を控える）。
    fn begin_edit(&mut self) {
        if self.edit_base.is_none() {
            self.edit_base = self.snap();
        }
    }

    /// 範囲の編集を終える。範囲が変わっていれば 1 段として積み、やり直しは消す。
    fn end_edit(&mut self) {
        let Some(base) = self.edit_base.take() else {
            return;
        };
        if self.rec().is_some_and(|r| r.ranges != base.ranges) {
            self.undo.push(base);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.emit(Effect::RangesChanged);
        }
    }

    fn restore(&mut self, snap: Snap) {
        self.stop_preview();
        self.manual = snap.manual;
        let r = self.rec_mut().expect("editable");
        r.ranges = snap.ranges;
        r.sel = snap.sel.min(r.ranges.len().saturating_sub(1));
        self.t = self
            .rec()
            .and_then(Rec::selected)
            .map(|x| x.s)
            .unwrap_or(0.0);
        self.emit(Effect::Seek(self.t));
        self.emit(Effect::RangesChanged);
        self.start_review(None);
    }

    /// Ctrl+Z: 範囲の編集を 1 段戻す。編集が無ければ、直前のごみ箱・保留を取り消す。
    fn undo(&mut self) {
        if self.undo.is_empty() {
            self.take_back();
            return;
        }
        if !self.editable() || self.drag.is_some() {
            return;
        }
        let Some(prev) = self.undo.pop() else { return };
        if let Some(cur) = self.snap() {
            self.redo.push(cur);
        }
        self.restore(prev);
    }

    /// Ctrl+Y: 戻した編集をやり直す。
    fn redo(&mut self) {
        if !self.editable() || self.drag.is_some() {
            return;
        }
        let Some(next) = self.redo.pop() else { return };
        if let Some(cur) = self.snap() {
            self.undo.push(cur);
        }
        self.restore(next);
    }

    /// プリセット（最後の N 秒 / 提案）。
    pub fn preset(&mut self, p: Preset) {
        if !self.editable() || self.rec().is_some_and(Rec::is_multi) {
            return;
        }
        self.stop_preview();
        self.begin_edit();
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
        self.end_edit();
        self.t = self
            .rec()
            .and_then(Rec::selected)
            .map(|x| x.s)
            .unwrap_or(0.0);
        self.emit(Effect::Seek(self.t));
        self.start_review(None);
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
        if r.ranges.iter().any(|x| x.overlaps(s0, e0)) || e0 <= s0 {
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
            if e0 <= s0 {
                // 境界が粗くて縮みすぎたら、空き全体を使う。
                s0 = g0;
                e0 = g1;
            }
        }
        self.stop_preview();
        self.begin_edit();
        let nr = Range::new(s0, e0);
        let r = self.rec_mut().expect("editable");
        r.ranges.push(nr);
        r.sel = r.ranges.len() - 1;
        r.sort_ranges();
        self.manual = true;
        self.end_edit();
        self.t = s0;
        self.emit(Effect::Seek(s0));
        self.toast("範囲を足しました");
        // 足した範囲だけが未確認（確かめ済みの範囲はそのまま）。
        self.start_review(None);
    }

    /// 選んでいる範囲を外す（`removeRange`）。最後の 1 つは外せない。
    pub fn remove_range(&mut self) {
        if !self.editable() || !self.rec().is_some_and(Rec::is_multi) {
            return;
        }
        self.stop_preview();
        self.begin_edit();
        let r = self.rec_mut().expect("editable");
        r.ranges.remove(r.sel);
        r.sel = r.sel.min(r.ranges.len() - 1);
        self.end_edit();
        self.t = self
            .rec()
            .and_then(Rec::selected)
            .map(|x| x.s)
            .unwrap_or(0.0);
        self.emit(Effect::Seek(self.t));
        self.toast("範囲を外しました");
        self.start_review(None);
    }

    /// Tab / Shift+Tab で範囲を切り替える。
    fn cycle_range(&mut self, back: bool) {
        if !self.rec().is_some_and(Rec::is_multi) {
            return;
        }
        // 手動の切替では前の範囲の確認再生とその予約を止める（監査 ux#14）。
        // 確認済みの範囲は確認済みのまま残る。
        self.stop_preview();
        let r = self.rec_mut().expect("multi");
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

    /// 始まりを動かす（端のドラッグ・I）。境界へ吸着し、最短は境界 1 区間・隣の範囲で止まる。
    fn set_start(&mut self, t: f64, lo: f64) {
        let Some(x) = self.rec().and_then(Rec::selected) else {
            return;
        };
        let last = snap::before(&self.boundaries, x.e);
        let mut s = self.snap_in(t).min(last);
        if s < lo {
            s = self.snap_out(lo).min(last).max(lo);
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
        let first = snap::after(&self.boundaries, x.s, self.dur());
        let mut e = self.snap_out(t).max(first);
        if e > hi {
            e = self.snap_in(hi).max(first).min(hi);
        }
        let e = e.min(self.dur());
        let r = self.rec_mut().expect("rec");
        r.ranges[r.sel].e = e;
        self.t = e;
    }

    /// I: 始まりを再生位置に。
    fn mark_in(&mut self) {
        if !self.editable() {
            return;
        }
        self.begin_edit();
        let before = self.rec().and_then(Rec::selected);
        let (lo, _) = self.neighbors();
        self.set_start(self.t, lo);
        if self.rec().and_then(Rec::selected) == before {
            // 吸着で変わらなかった操作は手動扱いにせず確認も止めない（監査 ux#15）。
            self.edit_base = None;
            return;
        }
        self.stop_preview();
        self.manual = true;
        self.end_edit();
        self.emit(Effect::Seek(self.t));
        self.start_review(before);
    }

    /// O: 終わりを再生位置に。
    fn mark_out(&mut self) {
        if !self.editable() {
            return;
        }
        self.begin_edit();
        let before = self.rec().and_then(Rec::selected);
        let (_, hi) = self.neighbors();
        self.set_end(self.t, hi);
        if self.rec().and_then(Rec::selected) == before {
            // 吸着で変わらなかった操作は手動扱いにせず確認も止めない（監査 ux#15）。
            self.edit_base = None;
            return;
        }
        self.stop_preview();
        self.manual = true;
        self.end_edit();
        self.emit(Effect::Seek(self.t));
        self.start_review(before);
    }

    // ---- タイムラインのポインタ ----

    /// x（`.tl` の左端からの px）→ 時刻。
    pub fn time_at(&self, x: f32, width: f32) -> f64 {
        if width <= 0.0 {
            return 0.0;
        }
        ((x / width) as f64 * self.dur()).clamp(0.0, self.dur())
    }

    fn hit_test(&self, x: f32, y: f32, width: f32) -> Hit {
        match self.rec() {
            Some(r) if self.ready => tl::hit(r, x, y, width),
            _ => Hit::Empty,
        }
    }

    /// タイムラインで押した。
    pub fn pointer_down(&mut self, x: f32, y: f32, width: f32) {
        if self.screen != Screen::Review || self.rec().is_none() {
            return;
        }
        self.pop = None;
        match self.hit_test(x, y, width) {
            Hit::Handle { left } => {
                // 押下では再生を止めない。吸着後の端が初めて変わった時点で止める（監査 ux#15）。
                let (lo, hi) = self.neighbors();
                self.begin_edit();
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
                    // 別の枠への手動な切替では前の枠の確認再生を止める（監査 ux#14）。
                    self.stop_preview();
                    self.select_time(s);
                }
                let (lo, hi) = self.neighbors();
                self.begin_edit();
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
                // 吸着後の端が変わった時点で初めて再生を止める（監査 ux#15）。
                // 止まった後は preview/playing が空なので重ねて発火しない。
                let changed = self
                    .edit_base
                    .as_ref()
                    .is_some_and(|b| self.rec().is_some_and(|r| r.ranges != b.ranges));
                if changed {
                    self.stop_preview();
                    if self.playing {
                        self.playing = false;
                        self.emit(Effect::Play(false));
                    }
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
                if ne > ns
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
                // 端だけを動かした: 動かす前の範囲を確かめ済みなら端の確認再生。
                let before = self
                    .edit_base
                    .as_ref()
                    .and_then(|b| b.ranges.get(b.sel).copied());
                let changed = self
                    .edit_base
                    .as_ref()
                    .is_some_and(|b| self.rec().is_some_and(|r| r.ranges != b.ranges));
                if changed {
                    self.manual = true;
                    self.end_edit();
                    self.start_review(before);
                } else {
                    // つまみに触れただけ、または元に戻した: 手で調整にしない（監査 ux#15）。
                    self.edit_base = None;
                }
            }
            Drag::Body { moved, .. } => {
                if moved {
                    self.manual = true;
                    self.end_edit();
                    self.start_review(None);
                } else {
                    self.edit_base = None;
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
            if let Some(reason) = self.blocked.clone() {
                self.toast(&reason);
            } else if self.rec().is_some_and(|r| r.status.is_todo()) && self.ready {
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
        let (path, ranges, key, sel) = {
            let r = self.rec_mut().expect("can_save");
            r.status = RecStatus::Exporting;
            r.verified = false;
            r.reopened = false;
            (r.path.clone(), r.ranges.clone(), r.file_key(), r.sel)
        };
        // 依頼時点の編集を控える。失敗したときだけ同じ実体へ復元する（監査 ux#5）。
        self.failed_attempts.retain(|a| a.path != path);
        self.failed_attempts.push(FailedAttempt {
            path: path.clone(),
            key,
            edit: Snap {
                ranges: ranges.clone(),
                sel,
                manual: self.manual,
            },
        });
        self.emit(Effect::Export {
            path,
            ranges,
            from_suggestion,
        });
        self.go_next();
        true
    }

    pub fn save_state(&self) -> SaveState {
        SaveState {
            open: self.can_book_save(),
            booked: self.save_booked.is_some(),
            progress: self.rec().map_or(0.0, |r| {
                review::overall_progress(&r.ranges, self.preview.as_ref(), &self.confirmed)
            }),
            scheduled: self.preview_at.is_some(),
            stuck: self.playback_failed,
        }
    }

    /// 保存を予約できる（あとは確認再生が終わるのを待つだけの状態）。
    fn can_book_save(&self) -> bool {
        self.editable()
            && self
                .rec()
                .is_some_and(|r| !r.ranges.is_empty() && r.ranges.iter().all(|x| !x.is_empty()))
    }

    /// 保存ボタン。確認済みなら保存する。まだなら確認再生が最後まで終わった後の保存を予約し、
    /// もう一度押すと予約を取り消す。確認を飛ばして保存することはない。
    fn press_save(&mut self) {
        if self.can_save() {
            self.save_next();
        } else if self.save_booked.take().is_none() && self.can_book_save() {
            if self.preview.is_none() && self.preview_at.is_none() {
                self.start_review(None);
            }
            self.save_booked = self.rec().map(|r| r.ranges.clone());
        }
    }

    /// 予約した範囲がすべて確認できていたら保存する。範囲が変わっていれば予約を捨てる。
    fn run_booked_save(&mut self) {
        let Some(booked) = &self.save_booked else {
            return;
        };
        if self.rec().is_none_or(|r| r.ranges != *booked) {
            self.save_booked = None;
        } else if self.can_save() && self.drag.is_none() {
            self.save_booked = None;
            self.save_next();
        }
    }

    /// 範囲の始まりを `secs` 秒だけ早める（負なら遅らせる）。範囲が 1 つのときだけ。
    fn lengthen(&mut self, secs: f64) {
        if !self.editable() || self.drag.is_some() || self.rec().is_some_and(Rec::is_multi) {
            return;
        }
        let Some(before) = self.rec().and_then(Rec::selected) else {
            return;
        };
        self.begin_edit();
        self.set_start(before.s - secs, 0.0);
        if secs < 0.0 && self.rec().and_then(Rec::selected) == Some(before) {
            // 境界の間隔が広い素材では手前へ吸着して動かない。次の境界まで進める。
            self.set_start(snap::after(&self.boundaries, before.s, self.dur()), 0.0);
        }
        if self.rec().and_then(Rec::selected) == Some(before) {
            self.edit_base = None;
            return;
        }
        self.stop_preview();
        self.manual = true;
        self.end_edit();
        self.emit(Effect::Seek(self.t));
        self.start_review(Some(before));
    }

    /// スキップ（保存せずに次へ）。学習には記録しない。「これから」の末尾に残る。
    pub fn skip(&mut self) {
        let Some(r) = self.rec_mut() else { return };
        if !r.status.is_todo() {
            return;
        }
        r.status = RecStatus::Skipped;
        let path = r.path.clone();
        self.emit(Effect::Skip(path));
        self.toast("スキップしました");
        self.go_next_inner(true);
    }

    /// いま開いている録画をごみ箱（`Deleted`）か保留（`Skipped`）にして次へ進む。
    /// 1 回で決まるかわりに、どちらも [`Self::take_back`] で元に戻せる。
    fn put_aside(&mut self, to: RecStatus) {
        let trash = to == RecStatus::Deleted;
        // 開けなかった録画は中身を確かめられないので、ごみ箱には入れない。
        if self.screen != Screen::Review || (trash && self.open_failed) {
            return;
        }
        let edit = self.snap().filter(|s| {
            (s.manual
                || self.restored_edit
                || !self.undo.is_empty()
                || self.rec().is_some_and(|r| r.reopened))
                && !s.ranges.is_empty()
                && s.ranges.iter().all(|r| !r.is_empty())
        });
        let Some(r) = self.rec_mut().filter(|r| r.status.is_todo()) else {
            return;
        };
        let (path, before, name) = (r.path.clone(), r.status, r.when());
        let key = r.file_key();
        if before == to {
            self.go_next_inner(true);
            return;
        }
        r.status = to;
        self.emit(if trash {
            Effect::Trash(path.clone())
        } else {
            Effect::Skip(path.clone())
        });
        self.go_next_inner(true);
        self.put_aside.push(PutAside {
            path,
            before,
            key,
            trash,
            edit,
        });
        self.toast_done(&if trash {
            format!("「{name}」をごみ箱に入れました")
        } else {
            format!("「{name}」を保留にしました")
        });
        self.offer_undo();
    }

    fn offer_undo(&mut self) {
        if let Some(t) = &mut self.toast {
            (t.undo, t.until_ms) = (true, self.now_ms + UNDO_TOAST_MS);
        }
    }

    /// 保留にした録画をもう一度順に見る。
    pub fn review_held(&mut self) {
        for i in 0..self.recs.len() {
            if self.recs[i].status == RecStatus::Skipped {
                self.recs[i].status = RecStatus::Todo;
                self.emit(Effect::Unskip(self.recs[i].path.clone()));
            }
        }
        self.start();
    }

    /// 直前のごみ箱・保留を取り消して、その録画に戻る。
    fn take_back(&mut self) {
        let Some(last) = self.put_aside.pop() else {
            return;
        };
        self.toast = None;
        if last.trash {
            self.emit(Effect::Untrash(last.path.clone()));
            self.restoring.push(last);
        } else if let Some(i) = self
            .recs
            .iter()
            .position(|r| r.path == last.path && r.file_key() == last.key)
        {
            if self.recs[i].status == RecStatus::Skipped {
                self.recs[i].status = last.before;
                self.emit(Effect::Unskip(last.path));
                self.open_with_edit(i, last.edit);
            } else {
                self.open(i);
            }
        }
    }

    pub(crate) fn restore_failed(&mut self, path: &std::path::Path, why: &str) {
        self.toast(&format!("元に戻せませんでした・{why}"));
        if let Some(i) = self.restoring.iter().position(|a| a.path == path) {
            self.put_aside.push(self.restoring.remove(i));
            self.offer_undo();
        }
    }

    pub(crate) fn open_restored(&mut self, i: usize) {
        let r = &self.recs[i];
        if let Some(k) = self.restoring.iter().position(|a| a.path == r.path) {
            let last = self.restoring.remove(k);
            if last.key == r.file_key() {
                self.open_with_edit(i, last.edit);
            } else {
                self.toast("録画が変わりました・開き直してください");
            }
        }
    }

    /// 「削除」を押した。1 度目は「ごみ箱に移す」の確定状態に変わるだけで、
    /// 期限（TRASH_ARM_MS）のうちにもう一度押すと元の録画をごみ箱に移して次へ進む。
    /// 片付けの削除（強検証・照合のゲート）とは別の、いらない録画を捨てる軽い口。
    pub fn trash_press(&mut self) {
        if self.screen != Screen::Review {
            return;
        }
        if self.open_failed {
            // 開けなかった録画は中身を確かめられないので、この口からは移さない。
            return;
        }
        let Some(r) = self.rec() else { return };
        if !r.status.is_todo() {
            return;
        }
        let path = r.path.clone();
        if self.trash_is_armed() {
            self.trash_armed = None;
            let r = self.rec_mut().expect("trash_press");
            r.status = RecStatus::Deleted;
            self.emit(Effect::Trash(path));
            self.go_next();
        } else {
            self.trash_armed = Some((path, self.now_ms + TRASH_ARM_MS));
        }
    }

    /// 録画を開けなかった（backend が拒否・読めない）。映像は空なので、編集・保存・
    /// ごみ箱移動は閉じ、Enter の開き直しだけを残す。controller がプレーヤーも解放する。
    pub fn note_open_failed(&mut self) {
        self.open_failed = true;
        self.preview_at = None;
        self.sug_pending = false;
        self.playing = false;
        // 開けていないので「準備完了」も下ろす。確認再生・編集は ready ゲートで全部止まる。
        self.ready = false;
        self.stop_preview();
    }

    /// 一覧の読み取りに失敗したことを記録する（ux#7。空画面の案内に使う）。
    /// 成功は set_recs で新しい一覧が届いたときに戻る。
    pub fn note_listing_failed(&mut self) {
        self.list_failed = true;
    }

    /// 開けなかった状態か（状態行の文言とボタンのゲートに使う）。
    pub fn is_open_failed(&self) -> bool {
        self.open_failed
    }

    /// 索引を作れなかった（Backend の索引ジョブが失敗）。映像は開けているので、
    /// Enter で索引だけを作り直せる。
    pub fn note_index_failed(&mut self) {
        // いま開いている録画の準備だけを止める。再生自体はできる。
        self.index_failed = true;
        self.preview_at = None;
        self.stop_preview();
    }

    /// 索引づくりに失敗した状態か（Enter の再試行に使う）。
    pub fn is_index_failed(&self) -> bool {
        self.index_failed
    }

    /// 「削除」が確定待ち（ボタンを「ごみ箱に移す」の危険表示にする）。
    pub fn trash_is_armed(&self) -> bool {
        match (&self.trash_armed, self.rec()) {
            (Some((p, deadline)), Some(r)) => *p == r.path && *deadline > self.now_ms,
            _ => false,
        }
    }

    /// 保存済みを「もう一度保存し直す」: これからに戻し、範囲を動かせるようにして確認し直す。
    pub fn reopen(&mut self) {
        let Some(i) = self.cur else { return };
        if !self.recs[i].status.is_saved() {
            return;
        }
        self.recs[i].status = RecStatus::Todo;
        self.recs[i].verified = false;
        self.recs[i].reopened = true;
        self.confirmed.clear();
        self.manual = true;
        if self.look_pause {
            // 「見る」からの再編集: 候補の場面に止めたままにする。
            // 確認再生は端の変更または Enter で始まる（監査 ux#10）。
            self.look_pause = false;
            self.preview_at = None;
        } else {
            self.preview_at = Some(self.now_ms + PREVIEW_DELAY_MS);
        }
    }

    // ---- 片付け ----

    pub(crate) fn is_deleting(&self) -> bool {
        self.deleting
    }

    pub(crate) fn finish_deletion(
        &mut self,
        removed: usize,
        failed: usize,
        freed: i64,
        reason: Option<String>,
    ) {
        self.deleting = false;
        match (removed, failed) {
            (n, 0) if n > 0 => self.toast_done(&format!(
                "{n} 本を削除しました・{} 空きました",
                fmt_bytes(freed as f64)
            )),
            (n, m) if n > 0 => self.toast(&format!("{n} 本を削除・{m} 本は削除できませんでした")),
            _ => {
                if let Some(message) = reason {
                    self.toast(&message);
                }
            }
        }
    }

    /// 削除ボタンが押せる（強検証済みが 1 本以上・未確認の盛り上がりが無い）。
    pub fn can_delete(&self) -> bool {
        self.may_delete()
            && recording::blocked_rows(&self.recs) == 0
            && !recording::verified_rows(&self.recs).is_empty()
    }

    /// 削除を頼めるのは、対象を見せている間だけ。
    fn may_delete(&self) -> bool {
        !self.deleting && (self.screen == Screen::Tidy || self.pop == Some(Pop::Tidy))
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
        // 「見る」から入った。このあと「もう一度保存し直す」を押しても
        // 自動再生で場面から離さない（監査 ux#10）。
        self.look_pause = true;
        self.t = at;
        self.emit(Effect::Seek(at));
        self.toast("枠の外の場面です・残すなら「もう一度保存し直す」で範囲を変更");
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
        let ready = recording::verified_rows(&self.recs);
        let items: Vec<_> = ready.iter().map(|&i| self.recs[i].removal()).collect();
        self.delete_sources(&items)
    }

    /// 選んだ録画の元のファイルを削除する。見せたあとで確認の内容が変わったもの・
    /// 確かめ終わっていないものは外す（fail-closed）。
    pub(crate) fn delete_sources(&mut self, chosen: &[(PathBuf, u64)]) -> bool {
        let paths: Vec<_> = recording::verified_rows(&self.recs)
            .into_iter()
            .map(|i| &self.recs[i])
            .filter(|r| r.blocking_attention().is_none() && chosen.contains(&r.removal()))
            .map(Rec::removal)
            .collect();
        if !self.may_delete() || paths.is_empty() {
            return false;
        }
        // 通知は Backend が削除を終えてから（controller が結果を数えて出す）。
        self.deleting = true;
        self.emit(Effect::Delete(paths));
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

    /// 案内の通知（アイコンなし）。
    pub fn toast(&mut self, text: &str) {
        self.show_toast(text, false);
    }

    /// 完了の通知（保存・削除など。緑の丸のチェック付き）。
    pub fn toast_done(&mut self, text: &str) {
        self.show_toast(text, true);
    }

    fn show_toast(&mut self, text: &str, done: bool) {
        self.toast_serial += 1;
        self.toast = Some(Toast {
            text: text.to_string(),
            shown_ms: self.now_ms,
            until_ms: self.now_ms + TOAST_MS,
            undo: false,
            serial: self.toast_serial,
            done,
        });
    }

    pub fn toggle_pop(&mut self, p: Pop) {
        self.pop = if self.pop == Some(p) { None } else { Some(p) };
        if self.pop == Some(Pop::Tidy) {
            self.pause();
            self.emit(Effect::PrepareTidy);
        }
    }

    /// 再生と確認を止める。
    fn pause(&mut self) {
        self.stop_preview();
        self.preview_at = None;
        self.set_normal_playback(false);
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
                // 削除のシートを開くときに止めた確認の再生を、続きから見られるようにする。
                if self.pop.take() == Some(Pop::Tidy)
                    && self.screen == Screen::Review
                    && self.rec().is_some_and(|r| r.status.is_todo())
                    && !self.is_confirmed()
                {
                    self.preview_at = Some(self.now_ms);
                }
                // Esc はごみ箱移動の 1 回目の押下も取り消す（監査 ux#12）。
                self.trash_armed = None;
                return;
            }
            Key::Undo => {
                self.undo();
                return;
            }
            Key::Redo => {
                self.redo();
                return;
            }
            Key::TakeBack => {
                self.take_back();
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
            Key::Save => self.press_save(),
            Key::Discard => self.put_aside(RecStatus::Deleted),
            Key::Hold => self.put_aside(RecStatus::Skipped),
            Key::Lengthen(secs) => self.lengthen(f64::from(secs)),
            Key::Enter => {
                let can_review = !saved
                    && self.ready
                    && self.blocked.is_none()
                    && self.preview.is_none()
                    && !self.is_confirmed();
                if self.open_failed {
                    // 開けなかった録画の開き直し。同じ行でも open_failed のときは通る。
                    if let Some(i) = self.cur {
                        self.open(i);
                    }
                } else if self.index_failed {
                    // 索引だけを作り直す（映像は開いたまま）。届いたら準備完了になる。
                    self.index_failed = false;
                    if let Some(r) = self.rec() {
                        let path = r.path.clone();
                        self.emit(Effect::RetryIndex(path));
                    }
                } else if saved {
                    self.go_next();
                } else if can_review {
                    // 確認が済んでいなければ確認再生を始める（止めたあとの再開も Enter）。
                    self.start_review(None);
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
            Key::Question | Key::Escape | Key::Undo | Key::Redo | Key::TakeBack => {}
        }
    }
}

impl Model {
    pub(crate) fn restore_preferences(&mut self, volume: u8, muted: bool, seconds: u32) {
        self.vol = volume.min(100);
        self.muted = muted;
        let keep = seconds.max(1);
        self.presets = if keep == 60 {
            vec![30, 60]
        } else {
            let mut p = vec![keep, 60];
            p.dedup();
            p
        };
    }
    pub(crate) fn change_directory(&mut self, label: Option<String>) {
        if label.is_none() {
            self.screen = Screen::Empty;
        }
        self.dir_label = label.unwrap_or_default();
        self.recs.clear();
        self.put_aside.clear();
        self.restoring.clear();
        self.cur = None;
    }
    /// ごみ箱に入れたことをすでに知らせてある（元に戻せる）。
    pub(crate) fn is_put_aside(&self, path: &std::path::Path) -> bool {
        self.put_aside.iter().any(|a| a.path == path)
    }
    /// ごみ箱に移せなかった。元に戻すものは無い。
    pub(crate) fn forget_put_aside(&mut self, path: &std::path::Path) {
        self.put_aside.retain(|a| !a.trash || a.path != path);
        self.restoring.retain(|a| a.path != path);
    }
    pub(crate) fn end_with_summary(&mut self) {
        self.ends_with_summary = true;
    }
    pub(crate) fn ends_with_summary(&self) -> bool {
        self.ends_with_summary
    }
    /// 通知の上にポインタがある間は消さない。
    pub(crate) fn hold_toast(&mut self, over: bool) {
        if let Some(t) = &mut self.toast {
            t.until_ms = if over {
                f64::INFINITY
            } else {
                self.now_ms + TOAST_LEAVE_MS
            };
        }
    }
    pub(crate) fn set_destination(&mut self, info: Option<(String, Option<String>)>) {
        (self.output_label, self.output_problem) =
            info.map_or((None, None), |(label, problem)| (Some(label), problem));
    }
    pub(crate) fn open_video(&mut self, fps: f64, label: String, blocked: Option<String>) {
        self.frame = 1.0 / fps.max(1.0);
        self.video_label = Some(label);
        self.blocked = blocked;
    }
    pub(crate) fn suggestion_finished(&mut self, done: bool) {
        self.sug_pending = !done;
    }
    pub(crate) fn set_timebase(&mut self, seconds: f64) {
        self.tick = seconds.abs().max(1e-9);
    }
    pub(crate) fn clear_toast(&mut self) {
        self.toast.take();
    }
    pub(crate) fn initialize_scene(&mut self, now: f64, pop: Option<Pop>) {
        self.now_ms = now.max(0.0);
        self.pop = pop;
    }
    pub(crate) fn with_preview_frame(mut self, at: Option<f64>) -> Self {
        self.preview_frozen_at = at;
        self
    }
}

#[cfg(test)]
pub(crate) mod tests;
