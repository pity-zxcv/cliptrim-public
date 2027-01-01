use crate::model::*;
use crate::recording;
impl Model {
    pub(crate) fn find_recording_mut(&mut self, path: &std::path::Path) -> Option<&mut Rec> {
        self.recs.iter_mut().find(|r| r.path == path)
    }
    pub(crate) fn find_recording(&self, path: &std::path::Path) -> Option<&Rec> {
        self.recs.iter().find(|r| r.path == path)
    }
    /// 保存したが、クリップをまだ確かめ終えていない録画。
    pub(crate) fn unverified_saved(&self) -> impl Iterator<Item = &std::path::Path> {
        self.recs
            .iter()
            .filter(|r| r.status == RecStatus::Saved && !r.verified)
            .map(|r| r.path.as_path())
    }
    pub(crate) fn recording(&self, index: usize) -> &Rec {
        &self.recs[index]
    }
    pub(crate) fn notification(&self) -> Option<Toast> {
        self.toast.clone()
    }
    pub(crate) fn active_review(&self) -> Option<(Range, usize)> {
        self.preview.as_ref().map(|run| (run.range(), run.span))
    }

    /// 「これから」（未処理・保存できなかった → スキップ → 録画中の順）。
    pub fn todo_indices(&self) -> Vec<usize> {
        recording::todo_order(&self.recs)
    }

    /// 片付けの対象（保存済み）。
    pub fn tidy_rows(&self) -> Vec<usize> {
        recording::saved_rows(&self.recs)
    }

    /// 削除できるもの: 強検証済み（確認中は除く）。
    pub fn tidy_ready(&self) -> Vec<usize> {
        recording::verified_rows(&self.recs)
    }

    /// 枠の外の盛り上がりが未確認のものがある（削除のゲート）。
    pub fn tidy_blocked(&self) -> usize {
        recording::blocked_rows(&self.recs)
    }

    /// 「保存済み」。
    pub fn saved_indices(&self) -> Vec<usize> {
        (0..self.recs.len())
            .filter(|&i| self.recs[i].status.is_saved())
            .collect()
    }

    /// 進み具合（済み / 全体。録画中と削除済みは数えない）。
    /// 済みは成功したものだけ: 書き出し中はまだ失敗し得るので数えない。
    pub fn progress(&self) -> (usize, usize) {
        let done = self
            .recs
            .iter()
            .filter(|r| r.status == RecStatus::Saved)
            .count();
        let total = self
            .recs
            .iter()
            .filter(|r| !matches!(r.status, RecStatus::Live | RecStatus::Deleted))
            .count();
        (done, total)
    }

    /// 強検証に失敗した保存済みの本数（サイドバーで理由を伝える）。
    pub fn verification_failed_count(&self) -> usize {
        self.recs
            .iter()
            .filter(|r| r.status == RecStatus::Saved && r.verification_failed)
            .count()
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
    /// 時刻 → x。
    pub fn x_of(&self, t: f64, width: f32) -> f32 {
        let d = self.dur();
        if d <= 0.0 {
            return 0.0;
        }
        (t / d) as f32 * width
    }

    /// 一覧の行に「提案を計算中」を出す（先回りで計算中か、開いている録画の提案を待っている）。
    pub fn row_preparing(&self, i: usize) -> bool {
        let Some(r) = self.recs.get(i) else {
            return false;
        };
        r.status == RecStatus::Todo
            && r.sug.is_none()
            && (r.preparing || (self.cur == Some(i) && self.sug_pending))
    }

    /// 中央の文言（`statusTxt`）。
    pub fn status_text(&self) -> &'static str {
        let Some(r) = self.rec() else { return "" };
        if self.is_open_failed() {
            return "録画を開けません・Enter で開き直す";
        }
        if r.status == RecStatus::Exporting {
            // まだ失敗し得る。「保存済み」とは言わない。
            return "保存中…";
        }
        if r.status.is_saved() {
            return "保存済み";
        }
        if self.blocked.is_some() {
            return "この録画は保存できません";
        }
        if self.is_index_failed() {
            return "録画を準備できません・Enter で再試行";
        }
        if !self.ready {
            return "準備しています";
        }
        match &self.preview {
            Some(run) => {
                // 全編を等速で流す。文言は進みの線と同じ区切り（30% / 50% / 20%）。
                let p = run.progress();
                if p < 0.3 {
                    "始まりを再生中"
                } else if p < 0.8 {
                    "中ほどを再生中"
                } else {
                    "終わりを再生中"
                }
            }
            None if self.save_state().stuck => "再生できません・Enter で再試行",
            None if self.sel_confirmed() => "確かめました",
            None => "再生して確かめます",
        }
    }

    /// プリセットが押された状態か（`presetOn`）。
    pub fn preset_on(&self, p: Preset) -> bool {
        let Some(r) = self.rec() else { return false };
        let Some(x) = r.selected() else { return false };
        let tail = (x.e - r.dur).abs() < 0.01;
        match p {
            // その秒数を押したときに吸着する位置と同じ（キーフレームが粗い素材でも押下が出る）。
            Preset::Last(v) => {
                tail && ((x.s
                    - crate::presentation::snap::before_or_at(&self.boundaries, r.dur - v as f64))
                .abs()
                    < 0.01
                    || (x.len() - v as f64).abs() < 1.5)
            }
            Preset::Suggestion => {
                !self.manual && r.sug.is_some_and(|s| (x.s - s.s).abs() < 0.01) && tail
            }
        }
    }

    pub(crate) fn index_of(&self, path: &std::path::Path) -> Option<usize> {
        self.recs.iter().position(|r| r.path == path)
    }

    pub(crate) fn has_recordings(&self) -> bool {
        !self.recs.is_empty()
    }

    pub(crate) fn count_of(&self, status: RecStatus) -> usize {
        self.recs.iter().filter(|r| r.status == status).count()
    }

    /// まだ確かめていない録画の本数（保留・録画中は数えない）。
    pub(crate) fn waiting(&self) -> usize {
        self.count_of(RecStatus::Todo) + self.count_of(RecStatus::Failed)
    }

    /// いま削除できる元の録画の大きさの合計。
    pub(crate) fn clear_bytes(&self) -> i64 {
        let clear = self.recs.iter().filter(|r| r.is_clear());
        clear.map(|r| r.freed_bytes()).sum::<f64>().round() as i64
    }

    pub(crate) fn can_trim(&self) -> bool {
        self.ready && self.blocked.is_none()
    }

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn hovering(&self) -> bool {
        self.hover.is_some()
    }

    pub(crate) fn has_popup(&self) -> bool {
        self.pop.is_some()
    }

    pub(crate) fn has_toast(&self) -> bool {
        self.toast.is_some()
    }

    pub(crate) fn reviewing(&self) -> bool {
        self.preview.is_some()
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
