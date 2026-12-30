//! 録画1本分の学習例（docs/auto-cut-learning-plan.md §4.3）。保存に成功した範囲が正解ラベルになる。
//!
//! `kept_ranges` はその元動画で保存に成功した範囲の和集合。後から別のクリップを追加保存した
//! 場合は足す（重なりは結合）。ラベル付けの作業は要らない。
//!
//! クリップを1件も保存しなかった録画は学習例にしない（「全部捨てる」が正解だったのか
//! 後回しなのか区別できないため。計画書 §10-5 の既定案）。[`LearningExample::is_trainable`]
//! がその判定。
//!
//! **v3 の範囲ルール**: 1 本の録画につき範囲は基本 1 つ。範囲が 2 つ以上ある録画
//! （[`LearningExample::has_multiple_ranges`]）は学習に使わない。
//!
//! C# `ClipTrim.Core.Learning.LearningExample` 群。

use uuid::Uuid;

use super::datetime::DateTimeOffset;

/// 保存に成功した範囲（映像 time_base、終了は排他）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LearningRange {
    pub start_pts: i64,
    pub end_pts: i64,
}

impl LearningRange {
    pub const fn new(start_pts: i64, end_pts: i64) -> Self {
        Self { start_pts, end_pts }
    }

    pub fn length_ticks(&self) -> i64 {
        self.end_pts - self.start_pts
    }

    /// 2範囲の IoU（0〜1）。提案と最終範囲の対応付けに使う（計画書 §4.3）。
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

/// 提案と最終範囲の対応付けに使う IoU のしきい値。
pub const MATCH_IOU: f64 = 0.5;

/// 1回の保存（確定した計画）と、そのとき出ていた提案。
#[derive(Debug, Clone)]
pub struct LearningCommit {
    pub plan_id: String,
    pub committed_at: DateTimeOffset,
    /// そのとき画面に出ていた提案一式（モデルが無ければ None）。
    pub suggestion: Option<LearningSuggestion>,
    pub outcomes: Vec<LearningOutcome>,
    pub manual_added: i32,
}

/// そのとき画面に出ていた提案一式（モデルが無ければ None）。
#[derive(Debug, Clone)]
pub struct LearningSuggestion {
    pub model_id: String,
    pub level: String,
    pub ranges: Vec<LearningRange>,
}

/// 提案1件の結果（計画書 §4.3）。評価ボタンなどの UI は作らず、IoU で自動対応付ける。
#[derive(Debug, Clone)]
pub struct LearningOutcome {
    /// 提案ID。
    pub suggestion_id: Uuid,
    /// accepted（無修正）/ edited（境界を動かした）/ rejected（削除した）。
    pub result: LearningOutcomeResult,
    /// 開始のずれ（セグメント数）。編集で動いた量。
    pub start_shift_segments: i32,
    /// 終了のずれ（セグメント数）。
    pub end_shift_segments: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningOutcomeResult {
    /// 提案どおり保存された（無修正）。
    Accepted,
    /// 境界を動かして保存された。
    Edited,
    /// 提案が却下された（クリップが削除され、その範囲は保存されなかった）。
    Rejected,
}

/// 録画1本分の学習例。
#[derive(Debug, Clone)]
pub struct LearningExample {
    pub source_sha256: String,
    pub file_name: String,
    pub directory: String,
    pub profile_key: String,
    pub feature_schema_version: i32,
    pub kept_ranges: Vec<LearningRange>,
    pub commits: Vec<LearningCommit>,
    pub excluded_from_training: bool,
    pub first_recorded_at: DateTimeOffset,
    pub updated_at: DateTimeOffset,
}

/// 学習例ファイル形式の版。
pub const LEARNING_EXAMPLE_SCHEMA_VERSION: i32 = 1;

impl LearningExample {
    /// 学習に使えるか（C# `LearningExample.IsTrainable` と同じ判定）。
    ///
    /// 除外されていておらず、保存できた範囲が 1 つ以上あるもの。
    /// 範囲 0 は「全部捨てたか後回しか」区別できずラベルにできない（計画書 §10-5）。
    ///
    /// 範囲が 2 つ以上ある録画は v3 の範囲ルールで **学習例の作成時に** 除かれる
    /// （判定は `ClipSet` 側 → [`LearningExample::has_multiple_ranges`]）。作成後の
    /// 学習例でここを再び厳しくすると、既存データや C# 版との結果がずれるので、
    /// この判定は C# 版と同じ「0 より多い」を保つ。
    pub fn is_trainable(&self) -> bool {
        !self.excluded_from_training && !self.kept_ranges.is_empty()
    }

    /// 保存に成功した範囲が 2 つ以上あるか（v3 の範囲ルール）。
    ///
    /// 学習例を作る入口（`ClipSet` 側、R1a の担当）でこの判定が真の録画は
    /// 学習例にしない。関数名は `ClipSet` 側の対応関数と揃えること。
    pub fn has_multiple_ranges(&self) -> bool {
        self.kept_ranges.len() > 1
    }

    /// 実際に学習・提案の入力へ入れてよいか（製品ルール: 範囲が 2 つ以上の
    /// 録画は学習に使わない）。旧形式・C# 取り込みの複数範囲例は作成時の
    /// 除外をすり抜けて残り得るため、入力選別ではこちらを使う
    /// （監査 2026-12-18 #2。`is_trainable` は C# 互換のまま変えない）。
    pub fn is_training_input(&self) -> bool {
        self.is_trainable() && !self.has_multiple_ranges()
    }

    /// 保存できた範囲の合計秒。特徴量と突き合わせて奇妙な例を見つけるのに使う。
    /// （映像 time_base 1/15360 前提の近似値。C# 版と同じ換算。）
    pub fn kept_seconds(&self) -> f64 {
        self.kept_ranges
            .iter()
            .map(|range| (range.end_pts - range.start_pts) as f64 / 15360.0)
            .sum()
    }

    /// 範囲を足した新しい学習例を返す（`updated_at` を `now` に更新）。
    pub fn with_range(&self, range: LearningRange, now: DateTimeOffset) -> Self {
        let mut clone = self.clone();
        clone.kept_ranges = merge(&self.kept_ranges, range);
        clone.updated_at = now;
        clone
    }
}

/// 既存の範囲に足して、重なりを結合した和集合を返す。
pub fn merge(existing: &[LearningRange], added: LearningRange) -> Vec<LearningRange> {
    let mut all: Vec<LearningRange> = existing
        .iter()
        .copied()
        .chain(std::iter::once(added))
        .filter(|range| range.end_pts > range.start_pts)
        .collect();
    all.sort_by_key(|range| range.start_pts);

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
