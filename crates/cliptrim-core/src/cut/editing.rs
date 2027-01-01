//! 残す範囲と編集モデル（C# `ClipTrim.Core.Editing`）。
//! 1 本の録画につき範囲は基本 1 つだが、複数持てる（`ClipSet.clips` は Vec）。
//! 範囲が 2 つ以上の録画は学習に使わない（rust-rewrite-plan §1）。
//!
//! serde: `ClipRangeSnapshot` はセッション JSON の DTO（PascalCase、64bit は文字列、
//! 列挙は名前、既定値は省略 — C# `ClipRangeSnapshot` と同一の wire 形式）。

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::time::{MediaTime, TimeBase};

/// クリップの由来。提案（学習・自動化）から作られたクリップは、保存前に必ず人の確認を要する
/// （design の不変条件 I2、docs/auto-cut-learning-plan.md §6.1）。
///
/// セッション JSON では名前で保存し、不明な値は手動として読む。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ClipOrigin {
    /// 人が作ったクリップ。確認は要らない。
    #[default]
    Manual = 0,
    /// 提案から作られたクリップ。保存には `ReviewState::Approved` が必要。
    Suggested = 1,
}

/// 提案クリップのプレビュー確認の状態（auto-cut-learning-plan §6.1・§6.2）。
/// 提案由来のクリップは未確認で作り、その範囲を動かすと未確認へ戻る。
/// 保存ゲートは `Pending` を拒否する（C# `ExportableClipSelector`、Rust では R1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ReviewState {
    /// 確認は要らない（手動クリップ）。
    #[default]
    NotRequired = 0,
    /// 提案クリップで、まだ確認されていない。保存対象から外し、保存も止める。
    Pending = 1,
    /// 提案クリップの確認が済んだ。保存できる。
    Approved = 2,
}

/// 1 本の出力に対応する、残す範囲。開始は包含、終了は排他（design §4、technical-spec §6）。
/// 実効値（`start_pts`/`end_pts`）は常に安全境界の上にあり、希望値（`requested_*`）は履歴とツールチップ用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutRange {
    pub id: Uuid,
    pub name: Option<String>,
    pub requested_in_pts: Option<i64>,
    pub requested_out_pts: Option<i64>,
    pub start_pts: Option<i64>,
    pub end_pts: Option<i64>,
    pub video_time_base: TimeBase,
    /// このクリップの由来。既定は手動。
    pub origin: ClipOrigin,
    /// 提案から作られたクリップの提案 ID。手動なら None。
    pub suggestion_id: Option<Uuid>,
    /// プレビュー確認の状態。既定は `NotRequired`（手動クリップ）。
    /// 提案由来のクリップは `Pending` で作り、保存には承認が要る（不変条件 I2）。
    pub review: ReviewState,
}

impl CutRange {
    /// C# のレコードコンストラクタ `new CutRange(Id, Name, RequestedInPts,
    /// RequestedOutPts, StartPts, EndPts, VideoTimeBase)` に対応。
    /// `origin`/`suggestion_id`/`review` は既定値（Manual / None / NotRequired）。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: Uuid,
        name: Option<String>,
        requested_in_pts: Option<i64>,
        requested_out_pts: Option<i64>,
        start_pts: Option<i64>,
        end_pts: Option<i64>,
        video_time_base: TimeBase,
    ) -> Self {
        Self {
            id,
            name,
            requested_in_pts,
            requested_out_pts,
            start_pts,
            end_pts,
            video_time_base,
            origin: ClipOrigin::Manual,
            suggestion_id: None,
            review: ReviewState::NotRequired,
        }
    }

    pub fn new_empty(video_time_base: TimeBase) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: None,
            requested_in_pts: None,
            requested_out_pts: None,
            start_pts: None,
            end_pts: None,
            video_time_base,
            origin: ClipOrigin::Manual,
            suggestion_id: None,
            review: ReviewState::NotRequired,
        }
    }

    pub fn is_complete(&self) -> bool {
        matches!((self.start_pts, self.end_pts), (Some(s), Some(e)) if e > s)
    }

    pub fn is_empty(&self) -> bool {
        self.start_pts.is_none() || self.end_pts.is_none()
    }

    pub fn length_ticks(&self) -> Option<i64> {
        if self.is_complete() {
            Some(self.end_pts? - self.start_pts?)
        } else {
            None
        }
    }

    pub fn length_seconds(&self) -> Option<f64> {
        self.length_ticks()
            .map(|t| self.video_time_base.to_seconds(t))
    }

    /// 希望位置より後ろへ伸びた量（終了側の余白）。
    pub fn end_padding_ticks(&self) -> Option<i64> {
        match (self.requested_out_pts, self.end_pts) {
            (Some(requested), Some(effective)) => Some(effective - requested),
            _ => None,
        }
    }

    /// 希望位置より前へ伸びた量（開始側の余白）。
    pub fn start_padding_ticks(&self) -> Option<i64> {
        match (self.requested_in_pts, self.start_pts) {
            (Some(requested), Some(effective)) => Some(requested - effective),
            _ => None,
        }
    }

    pub fn total_padding_ticks(&self) -> Option<i64> {
        if self.start_padding_ticks().is_none() && self.end_padding_ticks().is_none() {
            return None;
        }
        Some(self.start_padding_ticks().unwrap_or(0) + self.end_padding_ticks().unwrap_or(0))
    }

    pub fn total_padding_seconds(&self) -> Option<f64> {
        self.total_padding_ticks()
            .map(|t| self.video_time_base.to_seconds(t))
    }

    pub fn start_time(&self) -> Option<MediaTime> {
        self.start_pts
            .map(|pts| MediaTime::new(pts, self.video_time_base))
    }

    pub fn end_time(&self) -> Option<MediaTime> {
        self.end_pts
            .map(|pts| MediaTime::new(pts, self.video_time_base))
    }

    pub fn overlaps(&self, other: &CutRange) -> bool {
        if !self.is_complete() || !other.is_complete() {
            return false;
        }
        self.start_pts.unwrap() < other.end_pts.unwrap()
            && other.start_pts.unwrap() < self.end_pts.unwrap()
    }

    pub fn is_exact_duplicate_of(&self, other: &CutRange) -> bool {
        self.is_complete()
            && other.is_complete()
            && self.start_pts == other.start_pts
            && self.end_pts == other.end_pts
    }

    /// 表示名。未設定なら空。
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("")
    }

    /// 提案由来で、まだ確認されていない。保存対象から外し保存も止める。
    pub fn is_awaiting_review(&self) -> bool {
        // Pending 状態、または提案由来で明示的に承認済みになっていない場合は未確認扱い（fail-closed）。
        self.review == ReviewState::Pending
            || (self.origin == ClipOrigin::Suggested && self.review != ReviewState::Approved)
    }
}

/// 編集モデル全体の状態。UI スレッドからの操作は C# の `ClipListEditor` に相当する
/// 編集器（R1）を経由する。`revision` は保存対象の固定に使う（technical-spec §8.1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipSet {
    pub clips: Vec<CutRange>,
    pub target_clip_id: Option<Uuid>,
    pub revision: i32,
}

impl ClipSet {
    /// C# のレコードコンストラクタ `new ClipSet(Clips, TargetClipId, Revision)` に対応。
    pub fn new(clips: Vec<CutRange>, target_clip_id: Option<Uuid>, revision: i32) -> Self {
        Self {
            clips,
            target_clip_id,
            revision,
        }
    }

    pub fn empty() -> Self {
        Self {
            clips: Vec::new(),
            target_clip_id: None,
            revision: 0,
        }
    }

    /// 一覧の並び順（元動画の開始時刻順。開始未設定は末尾）。
    pub fn ordered_clips(&self) -> Vec<&CutRange> {
        let mut ordered: Vec<&CutRange> = self.clips.iter().collect();
        ordered.sort_by_key(|c| {
            (
                c.start_pts.is_none() as u8,
                c.start_pts.or(c.requested_in_pts).unwrap_or(i64::MAX),
                c.end_pts.unwrap_or(i64::MAX),
            )
        });
        ordered
    }

    /// 並び順での 1 始まり番号。保存名 clipNN の元になる。
    pub fn ordinal_of(&self, id: Uuid) -> usize {
        self.ordered_clips()
            .iter()
            .position(|c| c.id == id)
            .map_or(0, |i| i + 1)
    }

    pub fn find(&self, id: Uuid) -> Option<&CutRange> {
        self.clips.iter().find(|c| c.id == id)
    }

    pub fn target(&self) -> Option<&CutRange> {
        self.target_clip_id.and_then(|id| self.find(id))
    }

    pub fn complete_clips(&self) -> Vec<&CutRange> {
        self.ordered_clips()
            .into_iter()
            .filter(|c| c.is_complete())
            .collect()
    }

    pub fn incomplete_clips(&self) -> Vec<&CutRange> {
        self.ordered_clips()
            .into_iter()
            .filter(|c| !c.is_complete())
            .collect()
    }

    /// 学習例として使えるか。残す範囲が 2 つ以上の録画は学習に使わない
    /// （rust-rewrite-plan §1: 1 録画に範囲を複数持てるが、複数範囲のものは
    /// 「何を残したか」の答えが一意でないため学習対象外）。
    /// 未完成の範囲は保存されないので数えない（C# `LearningExample.KeptRanges`
    /// と同じく完成範囲を数える）。
    pub fn is_learning_eligible(&self) -> bool {
        self.clips.iter().filter(|c| c.is_complete()).count() <= 1
    }
}

impl Default for ClipSet {
    fn default() -> Self {
        Self::empty()
    }
}

/// セッション JSON に永続化する範囲の DTO。64bit 整数は文字列として保存する（technical-spec §4）。
///
/// C# `ClipRangeSnapshot` と同一の wire 形式:
/// - プロパティ名は PascalCase（`StartPts` など）
/// - PTS は i64 の文字列（`"15360"`）、GUID は "D" 形式の文字列
/// - `Origin` / `Review` は名前の文字列で、既定値（Manual / NotRequired）は書き出さない
/// - null は省略される
/// - 未知・欠落の任意項目は例外にせず既定値へフォールバックする
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ClipRangeSnapshot {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_in_pts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_out_pts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_pts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

impl ClipRangeSnapshot {
    /// `CutRange` → DTO（C# `ClipRangeSnapshot.From`）。
    pub fn from_cut_range(range: &CutRange) -> Self {
        Self {
            id: format_uuid_d(range.id),
            name: range.name.clone(),
            requested_in_pts: range.requested_in_pts.map(|v| v.to_string()),
            requested_out_pts: range.requested_out_pts.map(|v| v.to_string()),
            start_pts: range.start_pts.map(|v| v.to_string()),
            end_pts: range.end_pts.map(|v| v.to_string()),
            origin: Self::format_origin(range.origin),
            suggestion_id: range.suggestion_id.map(format_uuid_d),
            review: Self::format_review(range.review),
        }
    }

    /// DTO → `CutRange`（C# `ClipRangeSnapshot.ToCutRange`）。
    /// 読めない GUID は新規発行、読めない PTS は None、未知の列挙値は既定値へ。
    pub fn to_cut_range(&self, video_time_base: TimeBase) -> CutRange {
        CutRange {
            id: parse_uuid_d(&self.id).unwrap_or_else(Uuid::new_v4),
            name: self.name.clone(),
            requested_in_pts: parse_i64(&self.requested_in_pts),
            requested_out_pts: parse_i64(&self.requested_out_pts),
            start_pts: parse_i64(&self.start_pts),
            end_pts: parse_i64(&self.end_pts),
            video_time_base,
            origin: Self::parse_origin(self.origin.as_deref()),
            suggestion_id: self.suggestion_id.as_deref().and_then(parse_uuid_d),
            review: Self::parse_review(self.review.as_deref()),
        }
    }

    /// 由来の保存形式。手動（既定値）は None にして書き出さない。
    pub fn format_origin(origin: ClipOrigin) -> Option<String> {
        match origin {
            ClipOrigin::Manual => None,
            ClipOrigin::Suggested => Some("Suggested".to_string()),
        }
    }

    /// 確認状態の保存形式。確認不要（既定値）は None にして書き出さない。
    pub fn format_review(review: ReviewState) -> Option<String> {
        match review {
            ReviewState::NotRequired => None,
            ReviewState::Pending => Some("Pending".to_string()),
            ReviewState::Approved => Some("Approved".to_string()),
        }
    }

    /// 由来の読み取り。None・未知の文字列・数値文字列は手動として扱う（例外にしない）。
    pub fn parse_origin(text: Option<&str>) -> ClipOrigin {
        match text {
            Some(t) if t.eq_ignore_ascii_case("Suggested") => ClipOrigin::Suggested,
            _ => ClipOrigin::Manual,
        }
    }

    /// 確認状態の読み取り。None・未知の文字列は確認不要として扱う。
    pub fn parse_review(text: Option<&str>) -> ReviewState {
        match text {
            Some(t) if t.eq_ignore_ascii_case("Approved") => ReviewState::Approved,
            Some(t) if t.eq_ignore_ascii_case("Pending") => ReviewState::Pending,
            _ => ReviewState::NotRequired,
        }
    }
}

/// GUID を .NET の "D" 形式（小文字ハイフン区切り）にする。
pub fn format_uuid_d(id: Uuid) -> String {
    id.hyphenated().to_string()
}

/// .NET の "D"/"N" どちらでも読む（`Guid.TryParse` と同じ寛容さ）。
pub fn parse_uuid_d(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text).ok()
}

fn parse_i64(text: &Option<String>) -> Option<i64> {
    text.as_deref()?.trim().parse().ok()
}

/// 通知帯に出す編集結果（ui-spec §9）。文言は UI 側が決める。
/// 既存値の数値を変えないよう末尾に足す（C# と同じ運用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditNotificationCode {
    None = 0,
    ClipCreated,
    StartChanged,
    EndChanged,
    TargetChanged,
    TargetCleared,
    ClipSplit,
    ClipRemoved,
    ClipRenamed,
    RangeFullyDuplicate,
    OutBeforeStartRejected,
    SplitAtEdgeIgnored,
    NoTargetChanged,
    KeyRepeatSuppressed,
    BoundaryMoved,
    ClipMoved,
    NoBoundaryInDirection,
    UndoApplied,
    RedoApplied,
    NothingToUndo,
    NothingToRedo,
    /// 開始または終了が未設定（未完成）。保存対象から除外する（ui-spec §4.5）。
    RangeIncomplete,
    /// 開始と終了が同一または逆転していて長さが無い。保存できない。
    RangeEmptyOrReversed,
    /// 実効範囲が安全境界の上に無い。保存できない。
    RangeOffBoundary,
    /// 提案クリップが未確認。プレビューを最後まで流して承認するまで保存できない（I2）。
    SuggestionNotReviewed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditNotification {
    pub code: EditNotificationCode,
    pub clip_id: Option<Uuid>,
    pub detail: Option<String>,
}

impl EditNotification {
    pub const NONE: EditNotification = EditNotification {
        code: EditNotificationCode::None,
        clip_id: None,
        detail: None,
    };
}

/// 編集操作の結果。失敗しても状態は失わない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    pub state: ClipSet,
    pub notification: EditNotification,
    pub changed: bool,
}

impl EditResult {
    pub fn unchanged(
        state: ClipSet,
        code: EditNotificationCode,
        clip_id: Option<Uuid>,
        detail: Option<String>,
    ) -> Self {
        Self {
            state,
            notification: EditNotification {
                code,
                clip_id,
                detail,
            },
            changed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video() -> TimeBase {
        TimeBase::new(1, 15360).unwrap()
    }

    fn clip(start: Option<i64>, end: Option<i64>) -> CutRange {
        let mut c = CutRange::new_empty(video());
        c.start_pts = start;
        c.end_pts = end;
        c
    }

    #[test]
    fn completeness_and_length() {
        assert!(clip(Some(10), Some(20)).is_complete());
        assert!(!clip(Some(20), Some(10)).is_complete());
        assert!(!clip(Some(10), None).is_complete());
        assert_eq!(clip(Some(10), Some(20)).length_ticks(), Some(10));
        assert!(clip(None, None).is_empty());
    }

    #[test]
    fn ordered_clips_incomplete_last() {
        let mut set = ClipSet::empty();
        let a = clip(Some(100), Some(200));
        let b = clip(None, None);
        let c = clip(Some(10), Some(50));
        set.clips = vec![a.clone(), b.clone(), c.clone()];
        let ordered = set.ordered_clips();
        assert_eq!(ordered[0].id, c.id);
        assert_eq!(ordered[1].id, a.id);
        assert_eq!(ordered[2].id, b.id);
        assert_eq!(set.ordinal_of(a.id), 2);
        assert_eq!(set.ordinal_of(Uuid::new_v4()), 0);
    }

    #[test]
    fn snapshot_roundtrip_matches_csharp_shape() {
        let mut c = clip(Some(15360), Some(768000));
        c.suggestion_id = Some(Uuid::nil());
        c.origin = ClipOrigin::Suggested;
        c.review = ReviewState::Pending;
        let snap = ClipRangeSnapshot::from_cut_range(&c);
        let json = serde_json::to_value(&snap).unwrap();
        assert_eq!(json["StartPts"], "15360");
        assert_eq!(json["EndPts"], "768000");
        assert_eq!(json["Origin"], "Suggested");
        assert_eq!(json["Review"], "Pending");
        assert_eq!(json["SuggestionId"], "00000000-0000-0000-0000-000000000000");
        assert!(json.get("RequestedInPts").is_none());
        let back = snap.to_cut_range(video());
        assert_eq!(back.origin, ClipOrigin::Suggested);
        assert_eq!(back.review, ReviewState::Pending);
        assert_eq!(back.start_pts, Some(15360));
    }

    #[test]
    fn snapshot_defaults_are_lenient() {
        // 旧セッション（任意項目なし）・未知の値は既定へフォールバック。
        let snap: ClipRangeSnapshot = serde_json::from_str(
            r#"{"Id":"not-a-guid","StartPts":"10","EndPts":"20","Review":"UnknownValue"}"#,
        )
        .unwrap();
        let range = snap.to_cut_range(video());
        assert_eq!(range.review, ReviewState::NotRequired);
        assert_eq!(range.origin, ClipOrigin::Manual);
        assert_eq!(range.start_pts, Some(10));
        // 読めない PTS は None（例外にしない）。
        let snap: ClipRangeSnapshot =
            serde_json::from_str(r#"{"Id":"x","StartPts":"abc"}"#).unwrap();
        assert_eq!(snap.to_cut_range(video()).start_pts, None);
    }
}
