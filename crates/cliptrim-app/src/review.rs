//! 確認再生（ui-spec v4 §3.3）の手順と、再生位置による「最後まで見た」の判定。
//!
//! GPUI にもプレーヤーにも依存しない。[`Plan`] は 1 つの範囲をどう流すか（全編を等速で。
//! 端だけを動かしたときは始まり 3 秒と終わり 3 秒だけ）、[`Run`] はプレーヤーが報告した位置で
//! 区間を進め、飛ばした・戻った・止まったら中断する（C# 版 `ReviewCoordinator.OnPositionChanged`
//! と同じ考え方）。
//!
//! 位置は実再生では mpv の `time-pos` の通知（`observe_property`）または alhazen の映像 PTS、
//! デモ・試験では [`SimPlayer`]（同じ命令に従う模擬の時計）から来る。どちらでも [`Run`] は
//! 同じ規則で判定するが、実録画で位置を取れないときは模擬時計へ退避しない。
//!
//! 刻みの許容は素材から取る: 1 コマ（映像のフレーム間隔）と 1 tick（映像の time_base）。
//! 前進の上限は 1 秒（画面の描画ごとに間引いて読んでも誤検知しない幅）。

use crate::recording::{Effect, PlayerCmd, Range};

/// 端の確認再生で始まり・終わりを流す長さ（秒）。
pub const EDGE_S: f64 = 3.0;
/// これ以下の範囲は端だけの確認でも全編を流す（秒）。
pub const FULL_MAX_S: f64 = 20.0;
/// 位置が動かないまま、これだけ経ったら止まったとみなす（ms）。
pub const STALL_MS: f64 = 3000.0;
/// シーク直後などに位置を取れないまま、確認再生を失敗とみなすまでの猶予（ms）。
pub const POSITION_MISSING_GRACE_MS: f64 = 3000.0;
/// 区間の終わりの手前でこれだけ止まっていたら、終わりに着いたとみなす（ms）。
/// mpv は録画の末尾（`--keep-open`）で最後のフレームの位置に止まり、終わりの時刻には届かない。
pub const END_STALL_MS: f64 = 400.0;
/// 末尾で止まったときに「着いた」とみなせる残り（秒）。
pub const END_SLACK_S: f64 = 0.5;

/// 確認再生の段（進みの線 1〜3 本目）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Head,
    Middle,
    Tail,
}

impl Phase {
    fn line(self) -> usize {
        match self {
            Phase::Head => 0,
            Phase::Middle => 1,
            Phase::Tail => 2,
        }
    }
}

/// 流す 1 区間（秒。終わりは排他）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub phase: Phase,
    pub s: f64,
    pub e: f64,
}

/// 1 つの範囲の流し方。
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub range: Range,
    pub spans: Vec<Span>,
    /// 端の確認再生（始まりと終わりだけ。中ほどの線は即座に満たす）。
    pub edge_only: bool,
}

/// 進みの線の区切り（全編の確認再生で使う。30% / 50% / 20%）。
pub const STEPS: [(f64, f64); 3] = [(0.0, 0.3), (0.3, 0.8), (0.8, 1.0)];

impl Plan {
    pub fn new(range: Range, edge_only: bool) -> Self {
        let (s, e) = (range.s, range.e);
        let len = (e - s).max(0.0);
        let edge_only = edge_only && len > FULL_MAX_S;
        if !edge_only {
            // 全編を等速で流す。線は時間の割合（30% / 50% / 20%）で進める。
            return Self {
                range,
                spans: vec![Span {
                    phase: Phase::Head,
                    s,
                    e,
                }],
                edge_only: false,
            };
        }
        let head_end = (s + EDGE_S).min(e);
        let tail_start = (e - EDGE_S).max(head_end);
        Self {
            range,
            spans: vec![
                Span {
                    phase: Phase::Head,
                    s,
                    e: head_end,
                },
                Span {
                    phase: Phase::Tail,
                    s: tail_start,
                    e,
                },
            ],
            edge_only: true,
        }
    }

    /// 区間 `span` の位置 `t` での進みの線（0..1 × 3）。
    pub fn lines(&self, span: usize, t: f64) -> [f64; 3] {
        if !self.edge_only {
            let p = self.fraction(t);
            return STEPS.map(|(a, b)| ((p - a) / (b - a)).clamp(0.0, 1.0));
        }
        let mut out = [0.0, 1.0, 0.0];
        for (i, sp) in self.spans.iter().enumerate() {
            let v = if i < span {
                1.0
            } else if i == span {
                let len = sp.e - sp.s;
                if len <= 0.0 {
                    1.0
                } else {
                    ((t - sp.s) / len).clamp(0.0, 1.0)
                }
            } else {
                0.0
            };
            out[sp.phase.line()] = v;
        }
        out
    }

    /// 範囲の中の割合（線と文言に使う）。
    pub fn fraction(&self, t: f64) -> f64 {
        let len = self.range.len();
        if len <= 0.0 {
            1.0
        } else {
            ((t - self.range.s) / len).clamp(0.0, 1.0)
        }
    }

    /// 進みの割合 p（0..1。スクリーンショットの止め絵用）に当たる位置と区間。
    pub fn at_fraction(&self, p: f64) -> (usize, f64) {
        let p = p.clamp(0.0, 1.0);
        if !self.edge_only {
            return (0, self.range.s + self.range.len() * p);
        }
        // 端の確認再生は始まりと終わりだけ: 前半は始まり、後半は終わりの区間に置く。
        let i = if p < 0.5 { 0 } else { self.spans.len() - 1 };
        let sp = self.spans[i];
        let f = (if p < 0.5 { p } else { p - 0.5 }) * 2.0;
        (i, sp.s + (sp.e - sp.s) * f)
    }
}

/// 位置の判定に使う素材の刻み。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerance {
    /// 1 コマ（秒）。
    pub frame: f64,
    /// 映像の time_base の 1 tick（秒）。
    pub tick: f64,
}

impl Tolerance {
    /// 同じ位置とみなす幅。
    pub fn eps(&self) -> f64 {
        self.frame + self.tick
    }

    /// 位置を time_base の刻みにそろえる（mpv の秒は浮動小数の換算を経ている）。
    pub fn quantize(&self, t: f64) -> f64 {
        if self.tick > 0.0 {
            (t / self.tick).round() * self.tick
        } else {
            t
        }
    }
}

/// 中断の理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abort {
    /// 区間を飛ばした（前進が 1 秒を超えた）。
    Jumped,
    /// 再生位置が戻った。
    WentBack,
    /// 位置が動かなくなった（再生できない）。
    Stalled,
    /// 再生位置を取れない（エンジンの起動・open・初フレームが来ない）。
    Unavailable,
}

/// [`Run::on_position`] の結果。プレーヤーへの命令は呼び出し側が出す。
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// そのまま流す（位置を取り込んだ。シーク待ちのあいだの古い位置は取り込まない）。
    Continue,
    /// 次の区間へ。そこへ飛んでから流す（端の確認再生の終わり）。
    Next { seek: f64 },
    /// 範囲を最後まで流した。
    Done,
    /// 確認にならなかった（済みにしない）。
    Abort(Abort),
}

/// 1 つの範囲の確認再生の進行。
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub plan: Plan,
    /// 録画の末尾だけに停止時の猶予を適用する。長さが不明なら適用しない。
    source_duration: Option<f64>,
    span_started_ms: f64,
    pub span: usize,
    /// シークを頼み、位置が届くのを待っている（届くまでの位置は古いので判定しない）。
    pub awaiting: Option<f64>,
    /// 最後に取り込んだ位置。
    pub t: f64,
    /// 位置が最後に動いた時刻（ms）。
    pub moved_ms: f64,
    /// スクリーンショット用に進みを止めた（再生しない）。
    pub frozen: Option<f64>,
}

impl Run {
    pub fn range(&self) -> Range {
        self.plan.range
    }
    pub fn freeze(&mut self, p: f64) -> f64 {
        self.frozen = Some(p);
        self.plan.at_fraction(p).1
    }
    pub fn progress(&self) -> f64 {
        self.frozen.unwrap_or_else(|| self.plan.fraction(self.t))
    }
    pub fn is_frozen(&self) -> bool {
        self.frozen.is_some()
    }

    pub fn for_recording(plan: Plan, now_ms: f64, duration: f64) -> Self {
        Self {
            source_duration: Some(duration),
            ..Self::start(plan, now_ms)
        }
    }

    /// 始める。呼び出し側は `seek(first.s)`・`play` を出す。
    pub fn start(plan: Plan, now_ms: f64) -> Self {
        let s = plan.spans[0].s;
        Self {
            plan,
            source_duration: None,
            span_started_ms: now_ms,
            span: 0,
            awaiting: Some(s),
            t: s,
            moved_ms: now_ms,
            frozen: None,
        }
    }

    pub fn current(&self) -> Span {
        self.plan.spans[self.span.min(self.plan.spans.len() - 1)]
    }

    /// いまの段（文言に使う）。
    pub fn phase(&self) -> Phase {
        self.current().phase
    }

    /// 進みの線。
    pub fn lines(&self) -> [f64; 3] {
        if let Some(p) = self.frozen {
            let (i, t) = self.plan.at_fraction(p);
            return self.plan.lines(i, t);
        }
        self.plan.lines(self.span, self.t)
    }

    /// 位置を取れなかった。シーク直後の猶予の間は待ち、長引けば確認失敗にする。
    pub fn on_missing_position(&self, now_ms: f64) -> Step {
        if self.frozen.is_some() {
            return Step::Continue;
        }
        if (now_ms - self.moved_ms).max(0.0) >= POSITION_MISSING_GRACE_MS {
            Step::Abort(Abort::Unavailable)
        } else {
            Step::Continue
        }
    }

    /// プレーヤーが報告した位置を取り込む。
    pub fn on_position(&mut self, t: f64, now_ms: f64, tol: Tolerance) -> Step {
        if self.frozen.is_some() {
            return Step::Continue;
        }
        let t = tol.quantize(t);
        let eps = tol.eps();
        let sp = self.current();
        // 等速の再生で 1 回の報告が進みうる上限。これを超える前進は飛ばしたとみなす。
        let max_step = 1.0;
        if !t.is_finite() {
            return Step::Abort(Abort::Unavailable);
        }
        // 1 秒未満の飛びを繰り返しても等速再生とは認めない。
        let elapsed = (now_ms - self.span_started_ms).max(0.0) / 1000.0;
        let ahead = t - sp.s > elapsed + eps.max(0.1);
        if let Some(target) = self.awaiting {
            // シークが届いた位置だけを受け取る。届かないまま止まっていたら中断。
            if !ahead && t >= target - eps && t <= target + max_step && t < sp.e - eps {
                self.awaiting = None;
                self.t = t;
                self.moved_ms = now_ms;
            } else if now_ms - self.moved_ms >= STALL_MS {
                return Step::Abort(Abort::Stalled);
            } else {
                return Step::Continue;
            }
        } else {
            let step = t - self.t;
            if t < sp.s - eps || step < -eps {
                return Step::Abort(Abort::WentBack);
            }
            if step > max_step || ahead {
                return Step::Abort(Abort::Jumped);
            }
            if step > 1e-9 {
                self.t = t;
                self.moved_ms = now_ms;
            } else {
                let still = now_ms - self.moved_ms;
                let near_end = self
                    .source_duration
                    .is_some_and(|d| (d - sp.e).abs() <= eps)
                    && self.t > sp.s + eps
                    && sp.e - self.t <= END_SLACK_S;
                if !(near_end && still >= END_STALL_MS) {
                    if still >= STALL_MS {
                        return Step::Abort(Abort::Stalled);
                    }
                    return Step::Continue;
                }
                // 録画の末尾で止まった（最後のフレーム）。終わりに着いたとみなす。
                self.t = sp.e;
            }
        }
        if self.t < sp.e - eps {
            return Step::Continue;
        }
        // 区間の終わりに着いた。
        if self.span + 1 >= self.plan.spans.len() {
            self.t = self.t.max(sp.e);
            return Step::Done;
        }
        self.span += 1;
        self.span_started_ms = now_ms;
        let next = self.current();
        self.moved_ms = now_ms;
        // 次の区間は離れている（端の確認再生の終わり）: 始まりへ正確に飛んでから流す。
        self.awaiting = Some(next.s);
        self.t = next.s;
        Step::Next { seek: next.s }
    }
}

/// プレーヤーが無いとき（FakeBackend の合成の映像・試験）の模擬の再生。
/// mpv と同じ命令（シーク・再生 / 停止）に従い、時間で位置を進める。
#[derive(Debug, Clone, PartialEq)]
pub struct SimPlayer {
    pub t: f64,
    pub playing: bool,
    /// 録画の長さ（末尾で止まる。不明なら止めない）。
    pub dur: Option<f64>,
}

impl Default for SimPlayer {
    fn default() -> Self {
        Self {
            t: 0.0,
            playing: false,
            dur: None,
        }
    }
}

impl SimPlayer {
    pub fn seek(&mut self, t: f64) {
        self.t = t.max(0.0);
        if let Some(d) = self.dur {
            self.t = self.t.min(d);
        }
    }

    /// Model の作用のうち、プレーヤーへの命令だけを受ける（試験用。画面は `PlayerCmd` 経由）。
    pub fn on_effect(&mut self, e: &Effect) {
        match e {
            Effect::Seek(t) => self.seek(*t),
            Effect::Play(p) => self.playing = *p,
            _ => {}
        }
    }

    /// プレーヤーへの命令を受ける（mpv と同じ口）。
    pub fn on_cmd(&mut self, c: &PlayerCmd) {
        match c {
            PlayerCmd::Load(_) | PlayerCmd::Unload => {
                self.playing = false;
                self.t = 0.0;
            }
            PlayerCmd::Reload => {}
            PlayerCmd::Seek(t) => self.seek(*t),
            PlayerCmd::Play(p) => self.playing = *p,
            PlayerCmd::Volume { .. } => {}
        }
    }

    pub fn advance(&mut self, dt_s: f64) {
        if !self.playing {
            return;
        }
        self.t += dt_s.max(0.0);
        if let Some(d) = self.dur
            && self.t >= d
        {
            self.t = d;
            self.playing = false;
        }
    }
}

/// 録画全体の確認の進み（0..1）。複数の範囲は長さで重みをつける。
pub(crate) fn overall_progress(ranges: &[Range], run: Option<&Run>, confirmed: &[Range]) -> f64 {
    let total: f64 = ranges.iter().map(Range::len).sum();
    if total <= 0.0 {
        return 0.0;
    }
    let seen: f64 = ranges
        .iter()
        .map(|x| match run {
            Some(run) if run.range() == *x => x.len() * run.progress(),
            _ if confirmed.contains(x) => x.len(),
            _ => 0.0,
        })
        .sum();
    (seen / total).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOL: Tolerance = Tolerance {
        frame: 1.0 / 120.0,
        tick: 1.0 / 15360.0,
    };

    /// 計画を模擬の再生で流し、出た段と最終結果を返す。
    fn play_through(plan: Plan, jump_at: Option<(f64, f64)>) -> (Vec<Phase>, Step, f64) {
        let mut sim = SimPlayer::default();
        let mut run = Run::start(plan, 0.0);
        let first = run.current();
        sim.seek(first.s);
        sim.playing = true;
        let mut seen = vec![first.phase];
        let mut now = 0.0;
        let mut jumped = false;
        loop {
            now += 16.0;
            sim.advance(0.016);
            if let Some((at, to)) = jump_at
                && !jumped
                && sim.t >= at
            {
                sim.seek(to);
                jumped = true;
            }
            match run.on_position(sim.t, now, TOL) {
                Step::Continue => {}
                Step::Next { seek } => {
                    sim.seek(seek);
                    seen.push(run.phase());
                }
                other => return (seen, other, now),
            }
            assert!(now < 120_000.0, "終わらない");
        }
    }

    #[test]
    fn full_check_plays_everything_at_normal_speed() {
        // 長さにかかわらず 1 区間を等速で流す（早送りはしない）。
        for (s, e) in [(100.0, 140.0), (10.0, 25.0)] {
            let plan = Plan::new(Range::new(s, e), false);
            assert_eq!(plan.spans.len(), 1);
            assert_eq!((plan.spans[0].s, plan.spans[0].e), (s, e));
            let (seen, end, ms) = play_through(plan.clone(), None);
            assert_eq!(seen, vec![Phase::Head]);
            assert_eq!(end, Step::Done);
            assert!((ms / 1000.0 - (e - s)).abs() < 0.1, "{ms}");
        }
        // 線は時間の割合（30 / 50 / 20）。
        let plan = Plan::new(Range::new(10.0, 25.0), false);
        let l = plan.lines(0, 10.0 + 15.0 * 0.55);
        assert!(
            l[0] == 1.0 && (l[1] - 0.5).abs() < 1e-9 && l[2] == 0.0,
            "{l:?}"
        );
        // 端だけを動かしても短い範囲は全編。
        assert!(!Plan::new(Range::new(10.0, 25.0), true).edge_only);
    }

    #[test]
    fn edge_check_plays_head_and_tail_only() {
        let plan = Plan::new(Range::new(0.0, 60.0), true);
        assert_eq!(plan.spans.len(), 2);
        assert_eq!(
            plan.lines(0, 1.5),
            [0.5, 1.0, 0.0],
            "中ほどの線は即座に満たす"
        );
        let (seen, end, ms) = play_through(plan, None);
        assert_eq!(seen, vec![Phase::Head, Phase::Tail]);
        assert_eq!(end, Step::Done);
        assert!((ms / 1000.0 - 6.0).abs() < 0.1);
    }

    #[test]
    fn skipping_ahead_is_not_a_review() {
        // 途中で 20 秒先へ飛んだ（等速の 1 回の前進は 1 秒まで）。
        let plan = Plan::new(Range::new(0.0, 60.0), false);
        let (_, end, _) = play_through(plan, Some((10.0, 30.0)));
        assert_eq!(end, Step::Abort(Abort::Jumped));
    }

    #[test]
    fn going_back_is_not_a_review() {
        let plan = Plan::new(Range::new(0.0, 60.0), false);
        let (_, end, _) = play_through(plan, Some((10.0, 5.0)));
        assert_eq!(end, Step::Abort(Abort::WentBack));
    }

    #[test]
    fn stale_positions_before_seek_are_ignored_and_stall_aborts() {
        let plan = Plan::new(Range::new(50.0, 100.0), false);
        let mut run = Run::start(plan, 0.0);
        // シークが届く前の古い位置（録画の先頭）は判定しない。
        assert_eq!(run.on_position(0.0, 16.0, TOL), Step::Continue);
        assert!(run.awaiting.is_some());
        assert_eq!(run.on_position(50.0, 32.0, TOL), Step::Continue);
        assert!(run.awaiting.is_none());
        // 位置が動かないまま 3 秒（区間の途中）→ 中断。
        assert_eq!(run.on_position(50.0, 1000.0, TOL), Step::Continue);
        assert_eq!(
            run.on_position(50.0, 32.0 + STALL_MS, TOL),
            Step::Abort(Abort::Stalled)
        );
    }

    #[test]
    fn missing_position_has_seek_grace_then_aborts() {
        let plan = Plan::new(Range::new(50.0, 100.0), false);
        let run = Run::start(plan, 1_000.0);
        assert_eq!(
            run.on_missing_position(1_000.0 + POSITION_MISSING_GRACE_MS - 1.0),
            Step::Continue,
            "シーク直後の一時的な未取得では中断しない"
        );
        assert_eq!(
            run.on_missing_position(1_000.0 + POSITION_MISSING_GRACE_MS),
            Step::Abort(Abort::Unavailable)
        );
    }

    #[test]
    fn stale_end_or_stationary_start_cannot_approve_a_short_cut() {
        let mut run = Run::start(Plan::new(Range::new(1.0, 1.4), false), 0.0);
        run.source_duration = Some(1.4);
        assert_eq!(run.on_position(1.4, 16.0, TOL), Step::Continue);
        assert!(run.awaiting.is_some());
        assert_eq!(run.on_position(1.0, 32.0, TOL), Step::Continue);
        assert_eq!(
            run.on_position(1.0, 32.0 + STALL_MS, TOL),
            Step::Abort(Abort::Stalled)
        );
    }

    #[test]
    fn stopping_before_an_interior_cut_is_not_eof() {
        let mut run = Run::start(Plan::new(Range::new(1.0, 1.4), false), 0.0);
        run.source_duration = Some(10.0);
        assert_eq!(run.on_position(1.0, 0.0, TOL), Step::Continue);
        assert_eq!(run.on_position(1.2, 200.0, TOL), Step::Continue);
        assert_eq!(
            run.on_position(1.2, 200.0 + STALL_MS, TOL),
            Step::Abort(Abort::Stalled)
        );
    }

    #[test]
    fn subsecond_jump_cannot_finish_a_preview_in_one_tick() {
        let mut run = Run::start(Plan::new(Range::new(1.0, 1.8), false), 0.0);
        assert_eq!(run.on_position(1.0, 0.0, TOL), Step::Continue);
        assert_eq!(run.on_position(1.8, 16.0, TOL), Step::Abort(Abort::Jumped));
    }

    #[test]
    fn stopping_at_end_of_file_counts_as_reaching_the_end() {
        // 録画の末尾 179.0 で終わる範囲。mpv は最後のフレーム（終わりの 1 コマ手前より前）で止まる。
        let plan = Plan::new(Range::new(170.0, 179.0), false);
        let mut run = Run::start(plan, 0.0);
        run.source_duration = Some(179.0);
        let mut now = 0.0;
        let mut t = 170.0;
        while t < 178.9 {
            assert_eq!(run.on_position(t, now, TOL), Step::Continue);
            t += 0.1;
            now += 100.0;
        }
        let last = now;
        assert_eq!(run.on_position(178.9, last, TOL), Step::Continue);
        assert_eq!(run.on_position(178.9, last + 200.0, TOL), Step::Continue);
        assert_eq!(run.on_position(178.9, last + END_STALL_MS, TOL), Step::Done);
    }

    #[test]
    fn tolerance_comes_from_the_source() {
        // time_base 1/90000 の素材でも 1/15360 の素材でも、1 コマの手前で終わりに着く。
        for tick in [1.0 / 90000.0, 1.0 / 15360.0, 1.0 / 1000.0] {
            let tol = Tolerance {
                frame: 1.0 / 60.0,
                tick,
            };
            let mut run = Run::start(Plan::new(Range::new(0.0, 10.0), false), 0.0);
            let mut t = 0.0;
            let mut now = 0.0;
            while t < 10.0 - 2.0 / 60.0 {
                assert_eq!(run.on_position(t, now, tol), Step::Continue, "{t}");
                t += 1.0 / 60.0;
                now += 1000.0 / 60.0;
            }
            assert_eq!(run.on_position(10.0 - 1.0 / 60.0, now, tol), Step::Done);
        }
    }

    #[test]
    fn frozen_fraction_maps_into_the_range() {
        // 全編の確認再生では範囲の中の割合の位置。
        let plan = Plan::new(Range::new(0.0, 60.0), false);
        assert_eq!(plan.at_fraction(0.5), (0, 30.0));
        // 端の確認再生では前半は始まり、後半は終わりの区間。
        let plan = Plan::new(Range::new(0.0, 60.0), true);
        assert_eq!(plan.at_fraction(0.1).0, 0);
        assert_eq!(plan.at_fraction(0.9).0, 1);
        let (_, t) = plan.at_fraction(1.0);
        assert_eq!(t, 60.0);
    }
}
