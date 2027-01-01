use std::path::PathBuf;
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
    pub(crate) fn overlaps(&self, s: f64, e: f64) -> bool {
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
    /// スキップした（「これから」の末尾に「スキップ」の印で残る）。
    Skipped,
    /// 保存できなかった（「これから」に戻り「保存できませんでした」）。
    Failed,
}

impl RecStatus {
    pub fn is_saved(self) -> bool {
        matches!(self, RecStatus::Saved | RecStatus::Exporting)
    }
    /// 編集して保存できる（これから・スキップ・保存できなかった）。
    pub fn is_todo(self) -> bool {
        matches!(
            self,
            RecStatus::Todo | RecStatus::Skipped | RecStatus::Failed
        )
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
    pub last_write_ticks: i64,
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
    /// 強検証が失敗した（「確認中…」でも「問題なし」でもない。元の録画は残る）。
    pub verification_failed: bool,
    /// まとめて削除に失敗した理由（短いものだけ）。片付けの行に残す（監査 ux#11）。
    pub delete_error: Option<String>,
    /// 保存に失敗した理由（短いものだけ）。一覧の行に残す（監査 ux#20）。
    pub save_error: Option<String>,
    pub attention: Vec<Attention>,
    /// 合成の映像・サムネイルのシード。
    pub seed: u32,
    /// Backend が索引から見積もった容量（残す, 減る）。無ければ長さの割合で代用する。
    pub est: Option<(f64, f64)>,
    /// 照合の世代（片付けで削除を頼むときに渡す）。
    pub verify_gen: u64,
    /// 保存済みを「もう一度保存し直す」で開き直した（Backend の古い「保存済み」で戻さない）。
    pub reopened: bool,
    /// 提案を計算中（Backend の `RecordingState::Preparing`。一覧の行に「提案を計算中」）。
    pub preparing: bool,
}

/// 一覧の差し替えで、同じ録画にだけ画面側の進捗を引き継ぐ。
pub(crate) fn merge_rows(previous: &[Rec], rows: &mut [Rec]) {
    for new in rows {
        let Some(old) = previous
            .iter()
            .find(|o| o.path == new.path && o.file_key() == new.file_key())
        else {
            continue;
        };
        if new.status == RecStatus::Todo
            && (old.status.is_saved() || old.status == RecStatus::Skipped)
        {
            new.status = old.status;
        }
        if old.reopened && new.status == RecStatus::Saved {
            new.status = old.status;
            new.reopened = true;
        }
        if new.est.is_none() && new.status.is_todo() {
            new.est = old.est;
        }
        if (new.status.is_todo() && !old.ranges.is_empty())
            || (new.status.is_saved() && new.ranges.is_empty())
        {
            new.ranges.clone_from(&old.ranges);
            new.sel = old.sel.min(new.ranges.len().saturating_sub(1));
        }
        for a in &mut new.attention {
            a.dismissed |= old
                .attention
                .iter()
                .any(|o| o.dismissed && (o.at - a.at).abs() < 1e-6);
        }
    }
}

pub(crate) fn empty_reason(rows: &[Rec]) -> Option<&'static str> {
    let mut visible = rows
        .iter()
        .filter(|r| r.status != RecStatus::Deleted)
        .peekable();
    if visible.peek().is_none() {
        return Some("リプレイがありません");
    }
    visible
        .all(|r| r.status == RecStatus::Live)
        .then_some("録画が終わると開けます")
}

impl Rec {
    pub(crate) fn file_key(&self) -> (i64, i64) {
        (self.size, self.last_write_ticks)
    }

    pub fn keep_len(&self) -> f64 {
        self.ranges.iter().map(Range::len).sum()
    }
    pub fn keep_bytes(&self) -> f64 {
        if let Some((kept, _)) = self.est {
            return kept;
        }
        if self.dur <= 0.0 {
            return 0.0;
        }
        self.keep_len() / self.dur * self.size as f64
    }
    pub fn freed_bytes(&self) -> f64 {
        if let Some((_, freed)) = self.est {
            return freed;
        }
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
    /// 「11/7 15:19」。名前から日時を読めなければ名前のまま。
    pub(crate) fn when(&self) -> String {
        let title = self.title();
        let parts = title.rsplit_once(' ').and_then(|(head, time)| {
            let date = head.rsplit(' ').next()?;
            let mut d = date.splitn(3, '-').skip(1).map(str::parse::<u32>);
            let mut t = time.splitn(3, '-');
            Some((
                d.next()?.ok()?,
                d.next()?.ok()?,
                t.next()?.parse::<u32>().ok()?,
                t.next()?,
            ))
        });
        match parts {
            Some((month, day, hour, minute)) => format!("{month}/{day} {hour}:{minute}"),
            None => title,
        }
    }
    /// 元の録画を削除できる（保存した動画を確かめ、保存しない部分の大きな音も見た）。
    pub(crate) fn is_clear(&self) -> bool {
        self.status == RecStatus::Saved && self.verified && self.blocking_attention().is_none()
    }
    /// 「最後の38秒」「10秒」「2か所 43秒」。
    pub(crate) fn keep_label(&self) -> String {
        let secs = self.keep_len().round() as i64;
        match self.ranges.as_slice() {
            [x] if x.e >= self.dur - 0.05 => format!("最後の{secs}秒"),
            [_] => format!("{secs}秒"),
            all => format!("{}か所 {secs}秒", all.len()),
        }
    }
    /// 終わりの画面の 1 行。
    pub(crate) fn outcome(&self) -> String {
        match self.status {
            RecStatus::Saved => format!("{}を保存", self.keep_label()),
            RecStatus::Exporting => "保存中".into(),
            RecStatus::Failed => "保存できませんでした".into(),
            RecStatus::Skipped => "保留".into(),
            _ => "未確認".into(),
        }
    }
    /// 削除を頼むときに渡すもの（録画と、見せた照合の世代）。
    pub(crate) fn removal(&self) -> (PathBuf, u64) {
        (self.path.clone(), self.verify_gen)
    }
    /// 枠の外の盛り上がりで、まだ確認していないもの。
    pub fn blocking_attention(&self) -> Option<&Attention> {
        self.attention.iter().find(|a| !a.dismissed)
    }
    pub(crate) fn sort_ranges(&mut self) {
        let sel = self.selected();
        self.ranges.sort_by(|a, b| a.s.total_cmp(&b.s));
        if let Some(sel) = sel {
            self.sel = self.ranges.iter().position(|r| *r == sel).unwrap_or(0);
        }
    }
}
// ---- 一覧の並びと、削除できるものの選び方 ----

fn pick(recs: &[Rec], want: impl Fn(&Rec) -> bool) -> impl Iterator<Item = usize> {
    recs.iter()
        .enumerate()
        .filter(move |(_, r)| want(r))
        .map(|(i, _)| i)
}

/// 「これから」（未処理・保存できなかった → スキップ → 録画中の順）。
pub(crate) fn todo_order(recs: &[Rec]) -> Vec<usize> {
    let open = |r: &Rec| matches!(r.status, RecStatus::Todo | RecStatus::Failed);
    pick(recs, open)
        .chain(pick(recs, |r| r.status == RecStatus::Skipped))
        .chain(pick(recs, |r| r.status == RecStatus::Live))
        .collect()
}

/// 片付けの対象（保存済み）。
pub(crate) fn saved_rows(recs: &[Rec]) -> Vec<usize> {
    pick(recs, |r| r.status == RecStatus::Saved).collect()
}

/// 保存した動画を確かめ終わったもの。
pub(crate) fn verified_rows(recs: &[Rec]) -> Vec<usize> {
    pick(recs, |r| r.status == RecStatus::Saved && r.verified).collect()
}

/// 保存しない部分の盛り上がりが未確認のもの（削除のゲート）。
pub(crate) fn blocked_rows(recs: &[Rec]) -> usize {
    pick(recs, |r| {
        r.status == RecStatus::Saved && r.verified && r.blocking_attention().is_some()
    })
    .count()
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
    /// 再生に失敗したあとの確認再生で、プレーヤーだけを開き直す。
    ReloadPlayer,
    /// 索引づくりに失敗したあとの Enter で、索引だけを作り直す（映像は開いたまま）。
    RetryIndex(PathBuf),
    /// 片付け画面に入った（強検証・サムネイルを始める）。
    EnterTidy,
    /// 枠の外の盛り上がりを「不要」にした。
    DismissAttention { path: PathBuf, at: f64 },
    /// 元の録画を削除する（強検証済み・確認ゲートを通ったものだけ）。画面が見せた照合の世代を添える。
    Delete(Vec<(PathBuf, u64)>),
    /// スキップした（今は保存しない。学習には記録しない）。
    Skip(PathBuf),
    /// スキップをやめる（元に戻す）。
    Unskip(PathBuf),
    /// ごみ箱から元に戻す。
    Untrash(PathBuf),
    /// 削除できるかを確かめ始める（一覧を開いた。映像は開いたまま）。
    PrepareTidy,
    /// 元の録画をごみ箱に移す（いらないと決めた。保存・照合は要らない）。
    Trash(PathBuf),
    /// 範囲が変わった（Backend に容量を見積もり直してもらう）。
    RangesChanged,
}
/// プレーヤー（mpv または合成の映像）へ渡す作用。
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCmd {
    Load(PathBuf),
    /// 再生に失敗したあとの再試行で、同じ録画を開き直す。
    Reload,
    Seek(f64),
    Play(bool),
    Volume {
        percent: u8,
        muted: bool,
    },
    /// 読み込んでいる録画を閉じる（元の録画を削除する前。自分のハンドルが削除を塞がないように）。
    Unload,
}
