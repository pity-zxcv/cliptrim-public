//! 学習データのドメイン型（C# `ClipTrim.Core.Learning`）。
//! 保存形式そのものは `LearningExampleStore` / `FeatureStore` / `ModelStore` の DTO が持つ。

use uuid::Uuid;

use crate::dotnet_time::DateTimeOffset;
use crate::pathutil;

/// 映像 time_base が分からない古い記録・復元データに使う固定換算（1/15360）。
/// 新しい記録では実際の映像 time_base を使い、これは後方互換のための既定値に留める。
pub const METRICS_TIME_BASE_DENOMINATOR: f64 = 15360.0;

/// PTS の差を秒へ直す（time_base が分からない場合の後方互換経路）。
pub fn pts_delta_seconds(delta_pts: i64) -> f64 {
    delta_pts as f64 / METRICS_TIME_BASE_DENOMINATOR
}

/// PTS の差を実際の映像 time_base（1 tick の秒）で秒へ直す。
/// 不正・不明な値のときだけ 1/15360 の後方互換既定へ倒す。
pub fn pts_delta_seconds_with_tick(delta_pts: i64, seconds_per_tick: Option<f64>) -> f64 {
    match seconds_per_tick {
        Some(tick) if tick.is_finite() && tick > 0.0 => delta_pts as f64 * tick,
        _ => pts_delta_seconds(delta_pts),
    }
}

/// 録画1本分の学習例（C# `LearningExample`）。保存に成功した範囲が正解ラベルになる。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningExample {
    pub source_sha256: String,
    pub file_name: String,
    pub directory: String,
    pub profile_key: String,
    pub feature_schema_version: i32,
    /// 映像 PTS の1 tick あたり秒数。旧記録では未設定。
    pub seconds_per_tick: Option<f64>,
    pub kept_ranges: Vec<LearningRange>,
    pub commits: Vec<LearningCommit>,
    pub excluded_from_training: bool,
    pub first_recorded_at: DateTimeOffset,
    pub updated_at: DateTimeOffset,
}

impl LearningExample {
    /// 保存形式の版（C# `LearningExample.SchemaVersion`）。
    pub const SCHEMA_VERSION: i32 = 1;

    /// 学習に使えるか（除外されておらず、保存できた範囲が 1 つ以上ある）。
    /// C# 版と同じ判定。範囲数の製品ルールは `is_training_input` で別に見る。
    pub fn is_trainable(&self) -> bool {
        !self.excluded_from_training && !self.kept_ranges.is_empty()
    }

    /// 保存に成功した範囲が 2 つ以上あるか（ui-spec v4 の範囲ルール）。
    pub fn has_multiple_ranges(&self) -> bool {
        self.kept_ranges.len() > 1
    }

    /// 実際に学習・提案の入力へ入れてよいか。
    /// 旧形式の複数範囲例は `is_trainable` を満たすことがあるため、製品ルール
    /// （範囲が 2 つ以上の録画は学習に使わない）をここで適用する。
    pub fn is_training_input(&self) -> bool {
        self.is_trainable() && !self.has_multiple_ranges()
    }

    /// 保存できた範囲の合計秒。時間基準のない旧記録だけ従来の近似値を使う。
    pub fn kept_seconds(&self) -> f64 {
        self.kept_ranges
            .iter()
            .map(|r| {
                pts_delta_seconds_with_tick(
                    r.end_pts.saturating_sub(r.start_pts),
                    self.seconds_per_tick,
                )
            })
            .sum()
    }

    /// 既存の範囲に足して、重なりを結合した和集合を返す（C# `LearningExample.Merge`）。
    pub fn merge(existing: &[LearningRange], added: LearningRange) -> Vec<LearningRange> {
        let mut all: Vec<LearningRange> = existing
            .iter()
            .copied()
            .chain(std::iter::once(added))
            .filter(|r| r.end_pts > r.start_pts)
            .collect();
        all.sort_by_key(|r| r.start_pts);
        let mut merged: Vec<LearningRange> = Vec::with_capacity(all.len());
        for range in all {
            if let Some(last) = merged.last_mut()
                && range.start_pts <= last.end_pts
            {
                last.end_pts = last.end_pts.max(range.end_pts);
                continue;
            }
            merged.push(range);
        }
        merged
    }

    /// 範囲を足した新しい例（C# `WithRange`。`updated_at` は現在 UTC）。
    pub fn with_range(&self, range: LearningRange) -> Self {
        let mut next = self.clone();
        next.kept_ranges = Self::merge(&self.kept_ranges, range);
        next.updated_at = DateTimeOffset::utc_now();
        next
    }
}

/// 保存に成功した範囲（映像 time_base、終了は排他）（C# `LearningRange`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LearningRange {
    pub start_pts: i64,
    pub end_pts: i64,
}

impl LearningRange {
    pub fn new(start_pts: i64, end_pts: i64) -> Self {
        Self { start_pts, end_pts }
    }

    pub fn length_ticks(&self) -> i64 {
        self.end_pts - self.start_pts
    }

    /// 2 範囲の IoU（0〜1）（C# `LearningRange.IoU`）。
    pub fn iou(a: &LearningRange, b: &LearningRange) -> f64 {
        let intersection = a.end_pts.min(b.end_pts) - a.start_pts.max(b.start_pts);
        if intersection <= 0 {
            return 0.0;
        }
        let union = a.end_pts.max(b.end_pts) - a.start_pts.min(b.start_pts);
        if union <= 0 {
            return 0.0;
        }
        intersection as f64 / union as f64
    }
}

/// 1 回の保存（確定した計画）と、そのとき出ていた提案（C# `LearningCommit`）。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningCommit {
    pub plan_id: String,
    pub committed_at: DateTimeOffset,
    pub suggestion: Option<LearningSuggestion>,
    pub outcomes: Vec<LearningOutcome>,
    pub manual_added: i32,
    /// その保存で確定した範囲（監査 learn#8）。和集合ではなく保存時点の値で、
    /// ずれの計算はこの範囲で固定する。旧形式の記録では空。
    pub ranges: Vec<LearningRange>,
    /// 「もう一度保存し直す」による訂正の保存か。同じ録画の学習例が既にある
    /// ときの保存は、この製品では開き直しの経路だけなので、存在をもって定める
    /// （監査 learn#8）。旧形式の記録では false。
    pub is_resave: bool,
}

impl LearningCommit {
    /// 提案と最終範囲を対応付ける IoU の下限（C# `MatchIoU`）。
    pub const MATCH_IOU: f64 = 0.5;
}

/// そのとき画面に出ていた提案一式（C# `LearningSuggestion`）。モデルが無ければ None。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningSuggestion {
    pub model_id: String,
    pub level: String,
    pub ranges: Vec<LearningRange>,
}

/// 提案 1 件の結果（C# `LearningOutcome`）。
#[derive(Debug, Clone, PartialEq)]
pub struct LearningOutcome {
    pub suggestion_id: Uuid,
    pub result: LearningOutcomeResult,
    pub start_shift_segments: i32,
    pub end_shift_segments: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningOutcomeResult {
    /// 提案どおり保存された（無修正）。
    Accepted = 0,
    /// 境界を動かして保存された。
    Edited = 1,
    /// 提案が却下された。
    Rejected = 2,
}

impl LearningOutcomeResult {
    pub fn name(self) -> &'static str {
        match self {
            Self::Accepted => "Accepted",
            Self::Edited => "Edited",
            Self::Rejected => "Rejected",
        }
    }

    /// `Enum.TryParse(ignoreCase)` 相当。不明な値は既定（Accepted）。
    pub fn parse(text: Option<&str>) -> Self {
        match text {
            Some(t) if t.eq_ignore_ascii_case("Edited") => Self::Edited,
            Some(t) if t.eq_ignore_ascii_case("Rejected") => Self::Rejected,
            _ => Self::Accepted,
        }
    }
}

/// プロファイル（録画の種類）の判定（C# `LearningProfile`）。
/// 既定は「フォルダー＋ファイル名の接頭辞」。OBS の既定名 "Replay 2026-11-07 15-13-25" は
/// "Replay *" にまとまる。
pub struct LearningProfile;

impl LearningProfile {
    /// 録画のフォルダーとファイル名の接頭辞からプロファイルキーを作る。
    pub fn create_key(directory: Option<&str>, file_name: Option<&str>) -> String {
        let folder = Self::normalize_directory(directory);
        let prefix = Self::normalize_prefix(file_name);
        if folder.is_empty() && prefix.is_empty() {
            return String::new();
        }
        format!("{folder}|{prefix}")
    }

    fn normalize_directory(directory: Option<&str>) -> String {
        let Some(dir) = directory.map(str::trim).filter(|d| !d.is_empty()) else {
            return String::new();
        };
        let full = pathutil::full_path(dir);
        let text = full.to_string_lossy().into_owned();
        // Path.TrimEndingDirectorySeparator 相当（ルートは残す）。
        if text.len() > 3 {
            text.trim_end_matches(['\\', '/']).to_string()
        } else {
            text
        }
    }

    /// 日付・時刻・連番にあたる部分を落として接頭辞にする。
    fn normalize_prefix(file_name: Option<&str>) -> String {
        let Some(name) = file_name.map(str::trim).filter(|n| !n.is_empty()) else {
            return String::new();
        };
        let stem = pathutil::file_name_without_extension(name);
        let mut builder = String::with_capacity(stem.len());
        let mut chars = stem.chars().peekable();
        while let Some(c) = chars.next() {
            if !c.is_ascii_digit() {
                builder.push(c);
                continue;
            }
            // 連続する数字（日付・時刻・連番）は 1 つの "*" にまとめる。
            while matches!(chars.peek(), Some(d) if d.is_ascii_digit()) {
                chars.next();
            }
            builder.push('*');
        }
        builder.trim().to_string()
    }
}

/// 学習の記録対象外にした理由（exclusions.json の任意項目）。
/// C# 版のファイルには無い概念なので、既存ファイルはすべて `Manual` として読む。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusionReason {
    /// 利用者が「この録画を学習から除外」を選んだ。
    Manual,
    /// 範囲が 2 つ以上の保存だったため学習例を作らなかった（v3 の規則）。
    MultipleRanges,
}

impl ExclusionReason {
    pub fn name(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::MultipleRanges => "MultipleRanges",
        }
    }

    pub fn parse(text: Option<&str>) -> Self {
        match text {
            Some(t) if t.eq_ignore_ascii_case("MultipleRanges") => Self::MultipleRanges,
            _ => Self::Manual,
        }
    }
}

/// 自動化レベルのしきい値（C# `AutomationThresholds`。既定は計画書 §5.7 の表）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationThresholds {
    /// レベル 1 に必要な学習例の数。
    pub suggest_examples: i32,
    /// レベル 1 に必要なクリップ再現率。
    pub suggest_recall: f64,
    /// レベル 2 に必要な学習例の数。
    pub draft_examples: i32,
    /// レベル 2 に必要なクリップ再現率。
    pub draft_recall: f64,
    /// レベル 2 に必要な境界誤差の中央値の上限。
    pub draft_maximum_boundary_error: f64,
    /// レベル 2 に必要な直近の却下率の上限。
    pub draft_maximum_rejection_rate: f64,
    /// レベル 3 に必要な学習例の数。
    pub queue_examples: i32,
    /// レベル 3 に必要な直近の無修正率の下限。
    pub queue_minimum_unchanged_rate: f64,
    /// レベル 3 に必要な直近の手動追加の上限。
    pub queue_maximum_manual_added: i32,
}

impl Default for AutomationThresholds {
    fn default() -> Self {
        Self {
            suggest_examples: 5,
            suggest_recall: 0.60,
            draft_examples: 15,
            draft_recall: 0.85,
            draft_maximum_boundary_error: 1.0,
            draft_maximum_rejection_rate: 0.2,
            queue_examples: 30,
            queue_minimum_unchanged_rate: 0.6,
            queue_maximum_manual_added: 1,
        }
    }
}

impl AutomationThresholds {
    /// 設定から読んだ値でも安全に使えるようにする（C# `Normalized`）。
    /// 範囲外・非有限の値はその項目だけ既定へ戻す。
    pub fn normalized(&self) -> Self {
        let d = Self::default();
        fn at_least_one(value: i32, fallback: i32) -> i32 {
            if value >= 1 { value } else { fallback }
        }
        fn not_negative_int(value: i32, fallback: i32) -> i32 {
            if value >= 0 { value } else { fallback }
        }
        fn not_negative(value: f64, fallback: f64) -> f64 {
            if value.is_finite() && value >= 0.0 {
                value
            } else {
                fallback
            }
        }
        fn ratio(value: f64, fallback: f64) -> f64 {
            if value.is_finite() && (0.0..=1.0).contains(&value) {
                value
            } else {
                fallback
            }
        }
        Self {
            suggest_examples: at_least_one(self.suggest_examples, d.suggest_examples),
            suggest_recall: ratio(self.suggest_recall, d.suggest_recall),
            draft_examples: at_least_one(self.draft_examples, d.draft_examples),
            draft_recall: ratio(self.draft_recall, d.draft_recall),
            draft_maximum_boundary_error: not_negative(
                self.draft_maximum_boundary_error,
                d.draft_maximum_boundary_error,
            ),
            draft_maximum_rejection_rate: ratio(
                self.draft_maximum_rejection_rate,
                d.draft_maximum_rejection_rate,
            ),
            queue_examples: at_least_one(self.queue_examples, d.queue_examples),
            queue_minimum_unchanged_rate: ratio(
                self.queue_minimum_unchanged_rate,
                d.queue_minimum_unchanged_rate,
            ),
            queue_maximum_manual_added: not_negative_int(
                self.queue_maximum_manual_added,
                d.queue_maximum_manual_added,
            ),
        }
    }
}
