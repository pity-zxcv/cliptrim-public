//! ui-spec §4.1（I/O の対象規則）、§4.3（境界の微調整）、§4.5（一覧と編集）、
//! §10（分割・削除・名前変更）の実装（C# `ClipListEditor`）。
//! 再生位置の移動と対象の切り替えは編集履歴に残さない（§4.5）。
//!
//! I/O の規則（ui-spec §4.1 の表）。対象 X と現在位置 P で決まる。
//! - 対象＝新規: I は開始だけ設定した新規クリップ、O は終了だけ設定した新規クリップを
//!   作り、対象にする。
//! - X の終了より前（終了未設定を含む）: I は X の開始を変更、O は P が X の開始より
//!   後なら X の終了を変更。
//! - P が X の終了以降: I は新規クリップを作り対象を移す、O は X の終了を延長。
//! - P が X の開始以前: I は X の開始を変更、O は変更せず通知する。
//!
//! 吸着は `CutPlanner` が行う。境界は常に安全境界の上に置かれ、希望位置は
//! `CutRange::requested_in_pts` / `requested_out_pts` に残す（余白表示用）。
//!
//! 履歴はクリップ集合のスナップショットで持つ。確定した編集を最大 `UNDO_LIMIT`
//! 操作まで戻せる。対象の切り替えは履歴を作らず、元に戻した後も現在の対象が
//! 残っていれば維持する。再生位置はこのクラスが持たないため履歴に入らない。
//!
//! 提案から作ったクリップ（`ClipOrigin::Suggested`）は確認状態を持つ
//! （docs/auto-cut-learning-plan.md §6.1）。範囲が変わる編集では
//! `ReviewState::Pending` へ戻るので、承認には改めてプレビューの完了が要る。
//! 履歴はクリップ集合ごとなので、Undo/Redo で承認状態もそのまま戻る。
//!
//! C# との相違: コンストラクタは `(index, planner)` と `planner` を二重に持たず、
//! `planner` だけを受け取る（`index` は `planner.index()` で参照できる）。
//! C# の `ArgumentException` / `ArgumentOutOfRangeException` は panic で再現する。

use std::cmp::Ordering;

use uuid::Uuid;

use crate::editing::{
    ClipOrigin, ClipSet, CutRange, EditNotification, EditNotificationCode, EditResult, ReviewState,
};
use crate::index::PacketIndex;
use crate::planning::CutPlanner;
use crate::selector;

/// 確定済み編集の履歴上限（ui-spec §4.5: 100 操作）。
pub const UNDO_LIMIT: usize = 100;

pub struct ClipListEditor {
    planner: CutPlanner,
    state: ClipSet,
    history: Vec<ClipSet>,
    cursor: usize,
}

impl ClipListEditor {
    /// `initial` が None なら `ClipSet::empty()` から始める。
    /// C# `new ClipListEditor(index, planner, initial)` に対応する。
    /// index は planner が持つものを共有参照するだけなので引数に取らない。
    pub fn new(planner: CutPlanner, initial: Option<ClipSet>) -> Self {
        let state = initial.unwrap_or_default();
        Self {
            planner,
            state: state.clone(),
            history: vec![state],
            cursor: 0,
        }
    }

    pub fn index(&self) -> &PacketIndex {
        self.planner.index()
    }

    pub fn planner(&self) -> &CutPlanner {
        &self.planner
    }

    pub fn state(&self) -> &ClipSet {
        &self.state
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor < self.history.len() - 1
    }

    /// I キー。対象と現在位置で規則が決まる（ui-spec §4.1）。
    /// `display_pts` は表示中フレームの PTS（映像 time_base）。
    /// `frame_duration` は I では使わない（O と引数を揃えるため）。
    /// `is_key_repeat` はキーリピート中か。2個目以降の新規作成を止める。
    pub fn apply_in(
        &mut self,
        display_pts: i64,
        _frame_duration: i64,
        is_key_repeat: bool,
    ) -> EditResult {
        let start_pts = self.planner.snap_start_pts(display_pts);
        let target = self.state.target().cloned();

        // 行1: 対象＝新規。開始だけ設定したクリップを作り、対象にする。
        let Some(target) = target else {
            return if is_key_repeat {
                EditResult::unchanged(
                    self.state.clone(),
                    EditNotificationCode::KeyRepeatSuppressed,
                    None,
                    None,
                )
            } else {
                self.create_clip(Some(start_pts), None, Some(display_pts), None)
            };
        };

        // 行3: 現在位置が対象の終了以降。次のクリップを作り、対象をそちらへ移す。
        if let Some(end) = target.end_pts
            && display_pts >= end
        {
            return if is_key_repeat {
                EditResult::unchanged(
                    self.state.clone(),
                    EditNotificationCode::KeyRepeatSuppressed,
                    None,
                    None,
                )
            } else {
                self.create_clip(Some(start_pts), None, Some(display_pts), None)
            };
        }

        // 行2/行4: 対象の開始を変更する。
        let mut updated = target.clone();
        updated.start_pts = Some(start_pts);
        updated.requested_in_pts = Some(display_pts);
        self.commit_clip(
            requiring_review(updated, &target),
            EditNotificationCode::StartChanged,
        )
    }

    /// O キー。
    /// `frame_duration` の負値は 0 として扱う。
    pub fn apply_out(
        &mut self,
        display_pts: i64,
        frame_duration: i64,
        is_key_repeat: bool,
    ) -> EditResult {
        let end_pts = self.planner.snap_end_pts(display_pts, frame_duration);
        let target = self.state.target().cloned();

        // 行1: 対象＝新規。終了だけ設定したクリップを作り、対象にする。
        let Some(target) = target else {
            return if is_key_repeat {
                EditResult::unchanged(
                    self.state.clone(),
                    EditNotificationCode::KeyRepeatSuppressed,
                    None,
                    None,
                )
            } else {
                self.create_clip(None, Some(end_pts), None, Some(display_pts))
            };
        };

        let is_after_end = target.end_pts.is_some_and(|end| display_pts >= end);
        let is_before_or_at_start = target.start_pts.is_some_and(|start| display_pts <= start);

        // 行4: 現在位置が対象の開始以前。終了にはできない。
        if !is_after_end && is_before_or_at_start {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::OutBeforeStartRejected,
                Some(target.id),
                Some("開始より前は終了にできません".to_string()),
            );
        }

        // 行2/行3: 対象の終了を変更（行3 は延長）。
        let mut updated = target.clone();
        updated.end_pts = Some(end_pts);
        updated.requested_out_pts = Some(display_pts);
        self.commit_clip(
            requiring_review(updated, &target),
            EditNotificationCode::EndChanged,
        )
    }

    /// 対象を切り替える。履歴には残さない（ui-spec §4.5）。
    pub fn set_target(&mut self, clip_id: Option<Uuid>) -> EditResult {
        if let Some(id) = clip_id
            && self.state.find(id).is_none()
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoTargetChanged,
                Some(id),
                None,
            );
        }

        if self.state.target_clip_id == clip_id {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoTargetChanged,
                clip_id,
                None,
            );
        }

        let mut next = self.state.clone();
        next.target_clip_id = clip_id;
        self.history[self.cursor] = next.clone();
        self.state = next;
        EditResult {
            state: self.state.clone(),
            notification: EditNotification {
                code: if clip_id.is_none() {
                    EditNotificationCode::TargetCleared
                } else {
                    EditNotificationCode::TargetChanged
                },
                clip_id,
                detail: None,
            },
            changed: true,
        }
    }

    /// 開始ハンドルのドラッグ: 要求位置を安全境界へ吸着（床）させて開始を設定する
    /// （ui-spec §4.2）。終了と同一または逆転になる要求は拒否する。
    /// `requested_pts` は希望位置として履歴に残る。
    pub fn set_start_pts(&mut self, clip_id: Uuid, requested_pts: i64) -> EditResult {
        let Some(clip) = self.state.find(clip_id).cloned() else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        };

        let start = self.planner.snap_start_pts(requested_pts);
        if let Some(end) = clip.end_pts
            && start >= end
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeEmptyOrReversed,
                Some(clip_id),
                Some("開始が終了以降になります".to_string()),
            );
        }

        let mut updated = clip.clone();
        updated.start_pts = Some(start);
        updated.requested_in_pts = Some(requested_pts);
        self.commit_clip(
            requiring_review(updated, &clip),
            EditNotificationCode::StartChanged,
        )
    }

    /// 終了ハンドルのドラッグ: 要求位置を含めるため、それより後ろの安全境界
    /// （無ければ映像終端）へ吸着させて終了を設定する（ui-spec §4.2）。
    /// 開始と同一または逆転になる要求は拒否する。
    pub fn set_end_pts(&mut self, clip_id: Uuid, requested_pts: i64) -> EditResult {
        let Some(clip) = self.state.find(clip_id).cloned() else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        };

        // 要求位置そのものを含めるので、1 tick 後ろを下限にして天井を取る。
        let end = self.planner.snap_end_pts(requested_pts, 1);
        if let Some(start) = clip.start_pts
            && end <= start
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::OutBeforeStartRejected,
                Some(clip_id),
                Some("終了が開始以前になります".to_string()),
            );
        }

        let mut updated = clip.clone();
        updated.end_pts = Some(end);
        updated.requested_out_pts = Some(requested_pts);
        self.commit_clip(
            requiring_review(updated, &clip),
            EditNotificationCode::EndChanged,
        )
    }

    /// クリップ中央のドラッグ: 長さを保ったまま開始位置を安全境界へ吸着させる。
    pub fn set_clip_position(&mut self, clip_id: Uuid, requested_start_pts: i64) -> EditResult {
        let Some(clip) = self.state.find(clip_id).cloned() else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeIncomplete,
                Some(clip_id),
                None,
            );
        };
        let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeIncomplete,
                Some(clip_id),
                None,
            );
        };

        let duration = end - start;
        let latest_start = self
            .planner
            .video_start_pts()
            .max(self.planner.video_end_pts() - duration);
        // C# `Math.Clamp` と同じく min > max は例外（Rust では panic）。
        let requested = requested_start_pts.clamp(self.planner.video_start_pts(), latest_start);
        let mut new_start = self.planner.snap_start_pts(requested);
        if new_start > latest_start {
            new_start = self.planner.snap_start_pts(latest_start);
        }
        if new_start < self.planner.video_start_pts() {
            new_start = self.planner.video_start_pts();
        }
        let new_end = new_start
            .checked_add(duration)
            .expect("checked(newStart + duration) overflowed");
        if new_end > self.planner.video_end_pts()
            || !self.planner.is_on_safe_boundary(new_start, new_end)
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeOffBoundary,
                Some(clip_id),
                None,
            );
        }

        let mut updated = clip.clone();
        updated.start_pts = Some(new_start);
        updated.end_pts = Some(new_end);
        updated.requested_in_pts = Some(requested);
        updated.requested_out_pts = Some(
            requested
                .checked_add(duration)
                .expect("checked(requested + duration) overflowed"),
        );
        self.commit_clip(
            requiring_review(updated, &clip),
            EditNotificationCode::ClipMoved,
        )
    }

    /// クリップレーンの空き部分のドラッグ: 両端を吸着させた新しいクリップを作り、
    /// 対象にする（ui-spec §4.2）。開始 >= 終了は拒否し、完成範囲が既存クリップと
    /// 完全に重複する場合も拒否する（§4.5）。
    pub fn add_clip(&mut self, requested_start_pts: i64, requested_end_pts: i64) -> EditResult {
        if requested_start_pts >= requested_end_pts {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeEmptyOrReversed,
                None,
                Some("開始が終了以降になります".to_string()),
            );
        }
        let start = self.planner.snap_start_pts(requested_start_pts);
        let end = self.planner.snap_end_pts(requested_end_pts, 1);
        if end <= start {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeEmptyOrReversed,
                None,
                Some("開始が終了以降になります".to_string()),
            );
        }

        let clip = CutRange::new(
            Uuid::new_v4(),
            None,
            Some(requested_start_pts),
            Some(requested_end_pts),
            Some(start),
            Some(end),
            self.planner.video_time_base(),
        );
        if self.is_duplicate_of_another(&clip, clip.id) {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeFullyDuplicate,
                None,
                Some("完全に重複しています".to_string()),
            );
        }

        let mut clips = Vec::with_capacity(self.state.clips.len() + 1);
        clips.extend(self.state.clips.iter().cloned());
        clips.push(clip.clone());
        let mut next = self.state.clone();
        next.clips = clips;
        next.target_clip_id = Some(clip.id);
        self.record(next, EditNotificationCode::ClipCreated, Some(clip.id), None)
    }

    /// 提案から作ったクリップを追加し、対象にする
    /// （docs/auto-cut-learning-plan.md §6.1・§6.3）。
    ///
    /// `start_pts` は希望開始位置（この位置を含む）。安全境界へ床寄せして吸着する。
    /// `end_pts` は希望終了位置（**排他**。`CutRange::end_pts` と同じ意味）。希望範囲を
    /// 含む後ろの安全境界（無ければ映像終端）へ吸着する。
    /// `suggestion_id` は提案ID。`CutRange::suggestion_id` に残し、保存成功時の記録に使う。
    ///
    /// 吸着・逆転の拒否・完全重複の拒否は `add_clip` と同じ規則にする（保存計画に
    /// 入らない範囲を作らない）。作ったクリップは `ClipOrigin::Suggested` かつ
    /// `ReviewState::Pending` で、プレビュー再生を最後まで流して承認するまで
    /// 保存できない（不変条件 I2）。
    /// 終了は排他なので `snap_end_pts` には 1 tick 手前を渡す（提案の終端が既に
    /// 安全境界の上なら、その境界がそのまま終了になる）。
    pub fn add_suggested_clip(
        &mut self,
        start_pts: i64,
        end_pts: i64,
        suggestion_id: Uuid,
    ) -> EditResult {
        if start_pts >= end_pts {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeEmptyOrReversed,
                None,
                Some("開始が終了以降になります".to_string()),
            );
        }
        let start = self.planner.snap_start_pts(start_pts);
        let end = self.snap_exclusive_end_pts(end_pts);
        if end <= start {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeEmptyOrReversed,
                None,
                Some("開始が終了以降になります".to_string()),
            );
        }

        let mut clip = CutRange::new(
            Uuid::new_v4(),
            None,
            Some(start_pts),
            Some(end_pts),
            Some(start),
            Some(end),
            self.planner.video_time_base(),
        );
        clip.origin = ClipOrigin::Suggested;
        clip.suggestion_id = Some(suggestion_id);
        clip.review = ReviewState::Pending;
        if self.is_duplicate_of_another(&clip, clip.id) {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeFullyDuplicate,
                None,
                Some("完全に重複しています".to_string()),
            );
        }

        let mut clips = Vec::with_capacity(self.state.clips.len() + 1);
        clips.extend(self.state.clips.iter().cloned());
        clips.push(clip.clone());
        let mut next = self.state.clone();
        next.clips = clips;
        next.target_clip_id = Some(clip.id);
        self.record(next, EditNotificationCode::ClipCreated, Some(clip.id), None)
    }

    /// 提案クリップの確認状態を変える（docs/auto-cut-learning-plan.md §6.2）。
    ///
    /// 由来（`origin`）は変えない。状態を戻すかどうか（プレビューが最後まで流れて
    /// 承認できるか）は UI 層が判定し、ここは記録するだけ。手動クリップも呼べるが、
    /// その場合の既定値は `ReviewState::NotRequired`。
    ///
    /// 境界を動かす編集（`set_start_pts` / `set_end_pts` / `move_start_boundary` /
    /// `move_end_boundary` / `set_clip_position` / `split` / `apply_in` / `apply_out`）は、
    /// 提案クリップの範囲が変わった時点で自動的に `Pending` へ戻す（＝再プレビューが必要）。
    pub fn set_review(&mut self, clip_id: Uuid, review: ReviewState) -> EditResult {
        let Some(clip) = self.state.find(clip_id) else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        };

        if clip.review == review {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        }

        let clips: Vec<CutRange> = self
            .state
            .clips
            .iter()
            .map(|item| {
                if item.id == clip_id {
                    let mut updated = item.clone();
                    updated.review = review;
                    updated
                } else {
                    item.clone()
                }
            })
            .collect();

        let mut next = self.state.clone();
        next.clips = clips;
        self.record(next, EditNotificationCode::None, Some(clip_id), None)
    }

    /// 現在位置の直近の安全境界で2つに分ける（ui-spec §4.5）。
    /// 分割位置が対象クリップの端と一致する場合は分割しない。
    pub fn split(&mut self, display_pts: i64) -> EditResult {
        let Some(target) = self.state.target().cloned() else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoTargetChanged,
                None,
                None,
            );
        };
        let (Some(start), Some(end)) = (target.start_pts, target.end_pts) else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoTargetChanged,
                None,
                None,
            );
        };

        let cut = self
            .planner
            .boundaries()
            .ceiling(display_pts)
            .unwrap_or_else(|| self.planner.video_end_pts());
        if cut <= start || cut >= end {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::SplitAtEdgeIgnored,
                Some(target.id),
                None,
            );
        }

        let requested_out = target.requested_out_pts.unwrap_or(end);
        // 分割は前半・後半の両方の範囲が変わる。提案クリップなら両方とも再確認にする（§6.2）。
        let mut first_updated = target.clone();
        first_updated.end_pts = Some(cut);
        first_updated.requested_out_pts = Some(cut);
        let first_half = requiring_review(first_updated, &target);

        // 提案由来の分割は後半も提案として扱い、確認を引き継ぐ（提案IDと由来を残す）。
        let mut second_half = CutRange::new(
            Uuid::new_v4(),
            None,
            Some(cut),
            Some(end.min(cut.max(requested_out))),
            Some(cut),
            Some(end),
            target.video_time_base,
        );
        second_half.origin = target.origin;
        second_half.suggestion_id = target.suggestion_id;
        second_half.review = target.review;
        let second_half = requiring_review(second_half, &target);

        // 分割した後半が既存クリップと完全に一致するなら分割しない（ui-spec §4.5）。
        if self.is_duplicate_of_another(&second_half, second_half.id) {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeFullyDuplicate,
                Some(target.id),
                Some("分割すると既存のクリップと完全に重複します".to_string()),
            );
        }

        let mut clips: Vec<CutRange> = self
            .state
            .clips
            .iter()
            .map(|clip| {
                if clip.id == target.id {
                    first_half.clone()
                } else {
                    clip.clone()
                }
            })
            .collect();
        clips.push(second_half.clone());
        let mut next = self.state.clone();
        next.clips = clips;
        self.record(
            next,
            EditNotificationCode::ClipSplit,
            Some(target.id),
            Some(format_uuid_d(second_half.id)),
        )
    }

    /// 名前を変える。None または空白だけなら名前なしに戻す。
    /// 名前の妥当性検査は UI が行う（ui-spec §6）。
    pub fn rename(&mut self, clip_id: Uuid, name: Option<&str>) -> EditResult {
        let Some(clip) = self.state.find(clip_id) else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        };

        let normalized: Option<String> = match name {
            Some(n) if !n.trim().is_empty() => Some(n.trim().to_string()),
            _ => None,
        };
        if clip.name == normalized {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::ClipRenamed,
                Some(clip_id),
                None,
            );
        }

        let clips: Vec<CutRange> = self
            .state
            .clips
            .iter()
            .map(|item| {
                if item.id == clip_id {
                    let mut updated = item.clone();
                    updated.name = normalized.clone();
                    updated
                } else {
                    item.clone()
                }
            })
            .collect();

        let mut next = self.state.clone();
        next.clips = clips;
        self.record(
            next,
            EditNotificationCode::ClipRenamed,
            Some(clip_id),
            normalized,
        )
    }

    /// 一覧から削除する（範囲の削除。元動画や出力ファイルは消さない）。
    pub fn remove(&mut self, clip_id: Uuid) -> EditResult {
        if self.state.find(clip_id).is_none() {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        }

        let clips: Vec<CutRange> = self
            .state
            .clips
            .iter()
            .filter(|item| item.id != clip_id)
            .cloned()
            .collect();

        let mut next = self.state.clone();
        next.clips = clips;
        if next.target_clip_id == Some(clip_id) {
            next.target_clip_id = None;
        }
        self.record(next, EditNotificationCode::ClipRemoved, Some(clip_id), None)
    }

    /// 一覧行の ◀▶: 開始境界を1つ動かす。direction は -1（前）/ +1（次）。
    /// 0 は C# と同じく例外（panic）。
    pub fn move_start_boundary(&mut self, clip_id: Uuid, direction: i32) -> EditResult {
        let sign = normalize_direction(direction);
        let Some(clip) = self.state.find(clip_id).cloned() else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        };

        let Some(start) = clip.start_pts else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoBoundaryInDirection,
                Some(clip_id),
                None,
            );
        };

        let candidate = if sign < 0 {
            self.planner.previous_start_candidate(start)
        } else {
            self.planner.next_start_candidate(start)
        };
        let Some(value) = candidate else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoBoundaryInDirection,
                Some(clip_id),
                None,
            );
        };
        if let Some(end) = clip.end_pts
            && value >= end
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoBoundaryInDirection,
                Some(clip_id),
                None,
            );
        }

        let mut updated = clip.clone();
        updated.start_pts = Some(value);
        updated.requested_in_pts = Some(value);
        self.commit_clip(
            requiring_review(updated, &clip),
            EditNotificationCode::BoundaryMoved,
        )
    }

    /// 一覧行の ◀▶: 終了境界を1つ動かす。direction は -1（前）/ +1（次）。
    pub fn move_end_boundary(&mut self, clip_id: Uuid, direction: i32) -> EditResult {
        let sign = normalize_direction(direction);
        let Some(clip) = self.state.find(clip_id).cloned() else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(clip_id),
                None,
            );
        };

        let Some(end) = clip.end_pts else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoBoundaryInDirection,
                Some(clip_id),
                None,
            );
        };

        let candidate = if sign < 0 {
            self.planner.previous_end_candidate(end)
        } else {
            self.planner.next_end_candidate(end)
        };
        let Some(value) = candidate else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoBoundaryInDirection,
                Some(clip_id),
                None,
            );
        };
        if let Some(start) = clip.start_pts
            && value <= start
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NoBoundaryInDirection,
                Some(clip_id),
                None,
            );
        }

        let mut updated = clip.clone();
        updated.end_pts = Some(value);
        updated.requested_out_pts = Some(value);
        self.commit_clip(
            requiring_review(updated, &clip),
            EditNotificationCode::BoundaryMoved,
        )
    }

    pub fn undo(&mut self) -> EditResult {
        if self.cursor == 0 {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NothingToUndo,
                None,
                None,
            );
        }
        self.cursor -= 1;
        self.restore(EditNotificationCode::UndoApplied)
    }

    pub fn redo(&mut self) -> EditResult {
        if self.cursor >= self.history.len() - 1 {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::NothingToRedo,
                None,
                None,
            );
        }
        self.cursor += 1;
        self.restore(EditNotificationCode::RedoApplied)
    }

    /// セッション復元。履歴は初期化する（ui-spec §11）。
    pub fn load(&mut self, state: ClipSet) -> EditResult {
        self.history.clear();
        self.history.push(state.clone());
        self.cursor = 0;
        self.state = state;
        EditResult {
            state: self.state.clone(),
            notification: EditNotification::NONE,
            changed: false,
        }
    }

    /// 保存直前の検査。未完成・空・逆転・境界上にない・完全重複を検出する
    /// （ui-spec §4.5、design §4）。問題が無ければ空。除外対象のクリップは
    /// 保存計画にも含まれない。
    pub fn validate_before_export(&self) -> Vec<EditNotification> {
        let mut issues = Vec::new();
        let mut complete: Vec<&CutRange> = Vec::new();

        for clip in self.state.ordered_clips() {
            let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
                issues.push(EditNotification {
                    code: EditNotificationCode::RangeIncomplete,
                    clip_id: Some(clip.id),
                    detail: Some("未完成（開始または終了が未設定）".to_string()),
                });
                continue;
            };

            if end <= start {
                issues.push(EditNotification {
                    code: EditNotificationCode::RangeEmptyOrReversed,
                    clip_id: Some(clip.id),
                    detail: Some("長さがありません".to_string()),
                });
                continue;
            }

            if clip.is_awaiting_review() {
                issues.push(EditNotification {
                    code: EditNotificationCode::SuggestionNotReviewed,
                    clip_id: Some(clip.id),
                    detail: Some(
                        "提案が未確認です（プレビュー再生を最後まで流して承認してください）"
                            .to_string(),
                    ),
                });
                continue;
            }

            if !self.planner.is_start_boundary(start) || !self.planner.is_end_boundary(end) {
                issues.push(EditNotification {
                    code: EditNotificationCode::RangeOffBoundary,
                    clip_id: Some(clip.id),
                    detail: Some("安全境界の上にありません".to_string()),
                });
                continue;
            }

            if let Some(duplicate) = complete
                .iter()
                .find(|other| other.is_exact_duplicate_of(clip))
            {
                issues.push(EditNotification {
                    code: EditNotificationCode::RangeFullyDuplicate,
                    clip_id: Some(clip.id),
                    detail: Some(format!(
                        "並び順 {} 番と完全に重複しています",
                        self.state.ordinal_of(duplicate.id)
                    )),
                });
                continue;
            }

            complete.push(clip);
        }

        issues
    }

    /// 保存対象になるクリップの一覧。安全境界の外・空・逆転・完全重複は含まない。
    /// 容量見積もりと保存計画が同じ対象を使うためのもの。
    pub fn exportable_clips(&self) -> Vec<&CutRange> {
        selector::select(&self.planner, &self.state)
    }

    /// 保存を妨げるクリップの指摘（安全境界の外・完全重複）。未完成は含めない
    /// （除外してよいので）。保存ボタンを無効にする理由に使う（ui-spec §4.5・§6）。
    pub fn blocking_export_issues(&self) -> Vec<EditNotification> {
        selector::blocking_issues(&self.planner, &self.state)
    }

    /// 提案クリップのうちまだ確認されていない件数。保存ボタンの無効理由に使う
    /// （docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。
    pub fn pending_review_count(&self) -> usize {
        self.state
            .clips
            .iter()
            .filter(|clip| clip.is_awaiting_review())
            .count()
    }

    /// 排他の終了位置を含む安全境界へ吸着させる（映像終端も候補）。
    fn snap_exclusive_end_pts(&self, end_pts_exclusive: i64) -> i64 {
        if end_pts_exclusive == i64::MIN {
            self.planner.video_start_pts()
        } else {
            self.planner.snap_end_pts(end_pts_exclusive - 1, 1)
        }
    }

    fn create_clip(
        &mut self,
        start_pts: Option<i64>,
        end_pts: Option<i64>,
        requested_in: Option<i64>,
        requested_out: Option<i64>,
    ) -> EditResult {
        let clip = CutRange::new(
            Uuid::new_v4(),
            None,
            requested_in,
            requested_out,
            start_pts,
            end_pts,
            self.planner.video_time_base(),
        );
        let mut clips = Vec::with_capacity(self.state.clips.len() + 1);
        clips.extend(self.state.clips.iter().cloned());
        clips.push(clip.clone());
        let mut next = self.state.clone();
        next.clips = clips;
        next.target_clip_id = Some(clip.id);
        self.record(next, EditNotificationCode::ClipCreated, Some(clip.id), None)
    }

    /// 1つのクリップを差し替える。完全重複になる場合は編集を拒否する（ui-spec §4.5）。
    fn commit_clip(&mut self, updated: CutRange, code: EditNotificationCode) -> EditResult {
        let Some(current) = self.state.find(updated.id) else {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::None,
                Some(updated.id),
                None,
            );
        };

        if *current == updated {
            return EditResult::unchanged(self.state.clone(), code, Some(updated.id), None);
        }

        if updated.is_complete() && self.is_duplicate_of_another(&updated, updated.id) {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeFullyDuplicate,
                Some(updated.id),
                Some("完全に重複しています".to_string()),
            );
        }

        let clips: Vec<CutRange> = self
            .state
            .clips
            .iter()
            .map(|item| {
                if item.id == updated.id {
                    updated.clone()
                } else {
                    item.clone()
                }
            })
            .collect();

        let mut next = self.state.clone();
        next.clips = clips;
        self.record(next, code, Some(updated.id), None)
    }

    /// 完成した範囲のうち、完全に重複している組の後ろ側の ID。無ければ None。
    fn find_first_duplicate(clips: &[CutRange]) -> Option<Uuid> {
        let mut complete: Vec<&CutRange> = Vec::with_capacity(clips.len());
        for clip in clips {
            if !clip.is_complete() {
                continue;
            }
            for other in &complete {
                if other.is_exact_duplicate_of(clip) {
                    return Some(clip.id);
                }
            }
            complete.push(clip);
        }
        None
    }

    /// 完成した範囲のうち完全に重複している組の数。
    fn duplicate_pair_count(clips: &[CutRange]) -> usize {
        let complete: Vec<&CutRange> = clips.iter().filter(|clip| clip.is_complete()).collect();
        let mut count = 0;
        for (index, clip) in complete.iter().enumerate() {
            for other in &complete[..index] {
                if other.is_exact_duplicate_of(clip) {
                    count += 1;
                }
            }
        }
        count
    }

    fn is_duplicate_of_another(&self, clip: &CutRange, exclude_id: Uuid) -> bool {
        self.state
            .clips
            .iter()
            .any(|other| other.id != exclude_id && other.is_exact_duplicate_of(clip))
    }

    /// 編集を1操作として履歴へ積む。上限を超えた古い履歴は捨てる。
    /// 不変条件として、完成した範囲が完全に重複する状態は作らない（ui-spec §4.5）。
    /// 個別の経路（I/O・ドラッグ・分割）で検出し損ねても、ここで編集自体を拒否する。
    fn record(
        &mut self,
        mut next: ClipSet,
        code: EditNotificationCode,
        clip_id: Option<Uuid>,
        detail: Option<String>,
    ) -> EditResult {
        // 既に重複を含む状態（Load で復元した場合）は、新しい重複を増やさない限り通す。
        if Self::duplicate_pair_count(&next.clips) > Self::duplicate_pair_count(&self.state.clips)
            && let Some(duplicate_id) = Self::find_first_duplicate(&next.clips)
        {
            return EditResult::unchanged(
                self.state.clone(),
                EditNotificationCode::RangeFullyDuplicate,
                Some(duplicate_id),
                Some(detail.unwrap_or_else(|| "完全に重複しています".to_string())),
            );
        }

        next.revision = self
            .state
            .revision
            .checked_add(1)
            .expect("checked(State.Revision + 1) overflowed");
        if self.cursor < self.history.len() - 1 {
            self.history.truncate(self.cursor + 1);
        }
        self.history.push(next.clone());
        if self.history.len() > UNDO_LIMIT + 1 {
            let excess = self.history.len() - (UNDO_LIMIT + 1);
            self.history.drain(0..excess);
        }
        self.cursor = self.history.len() - 1;
        self.state = next;
        EditResult {
            state: self.state.clone(),
            notification: EditNotification {
                code,
                clip_id,
                detail,
            },
            changed: true,
        }
    }

    /// スナップショットへ戻す。対象の切り替えは履歴に含めないので、
    /// 残っていれば現在の対象を維持する。
    fn restore(&mut self, code: EditNotificationCode) -> EditResult {
        let snapshot = self.history[self.cursor].clone();
        let mut restored = snapshot;
        restored.target_clip_id = self
            .state
            .target_clip_id
            .filter(|id| restored.find(*id).is_some());
        self.state = restored;
        EditResult {
            state: self.state.clone(),
            notification: EditNotification {
                code,
                clip_id: None,
                detail: None,
            },
            changed: true,
        }
    }
}

/// 提案クリップの実効範囲が変わったら確認状態を `ReviewState::Pending` へ戻す
/// （docs/auto-cut-learning-plan.md §6.1・§6.2）。
///
/// 承認できるのは「その (開始, 終了) に対するプレビュー再生が最後まで流れた」
/// クリップだけなので、範囲が変われば確認は無効になる。希望位置
/// （`requested_in_pts` / `requested_out_pts`）だけの変化では戻さない
/// （実際に保存される範囲は変わらないため）。手動クリップは確認が要らないので触らない。
///
/// Undo/Redo はクリップ集合ごと履歴から戻すので、承認済みから未確認へ戻った状態も
/// そのまま復元される（記録単位で戻るため、この状態遷移に追加の実装は要らない）。
fn requiring_review(mut updated: CutRange, previous: &CutRange) -> CutRange {
    if updated.origin == ClipOrigin::Suggested
        && (updated.start_pts != previous.start_pts || updated.end_pts != previous.end_pts)
    {
        updated.review = ReviewState::Pending;
    }
    updated
}

/// C# `NormalizeDirection`: <0 → -1, >0 → +1, 0 → ArgumentOutOfRangeException。
fn normalize_direction(direction: i32) -> i32 {
    match direction.cmp(&0) {
        Ordering::Less => -1,
        Ordering::Greater => 1,
        Ordering::Equal => panic!("direction must be -1 or +1 (direction: {direction})"),
    }
}

fn format_uuid_d(id: Uuid) -> String {
    crate::editing::format_uuid_d(id)
}
