//! 学習例の件数と評価成績から自動化レベルを決める（docs/auto-cut-learning-plan.md §5.7）。
//!
//! 表の条件をすべて満たす最も高いレベルを「目標」として求め、そこから **1 段ずつ**
//! 上げ下げする。実データで 2 段以上いっぺんに動くと、何が効いたのか分からなくなるため
//! （計画書 §5.7 の降格も「1 段下げる」）。
//!
//! 設定された上限（「提案まで」など）は目標より上へは進まない。上限で止めたときは
//! 降格として扱わない（実績が悪いのではなく、設定で止めているだけ）。
//!
//! **どのレベルでも保存の開始と削除は人の明示操作**（不変条件 I3）。
//! このモジュールは「どこまで自動で下書きを置くか」だけを決める。
//!
//! C# `ClipTrim.Core.Learning.AutomationPolicy` / `LevelAssessment` / `AutomationThresholds`
//! / `RecentOutcomeSummary` / `LevelDecision` / `LearningPanelView` / `LearningPanelSummary`。
//! （`ILearningPanelProvider` / `IAutomationLevelStore` は app/storage 層の口なので
//! core には移植しない。）

use super::AutomationLevel;
use super::examples::{LearningExample, LearningOutcome, LearningOutcomeResult};
use super::models::shape::quantile;

/// 自動化レベルを上げ下げする材料（docs/auto-cut-learning-plan.md §5.7）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelAssessment {
    /// 学習例（録画）の数。
    pub example_count: i32,
    /// 交差検証のクリップ再現率。
    pub clip_recall: f64,
    /// 境界誤差の中央値（セグメント数）。
    pub boundary_error_median_segments: f64,
    /// 直近 10 本の却下率（0〜1）。記録が無ければ 0。
    pub recent_rejection_rate: f64,
    /// 直近 10 本の無修正率（0〜1）。記録が無ければ 0。
    pub recent_unchanged_rate: f64,
    /// 直近 10 本の手動追加（見逃し）の件数。
    pub recent_manual_added: i32,
    /// 直近 10 本の実績として数えた録画の数（0 なら実績なし）。
    pub recent_recording_count: i32,
}

/// 直近の実績を見る録画数の既定値（`RECENT_WINDOW` と同じ）。
pub const RECENT_WINDOW_LIMIT: usize = RECENT_WINDOW;

impl LevelAssessment {
    /// 実績が 1 件も無いときの材料（収集のみ）。
    pub fn none() -> Self {
        Self {
            example_count: 0,
            clip_recall: 0.0,
            boundary_error_median_segments: 0.0,
            recent_rejection_rate: 0.0,
            recent_unchanged_rate: 0.0,
            recent_manual_added: 0,
            recent_recording_count: 0,
        }
    }

    /// 学習例と交差検証の成績から材料を作る（docs/auto-cut-learning-plan.md §5.7）。
    ///
    /// - `examples`: 学習例（除外済みは数えない）。
    /// - `clip_recall`: 交差検証のクリップ再現率（現行モデルの値）。
    /// - `boundary_error_median_segments`: 交差検証の境界誤差の中央値（セグメント数）。
    /// - `window`: 直近の実績として見る録画数。
    pub fn create(
        examples: &[LearningExample],
        clip_recall: f64,
        boundary_error_median_segments: f64,
        window: usize,
    ) -> Self {
        let trainable = examples.iter().filter(|e| e.is_trainable()).count() as i32;
        let recent = summarize_recent_outcomes(examples, window);
        Self {
            example_count: trainable,
            clip_recall,
            boundary_error_median_segments,
            recent_rejection_rate: recent.rejection_rate,
            recent_unchanged_rate: recent.unchanged_rate,
            recent_manual_added: recent.manual_added,
            recent_recording_count: recent.recording_count,
        }
    }
}

/// 自動化レベルのしきい値（既定は計画書 §5.7 の表。設定で変えられる）。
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
    /// 計画書 §5.7 の表の既定値。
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
    /// 設定から読んだ値でも安全に使えるようにする（範囲外・非有限の値はその項目だけ既定へ戻す）。
    /// 設定ファイルが壊れていても、学習の判定が「常に収集」や「常に連続確認」に固まらないようにする。
    pub fn normalized(&self) -> Self {
        let default = Self::default();
        Self {
            suggest_examples: at_least_one(self.suggest_examples, default.suggest_examples),
            suggest_recall: ratio(self.suggest_recall, default.suggest_recall),
            draft_examples: at_least_one(self.draft_examples, default.draft_examples),
            draft_recall: ratio(self.draft_recall, default.draft_recall),
            draft_maximum_boundary_error: not_negative(
                self.draft_maximum_boundary_error,
                default.draft_maximum_boundary_error,
            ),
            draft_maximum_rejection_rate: ratio(
                self.draft_maximum_rejection_rate,
                default.draft_maximum_rejection_rate,
            ),
            queue_examples: at_least_one(self.queue_examples, default.queue_examples),
            queue_minimum_unchanged_rate: ratio(
                self.queue_minimum_unchanged_rate,
                default.queue_minimum_unchanged_rate,
            ),
            queue_maximum_manual_added: not_negative_int(
                self.queue_maximum_manual_added,
                default.queue_maximum_manual_added,
            ),
        }
    }
}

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

/// 直近の実績（`LearningExample::commits`）の要約（docs/auto-cut-learning-plan.md §5.6・§7.3）。
#[derive(Debug, Clone, PartialEq)]
pub struct RecentOutcomeSummary {
    /// 実績として数えた録画の数。
    pub recording_count: i32,
    /// そのまま使えた（無修正で保存された）録画の数。
    pub unchanged_count: i32,
    /// 境界を動かして保存された録画の数。
    pub edited_count: i32,
    /// 提案が 1 件以上却下された録画の数。
    pub rejected_recording_count: i32,
    /// 無修正率（`unchanged_count` / `recording_count`）。
    pub unchanged_rate: f64,
    /// 却下率（却下された提案 / 対応付けられた提案）。
    pub rejection_rate: f64,
    /// 境界のずれの中央値（セグメント数。開始・終了の大きい方）。
    pub boundary_error_median_segments: f64,
    /// 手動で足したクリップ（見逃し）の合計。
    pub manual_added: i32,
}

impl RecentOutcomeSummary {
    /// 実績が 1 件も無いときの値。
    pub fn empty() -> Self {
        Self {
            recording_count: 0,
            unchanged_count: 0,
            edited_count: 0,
            rejected_recording_count: 0,
            unchanged_rate: 0.0,
            rejection_rate: 0.0,
            boundary_error_median_segments: 0.0,
            manual_added: 0,
        }
    }

    /// 境界が動いた 1 件のずれ（セグメント数。開始・終了の大きい方）。
    pub fn shift(outcome: &LearningOutcome) -> i32 {
        outcome
            .start_shift_segments
            .abs()
            .max(outcome.end_shift_segments.abs())
    }
}

/// レベルの判定結果。
#[derive(Debug, Clone)]
pub struct LevelDecision {
    /// 判定した自動化レベル。
    pub level: AutomationLevel,
    /// 適用した上限レベル。
    pub cap: AutomationLevel,
    /// 降格したか（直近の実績が条件を割った）。
    pub demoted: bool,
    /// 人に見せる理由（「学習 12 本」など）。
    pub reasons: Vec<String>,
    /// 次のレベルに必要なもの。最大レベルなら None。
    pub next_requirement: Option<String>,
    /// 通知帯へ出す 1 行（昇格・降格したときだけ。無ければ None）。
    pub notice: Option<String>,
}

impl LevelDecision {
    /// 上限で頭打ちになったか（設定で上げられない状態）。
    pub fn limited_by_cap(&self) -> bool {
        self.level == self.cap && self.cap < AutomationLevel::Queue
    }
}

/// 学習パネルの 1 画面分（docs/auto-cut-learning-plan.md §7.3）。
///
/// **表示（XAML）は UI 側の担当**。ここは「どの数値を、どの順で、どの文にするか」までを
/// 確定させる場所で、UI からそのまま読める形にしてある。
#[derive(Debug, Clone)]
pub struct LearningPanelView {
    /// 現在の自動化レベル。
    pub level: AutomationLevel,
    /// 上限レベル。
    pub cap: AutomationLevel,
    /// レベルの表示名（「提案」など）。
    pub level_label: String,
    /// ヘッダーのチップに出す 1 行（「学習 12 本・提案」）。
    pub headline: String,
    /// 学習例（録画）の数。
    pub example_count: i32,
    /// 次のレベルに必要な学習例の数。
    pub required_example_count: i32,
    /// 次のレベル。最大レベル・上限で頭打ちなら None。
    pub next_level: Option<AutomationLevel>,
    /// 次のレベルまでの条件（平易な文）。無ければ None。
    pub next_requirement: Option<String>,
    /// 現在使っているモデルの ID。
    pub model_id: Option<String>,
    /// 通知帯へ出す 1 行（昇格・降格したときだけ）。
    pub notice: Option<String>,
    /// 直近の実績で 1 段下がったか。
    pub demoted: bool,
    /// 上限の設定で頭打ちになっているか。
    pub limited_by_cap: bool,
    /// 直近 10 本の実績。
    pub recent: RecentOutcomeSummary,
    /// 直近 10 本の実績を 1 文にしたもの。
    pub recent_sentence: String,
    /// 判定の理由（学習パネルの補足）。
    pub reasons: Vec<String>,
}

/// 直近 10 本の実績を 1 文にする（計画書 §7.3 の例文と同じ形）。
///
/// 「そのまま使えた 3 本／境界のずれ 中央値 1 つ／見逃し 4 場面」。
/// 実績が無いときは「まだ無い」とだけ言い、0 本に見せない。
pub fn recent_sentence(recent: &RecentOutcomeSummary) -> String {
    if recent.recording_count == 0 {
        return "直近 10 本の実績はまだありません".to_string();
    }

    let boundary = format_one_decimal(recent.boundary_error_median_segments);
    format!(
        "そのまま使えた {} 本／境界のずれ 中央値 {boundary} つ／見逃し {} 場面",
        recent.unchanged_count, recent.manual_added
    )
}

/// 判定結果と実績から 1 画面分を作る。
pub fn learning_panel_view(
    decision: &LevelDecision,
    assessment: &LevelAssessment,
    recent: RecentOutcomeSummary,
    model_id: Option<String>,
    required_example_count: i32,
) -> LearningPanelView {
    let next_level = if decision.level < AutomationLevel::Queue {
        Some(match decision.level {
            AutomationLevel::Collecting => AutomationLevel::Suggest,
            AutomationLevel::Suggest => AutomationLevel::Draft,
            _ => AutomationLevel::Queue,
        })
    } else {
        None
    };
    let headline = format!(
        "学習 {} 本・{}",
        assessment.example_count,
        level_name(decision.level)
    );

    LearningPanelView {
        level: decision.level,
        cap: decision.cap,
        level_label: level_name(decision.level).to_string(),
        headline,
        example_count: assessment.example_count,
        required_example_count,
        next_level,
        next_requirement: decision.next_requirement.clone(),
        model_id,
        notice: decision.notice.clone(),
        demoted: decision.demoted,
        limited_by_cap: decision.limited_by_cap(),
        recent: recent.clone(),
        recent_sentence: recent_sentence(&recent),
        reasons: decision.reasons.clone(),
    }
}

/// 次のレベルまでに必要な学習例の数（最大レベル・上限で頭打ちなら 0）。
pub fn required_examples_for(
    level: AutomationLevel,
    thresholds: Option<&AutomationThresholds>,
) -> i32 {
    let limits = thresholds.copied().unwrap_or_default().normalized();
    match level {
        AutomationLevel::Collecting => limits.suggest_examples,
        AutomationLevel::Suggest => limits.draft_examples,
        AutomationLevel::Draft => limits.queue_examples,
        _ => 0,
    }
}

/// 昇降格の履歴として見る録画数。
pub const RECENT_WINDOW: usize = 10;

/// レベルを判定する。
///
/// - `assessment`: 学習例の件数と評価成績。
/// - `cap`: 上限レベル（既定は `Queue`）。
/// - `thresholds`: しきい値。None なら既定。
/// - `previous_level`: 前回のレベル。None なら前回が無い（初回）として、目標のレベルをそのまま使う。
pub fn evaluate(
    assessment: &LevelAssessment,
    cap: AutomationLevel,
    thresholds: Option<&AutomationThresholds>,
    previous_level: Option<AutomationLevel>,
) -> LevelDecision {
    let limits = thresholds.copied().unwrap_or_default().normalized();
    let mut reasons: Vec<String> = Vec::with_capacity(4);

    let target = target_level(assessment, Some(&limits));
    let mut demoted = false;
    let mut promoted = false;
    let mut level = target;

    if let Some(previous) = previous_level {
        if target > previous {
            // 昇格は 1 段ずつ（目標まで届いていても、まず 1 段）。
            level = next_level_up(previous);
            promoted = true;
            if level < target {
                reasons.push(format!(
                    "条件は満たしていますが、1 段ずつ上げるため {} → {} にしました",
                    level_name(previous),
                    level_name(level)
                ));
            }
        } else if target < previous {
            // 降格も 1 段ずつ（計画書 §5.7「直近 10 本の実績が条件を割ったら 1 段下げる」）。
            level = prev_level_down(previous);
            demoted = true;
        }
    }

    // ---- 上限（「提案まで」などの固定）----
    let limited_by_cap = target > cap;
    if level > cap {
        level = cap;
    }

    if limited_by_cap {
        demoted = false;
        promoted = false;
        reasons.push(format!("上限の設定（{}）に合わせています", level_name(cap)));
    }

    // 上限で止めたときは昇降格の通知を出さない（設定で止めているだけで、実績の話ではない）。
    let notice = if limited_by_cap {
        None
    } else if demoted {
        Some(format!(
            "直近の実績が条件を下回ったため {} → {} に下げました",
            level_name(previous_level.unwrap_or(AutomationLevel::Collecting)),
            level_name(level)
        ))
    } else if promoted {
        Some(format!(
            "実績が条件に届いたため {} → {} に上げました",
            level_name(previous_level.unwrap_or(AutomationLevel::Collecting)),
            level_name(level)
        ))
    } else {
        None
    };

    reasons.insert(
        0,
        format!(
            "学習 {} 本・レベル {}（{}）",
            assessment.example_count,
            level as i32,
            level_name(level)
        ),
    );
    if assessment.example_count > 0 && assessment.clip_recall > 0.0 {
        reasons.push(format!(
            "クリップ再現率 {:.0}%・境界のずれ 中央値 {}",
            assessment.clip_recall * 100.0,
            format_one_decimal(assessment.boundary_error_median_segments)
        ));
    }

    if let Some(notice_text) = &notice {
        reasons.insert(1, notice_text.clone());
    }

    let next = next_requirement(level, assessment, Some(&limits));
    LevelDecision {
        level,
        cap,
        demoted,
        reasons,
        next_requirement: next,
        notice,
    }
}

/// 条件（表）だけから見た目標のレベル。
pub fn target_level(
    assessment: &LevelAssessment,
    thresholds: Option<&AutomationThresholds>,
) -> AutomationLevel {
    let limits = thresholds.copied().unwrap_or_default().normalized();

    let suggest_ready = assessment.example_count >= limits.suggest_examples
        && assessment.clip_recall >= limits.suggest_recall;
    if !suggest_ready {
        return AutomationLevel::Collecting;
    }

    let draft_ready = assessment.example_count >= limits.draft_examples
        && assessment.clip_recall >= limits.draft_recall
        && assessment.boundary_error_median_segments <= limits.draft_maximum_boundary_error
        && assessment.recent_rejection_rate <= limits.draft_maximum_rejection_rate;
    if !draft_ready {
        return AutomationLevel::Suggest;
    }

    let queue_ready = assessment.example_count >= limits.queue_examples
        && assessment.recent_recording_count > 0
        && assessment.recent_unchanged_rate >= limits.queue_minimum_unchanged_rate
        && assessment.recent_manual_added <= limits.queue_maximum_manual_added;
    if queue_ready {
        AutomationLevel::Queue
    } else {
        AutomationLevel::Draft
    }
}

/// 次のレベルへ進むのに足りないもの（レベル最大なら None）。
pub fn next_requirement(
    level: AutomationLevel,
    assessment: &LevelAssessment,
    thresholds: Option<&AutomationThresholds>,
) -> Option<String> {
    let limits = thresholds.copied().unwrap_or_default().normalized();
    match level {
        AutomationLevel::Collecting => Some(format!(
            "あと {} 本で提案を始めます",
            (limits.suggest_examples - assessment.example_count).max(0)
        )),
        AutomationLevel::Suggest => Some(if assessment.example_count < limits.draft_examples {
            format!(
                "あと {} 本で下書き配置",
                limits.draft_examples - assessment.example_count
            )
        } else {
            format!("再現率 {:.0}% で下書き配置", limits.draft_recall * 100.0)
        }),
        AutomationLevel::Draft => Some(if assessment.example_count < limits.queue_examples {
            format!(
                "あと {} 本で連続確認",
                limits.queue_examples - assessment.example_count
            )
        } else {
            "直近の成績が条件に達すると連続確認".to_string()
        }),
        _ => None,
    }
}

/// レベルの表示名（「収集中」「提案」など）。
pub fn level_name(level: AutomationLevel) -> &'static str {
    match level {
        AutomationLevel::Collecting => "収集中",
        AutomationLevel::Suggest => "提案",
        AutomationLevel::Draft => "下書き",
        AutomationLevel::Queue => "連続確認",
    }
}

/// 直近の実績（`LearningCommit` の履歴）を要約する（docs/auto-cut-learning-plan.md §5.6）。
///
/// 無修正率は「提案がそのまま最終結果になった録画の割合」。境界を 1 つでも動かした録画は
/// 無修正に数えない（動かした事実は「そのままでは使えなかった」ことを意味する）。
/// 境界のずれは開始・終了の大きい方を 1 件として集め、最後に中央値へする
/// （録画ごとの平均を使うと、短い録画と長い録画が同じ重みになるため）。
///
/// - `examples`: 学習例。
/// - `window`: 見る録画数（既定 10）。
pub fn summarize_recent_outcomes(
    examples: &[LearningExample],
    window: usize,
) -> RecentOutcomeSummary {
    // 更新順（新しい順）に window 本。除外済み・学習不能は数えない。
    // 同時刻は元の並びを保つ（安定ソート＝決定的）。
    let mut ordered: Vec<&LearningExample> = examples
        .iter()
        .filter(|example| example.is_trainable() && !example.commits.is_empty())
        .collect();
    ordered.sort_by_key(|example| std::cmp::Reverse(example.updated_at));
    ordered.truncate(window.max(1));

    if ordered.is_empty() {
        return RecentOutcomeSummary::empty();
    }

    let mut considered = 0;
    let mut unchanged = 0;
    let mut edited = 0;
    let mut rejected_recordings = 0;
    let mut rejected_outcomes = 0;
    let mut total_outcomes = 0;
    let mut manual_added = 0;
    let mut shifts: Vec<f64> = Vec::new();

    for example in ordered {
        let last = example.commits.last().expect("commits 非空");
        if last.outcomes.is_empty() && last.suggestion.is_none() {
            continue;
        }

        considered += 1;
        manual_added += last.manual_added;

        let mut any_rejected = false;
        let mut any_edited = false;
        for outcome in &last.outcomes {
            total_outcomes += 1;
            if outcome.result == LearningOutcomeResult::Rejected {
                rejected_outcomes += 1;
                any_rejected = true;
                continue;
            }

            let shift = RecentOutcomeSummary::shift(outcome);
            shifts.push(shift as f64);
            // 「動かした」はずれ量ではなく結果の種類で判定する。ずれは特徴量の抽出が
            // 済んだ時点で埋め直されるので、抽出前のコミットでは 0 のまま残りうるため。
            if outcome.result == LearningOutcomeResult::Edited || shift > 0 {
                any_edited = true;
            }
        }

        // 提案 0 件（outcomes が空）で見逃し手動追加した録画は「無修正でそのまま使えた」に数えない。
        if any_rejected {
            rejected_recordings += 1;
        } else if any_edited {
            edited += 1;
        } else if !last.outcomes.is_empty() {
            unchanged += 1;
        }
    }

    if considered == 0 {
        return RecentOutcomeSummary::empty();
    }

    RecentOutcomeSummary {
        recording_count: considered,
        unchanged_count: unchanged,
        edited_count: edited,
        rejected_recording_count: rejected_recordings,
        unchanged_rate: unchanged as f64 / considered as f64,
        rejection_rate: if total_outcomes > 0 {
            rejected_outcomes as f64 / total_outcomes as f64
        } else {
            0.0
        },
        boundary_error_median_segments: if shifts.is_empty() {
            0.0
        } else {
            quantile(&shifts, 0.5)
        },
        manual_added,
    }
}

fn next_level_up(level: AutomationLevel) -> AutomationLevel {
    match level {
        AutomationLevel::Collecting => AutomationLevel::Suggest,
        AutomationLevel::Suggest => AutomationLevel::Draft,
        _ => AutomationLevel::Queue,
    }
}

fn prev_level_down(level: AutomationLevel) -> AutomationLevel {
    match level {
        AutomationLevel::Queue => AutomationLevel::Draft,
        AutomationLevel::Draft => AutomationLevel::Suggest,
        _ => AutomationLevel::Collecting,
    }
}

/// "0.#"（小数 1 桁、0 なら省略）。
fn format_one_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded:.1}")
    }
}
