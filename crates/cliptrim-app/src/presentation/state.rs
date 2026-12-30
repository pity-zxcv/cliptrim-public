use crate::recording::{Range, RecStatus};
use std::path::PathBuf;

// ---- 定数 ----

/// 録画を開いてから確認再生を始めるまで（`setTimeout(autoPreview, 400)`）。
pub const PREVIEW_DELAY_MS: f64 = 400.0;
/// 通知の表示時間。
pub const TOAST_MS: f64 = 2400.0;
/// 「元に戻す」の付いた通知の表示時間と、ポインタが離れてから消えるまで。
pub const UNDO_TOAST_MS: f64 = 5000.0;
pub const TOAST_LEAVE_MS: f64 = 2000.0;
/// 「削除」を押してから「ごみ箱に移す」に変わっている時間。この間にもう一度押すと実行される。
pub const TRASH_ARM_MS: f64 = 4000.0;
/// 索引ができたあと、提案を待つ上限（ms）。提案が遅れたら「最後の N 秒」で確認再生を始め、
/// あとから提案が来たら（まだ触っていなければ）提案へ置き換えて流し直す（学習は fail-open）。
pub const SUGGESTION_WAIT_MS: f64 = 2500.0;
/// 元に戻す（Ctrl+Z）の段数。録画を移ると消える（ui-spec v4 §13.1-8）。
pub const UNDO_LIMIT: usize = 50;
/// 枠本体のドラッグを始めるしきい値（px）。
pub const DRAG_THRESHOLD_PX: f32 = 3.0;
/// 既定のフレームレート（←→ の 1 コマ）。録画の情報が来たら置き換える。
pub const DEFAULT_FPS: f64 = 240.0;
/// 通常再生で位置がこれだけ動かなければ止める（ms。末尾・読めない録画）。
pub const PLAY_STALL_MS: f64 = 1500.0;
/// 音量の既定（消音から戻すときの値）。
pub const DEFAULT_VOLUME: u8 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// フォルダー未選択。
    Empty,
    /// 提案を確かめる（確認済み＝ready もここ。`preview` と `confirmed` で区別）。
    Review,
    /// 片付け（元の録画の削除）。
    Tidy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pop {
    Learn,
    Keys,
    /// 録画の一覧（ガラスの画面）。
    List,
    /// 元の録画の削除（ガラスの画面）。
    Tidy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub text: String,
    pub shown_ms: f64,
    /// 消える時刻。
    pub until_ms: f64,
    /// 「元に戻す」を付ける。
    pub undo: bool,
    /// 同じ文言を続けて出しても出直しが分かるように通し番号を持つ。
    pub serial: u64,
    /// 完了の通知（保存・削除など）。チェックの丸はこれだけに付ける（ui-spec v4 §13.1-16）。
    pub done: bool,
}

/// ごみ箱か保留にした録画（元に戻すための控え）。
#[derive(Debug, Clone, PartialEq)]
pub struct PutAside {
    pub path: PathBuf,
    pub key: (i64, i64),
    pub trash: bool,
    pub edit: Option<Snap>,
    pub before: RecStatus,
}

/// 元に戻す 1 段（範囲の編集の前の状態）。
#[derive(Debug, Clone, PartialEq)]
pub struct Snap {
    pub ranges: Vec<Range>,
    pub sel: usize,
    pub manual: bool,
}

/// 保存に失敗した録画の、依頼時点の編集（監査 ux#5）。
/// 失敗した同じ実体（パス・サイズ・更新時刻が一致）へだけ復元する。
#[derive(Debug, Clone, PartialEq)]
pub struct FailedAttempt {
    pub path: PathBuf,
    pub key: (i64, i64),
    pub edit: Snap,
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
    /// 保存する。確認が済んでいなければ、済んだ後の保存を予約する。
    Save,
    /// 残す範囲の始まりをこの秒数だけ早める（負なら遅らせる）。
    Lengthen(i32),
    /// ごみ箱に入れて次へ。
    Discard,
    /// 保留にして次へ。
    Hold,
    /// 直前のごみ箱・保留を取り消す。
    TakeBack,
    Space,
    Enter,
    I,
    O,
    Left {
        shift: bool,
    },
    Right {
        shift: bool,
    },
    N,
    Plus,
    Delete,
    Tab {
        shift: bool,
    },
    M,
    Up,
    Down,
    Question,
    Escape,
    /// Ctrl+Z
    Undo,
    /// Ctrl+Y / Ctrl+Shift+Z
    Redo,
}
/// 保存ボタンのまわりに出すもの。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SaveState {
    /// 範囲を編集でき、保存（か、その予約）ができる。
    pub open: bool,
    /// 「再生後に保存」を予約している。
    pub booked: bool,
    /// 確認再生の全体の進み（0..1）。複数の範囲は長さで重みをつける。
    pub progress: f64,
    /// 確認再生がこのあと自動で始まる。
    pub scheduled: bool,
    /// 再生できずに確認が止まっている（状態の文言で理由と再試行を示す）。
    pub stuck: bool,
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
