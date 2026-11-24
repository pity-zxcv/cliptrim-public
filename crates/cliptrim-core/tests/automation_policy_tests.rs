//! 自動化レベルの昇降格（docs/auto-cut-learning-plan.md §5.7）。
//! C# `AutomationPolicyTests` の移植。
//!
//! ここで固定するのは、与えた CV 値に対して昇降格の規則が正しく動くこと
//! （1 段ずつ・上限つき・しきい値を差し替えられること）。

mod common;

use cliptrim_core::learning::automation_policy::{
    AutomationThresholds, LevelAssessment, RECENT_WINDOW, RecentOutcomeSummary, evaluate,
    learning_panel_view, next_requirement, recent_sentence, required_examples_for,
    summarize_recent_outcomes, target_level,
};
use cliptrim_core::learning::datetime::DateTimeOffset;
use cliptrim_core::learning::examples::{
    LearningCommit, LearningExample, LearningOutcome, LearningOutcomeResult, LearningRange,
};
use cliptrim_core::learning::{AutomationLevel, FEATURE_SCHEMA_VERSION};
use uuid::Uuid;

fn assessment(
    examples: i32,
    recall: f64,
    boundary: f64,
    rejection: f64,
    unchanged: f64,
    manual_added: i32,
    recent: i32,
) -> LevelAssessment {
    LevelAssessment {
        example_count: examples,
        clip_recall: recall,
        boundary_error_median_segments: boundary,
        recent_rejection_rate: rejection,
        recent_unchanged_rate: unchanged,
        recent_manual_added: manual_added,
        recent_recording_count: recent,
    }
}

/// レベル 3 の条件をすべて満たす材料（40 本・再現率 0.95・境界 0・無修正 0.8）。
fn excellent() -> LevelAssessment {
    assessment(40, 0.95, 0.0, 0.0, 0.8, 0, 10)
}

#[test]
fn 条件を満たしたら1段上がる() {
    // 例 12 本・再現率 0.7 はレベル 1 の条件（例 5 本以上・再現率 0.60 以上）を満たす。
    let decision = evaluate(
        &assessment(12, 0.70, 1.0, 0.1, 0.5, 0, 10),
        AutomationLevel::Queue,
        None,
        Some(AutomationLevel::Collecting),
    );

    assert_eq!(AutomationLevel::Suggest, decision.level);
    assert!(!decision.demoted);
    let notice = decision.notice.as_ref().expect("昇格の通知がある");
    assert!(notice.contains("上げました"));
    assert!(notice.contains("提案"));
}

#[test]
fn 条件を2段分満たしても1段ずつ上げる() {
    let excellent_assessment = excellent();
    let decision = evaluate(
        &excellent_assessment,
        AutomationLevel::Queue,
        None,
        Some(AutomationLevel::Collecting),
    );

    // 条件だけならレベル 3 だが、前回が収集中なので 1 段だけ。
    assert_eq!(
        AutomationLevel::Queue,
        target_level(&excellent_assessment, None)
    );
    assert_eq!(AutomationLevel::Suggest, decision.level);
    assert!(!decision.demoted);
    assert!(
        decision
            .reasons
            .iter()
            .any(|reason| reason.contains("1 段ずつ"))
    );
}

#[test]
fn 前回が無いときは条件のレベルをそのまま使う() {
    let decision = evaluate(&excellent(), AutomationLevel::Queue, None, None);

    assert_eq!(AutomationLevel::Queue, decision.level);
    assert!(decision.notice.is_none());
    assert!(!decision.demoted);
}

#[test]
fn 直近の実績が条件を割ったら1段下がる() {
    // 再現率 0.5 はレベル 1 の条件（0.60）を割るので、目標は「収集中」。
    let decision = evaluate(
        &assessment(40, 0.50, 2.0, 0.4, 0.2, 3, 10),
        AutomationLevel::Queue,
        None,
        Some(AutomationLevel::Queue),
    );

    // 目標は 0 だが、降格は 1 段ずつ（計画書 §5.7）。
    assert_eq!(AutomationLevel::Draft, decision.level);
    assert!(decision.demoted);
    let notice = decision.notice.as_ref().expect("降格の通知がある");
    assert!(notice.contains("下げました"));
    assert!(notice.contains("連続確認"));
    assert!(notice.contains("下書き"));
}

#[test]
fn 降格の理由は通知帯の1行に入る() {
    let decision = evaluate(
        &assessment(20, 0.40, 3.0, 0.5, 0.1, 4, 10),
        AutomationLevel::Queue,
        None,
        Some(AutomationLevel::Draft),
    );

    assert_eq!(AutomationLevel::Suggest, decision.level);
    assert!(decision.demoted);
    // 通知帯へ出す 1 行（それ以外の理由は学習パネル側の補足）。
    let found: Vec<_> = decision
        .reasons
        .iter()
        .filter(|reason| reason.contains("下げました"))
        .collect();
    assert_eq!(1, found.len());
    assert_eq!(&decision.notice.clone().unwrap(), found[0]);
}

#[test]
fn 上限で固定したレベルを超えて昇格しない() {
    let decision = evaluate(
        &excellent(),
        AutomationLevel::Suggest,
        None,
        Some(AutomationLevel::Collecting),
    );

    assert_eq!(AutomationLevel::Suggest, decision.level);
    assert!(decision.limited_by_cap());
    assert!(!decision.demoted, "上限で止めただけなので降格ではない");
    assert!(decision.notice.is_none());
    assert!(
        decision
            .reasons
            .iter()
            .any(|reason| reason.contains("上限"))
    );
}

#[test]
fn 上限を下げても降格として扱わない() {
    // 実績は良い（目標 3）が、上限を 1 に固定している。降格ではない。
    let decision = evaluate(
        &excellent(),
        AutomationLevel::Suggest,
        None,
        Some(AutomationLevel::Draft),
    );

    assert_eq!(AutomationLevel::Suggest, decision.level);
    assert!(!decision.demoted);
    assert!(decision.notice.is_none());
}

#[test]
fn しきい値は設定で変えられる() {
    let value = assessment(3, 0.65, 0.0, 0.0, 0.0, 0, 0);

    // 既定（5 本・0.60）ではまだ提案しない。
    let defaults = evaluate(&value, AutomationLevel::Queue, None, None);
    assert_eq!(AutomationLevel::Collecting, defaults.level);

    // 3 本・0.60 に緩めれば提案を始める。
    let relaxed = AutomationThresholds {
        suggest_examples: 3,
        ..AutomationThresholds::default()
    };
    let relaxed_decision = evaluate(&value, AutomationLevel::Queue, Some(&relaxed), None);
    assert_eq!(AutomationLevel::Suggest, relaxed_decision.level);

    // 再現率のしきい値を上げれば、同じデータでも提案しない。
    let strict = AutomationThresholds {
        suggest_recall: 0.9,
        ..AutomationThresholds::default()
    };
    let strict_decision = evaluate(&value, AutomationLevel::Queue, Some(&strict), None);
    assert_eq!(AutomationLevel::Collecting, strict_decision.level);
}

#[test]
fn 異常なしきい値は既定へ戻す() {
    let broken = AutomationThresholds {
        suggest_examples: 0,
        suggest_recall: 2.5,
        draft_maximum_rejection_rate: f64::NAN,
        ..AutomationThresholds::default()
    };

    let limits = broken.normalized();
    let default = AutomationThresholds::default();

    assert_eq!(default.suggest_examples, limits.suggest_examples);
    assert_eq!(default.suggest_recall, limits.suggest_recall);
    assert_eq!(
        default.draft_maximum_rejection_rate,
        limits.draft_maximum_rejection_rate
    );
}

#[test]
fn 次のレベルまでの条件を返す() {
    let next = next_requirement(
        AutomationLevel::Collecting,
        &assessment(2, 0.0, 0.0, 0.0, 0.0, 0, 0),
        None,
    );

    let next = next.expect("収集中の次は提案");
    assert!(next.contains("3"));
    assert!(next_requirement(AutomationLevel::Queue, &excellent(), None).is_none());
}

// ---- 直近の実績 ----

fn outcome(result: LearningOutcomeResult, shift: i32) -> LearningOutcome {
    LearningOutcome {
        suggestion_id: Uuid::new_v4(),
        result,
        start_shift_segments: shift,
        end_shift_segments: shift,
    }
}

fn commit(outcomes: Vec<LearningOutcome>, manual_added: i32) -> LearningCommit {
    LearningCommit {
        plan_id: format!("plan-{}", Uuid::new_v4().simple()),
        committed_at: DateTimeOffset::from_system_time(std::time::SystemTime::now()),
        suggestion: None,
        outcomes,
        manual_added,
    }
}

fn example(sha: &str, seed: i64, commit: LearningCommit) -> LearningExample {
    // C# 側の固定値（2026-11-07T15:15:43+09:00）。
    let recorded_at = DateTimeOffset::from_local(2026, 11, 7, 15, 15, 43, 9 * 60);
    LearningExample {
        source_sha256: sha.repeat(64 / sha.len().max(1)),
        file_name: "Replay 2026-11-07 15-13-25.mp4".to_string(),
        directory: r"D:\obs".to_string(),
        profile_key: r"D:\obs|Replay *".to_string(),
        feature_schema_version: FEATURE_SCHEMA_VERSION,
        kept_ranges: vec![LearningRange::new(144_000, 320_000)],
        commits: vec![commit],
        excluded_from_training: false,
        first_recorded_at: recorded_at,
        updated_at: recorded_at.add_minutes(seed),
    }
}

#[test]
fn 直近の実績を数える() {
    use LearningOutcomeResult::*;
    let examples = vec![
        // そのまま使えた（無修正）5 本。
        example(
            "a",
            1,
            commit(vec![outcome(Accepted, 0), outcome(Accepted, 0)], 0),
        ),
        example("a", 2, commit(vec![outcome(Accepted, 0)], 0)),
        example("a", 3, commit(vec![outcome(Accepted, 0)], 0)),
        example("a", 4, commit(vec![outcome(Accepted, 0)], 0)),
        example("a", 5, commit(vec![outcome(Accepted, 0)], 0)),
        // 境界を 1 動かした 2 本。
        example("b", 6, commit(vec![outcome(Edited, 1)], 0)),
        example("b", 7, commit(vec![outcome(Edited, 3)], 0)),
        // 提案が無い録画（記録だけ）は実績に数えない。
        example("c", 8, commit(vec![], 0)),
    ];

    let summary = summarize_recent_outcomes(&examples, RECENT_WINDOW);

    assert_eq!(7, summary.recording_count);
    assert_eq!(5, summary.unchanged_count);
    assert_eq!(2, summary.edited_count);
    assert_eq!(0, summary.rejected_recording_count);
    assert!((summary.unchanged_rate - 5.0 / 7.0).abs() < 1e-6);
    assert!((summary.rejection_rate - 0.0).abs() < 1e-6);
    // ずれは 0,0,0,0,0,0,1,3 の中央値 0。
    assert!((summary.boundary_error_median_segments - 0.0).abs() < 1e-3);
    assert_eq!(0, summary.manual_added);
}

#[test]
fn 却下と見逃しを数える() {
    use LearningOutcomeResult::*;
    let examples = vec![
        example("a", 1, commit(vec![outcome(Rejected, 0)], 0)),
        example("a", 2, commit(vec![outcome(Rejected, 0)], 0)),
        example("a", 3, commit(vec![outcome(Accepted, 0)], 0)),
    ];

    let summary = summarize_recent_outcomes(&examples, RECENT_WINDOW);

    assert_eq!(3, summary.recording_count);
    assert_eq!(1, summary.unchanged_count);
    assert_eq!(2, summary.rejected_recording_count);
    assert!((summary.rejection_rate - 2.0 / 3.0).abs() < 1e-6);
}

#[test]
fn 手動で足した本数を数える() {
    use LearningOutcomeResult::*;
    let examples = vec![
        example("a", 1, commit(vec![outcome(Accepted, 0)], 2)),
        example("a", 2, commit(vec![outcome(Accepted, 0)], 1)),
    ];

    let summary = summarize_recent_outcomes(&examples, RECENT_WINDOW);

    assert_eq!(3, summary.manual_added);
    assert_eq!(2, summary.unchanged_count);
}

#[test]
fn 実績が無いときは空の要約() {
    let summary = summarize_recent_outcomes(&[], RECENT_WINDOW);

    assert_eq!(RecentOutcomeSummary::empty(), summary);
    assert_eq!(0, summary.recording_count);
}

#[test]
fn 材料は学習例とcvの成績から作る() {
    use LearningOutcomeResult::*;
    let examples = vec![
        example("a", 1, commit(vec![outcome(Accepted, 0)], 0)),
        example("a", 2, commit(vec![outcome(Accepted, 0)], 0)),
        example("a", 3, commit(vec![outcome(Rejected, 0)], 0)),
    ];

    let value = LevelAssessment::create(&examples, 0.7, 1.0, RECENT_WINDOW);

    assert_eq!(3, value.example_count);
    assert!((value.clip_recall - 0.7).abs() < 1e-6);
    assert!((value.boundary_error_median_segments - 1.0).abs() < 1e-6);
    assert!((value.recent_unchanged_rate - 2.0 / 3.0).abs() < 1e-6);
    assert!((value.recent_rejection_rate - 1.0 / 3.0).abs() < 1e-6);
    assert_eq!(3, value.recent_recording_count);
}

#[test]
fn 学習パネルの1画面分の材料になる() {
    let value = assessment(12, 0.70, 1.0, 0.1, 0.5, 0, 10);
    let decision = evaluate(
        &value,
        AutomationLevel::Queue,
        None,
        Some(AutomationLevel::Collecting),
    );
    let recent = summarize_recent_outcomes(&[], RECENT_WINDOW);

    let view = learning_panel_view(
        &decision,
        &value,
        recent.clone(),
        Some("model-1".to_string()),
        15,
    );

    assert_eq!(AutomationLevel::Suggest, view.level);
    assert_eq!("提案", view.level_label);
    assert_eq!("学習 12 本・提案", view.headline);
    assert_eq!(12, view.example_count);
    assert_eq!(15, view.required_example_count);
    assert_eq!(Some(AutomationLevel::Draft), view.next_level);
    assert!(view.next_requirement.is_some());
    assert_eq!(Some("model-1".to_string()), view.model_id);
    assert_eq!(decision.notice, view.notice);
    assert!(!view.demoted);
    assert!(!view.limited_by_cap);
    assert_eq!(recent, view.recent);
    assert_eq!(recent_sentence(&recent), view.recent_sentence);
}

#[test]
fn 上限レベルに達したら次のレベルを出さない() {
    let value = assessment(40, 0.95, 0.0, 0.0, 0.8, 0, 10);
    let decision = evaluate(
        &value,
        AutomationLevel::Queue,
        None,
        Some(AutomationLevel::Draft),
    );

    let view = learning_panel_view(&decision, &value, RecentOutcomeSummary::empty(), None, 0);

    assert_eq!(AutomationLevel::Queue, view.level);
    assert!(view.next_level.is_none());
    assert!(view.next_requirement.is_none());
    assert_eq!(0, view.required_example_count);
}

#[test]
fn 実績の文は計画書の例文と同じ形() {
    let sentence = recent_sentence(&RecentOutcomeSummary {
        recording_count: 10,
        unchanged_count: 3,
        edited_count: 7,
        rejected_recording_count: 0,
        unchanged_rate: 0.3,
        rejection_rate: 0.0,
        boundary_error_median_segments: 1.0,
        manual_added: 4,
    });

    assert_eq!(
        "そのまま使えた 3 本／境界のずれ 中央値 1 つ／見逃し 4 場面",
        sentence
    );
    assert_eq!(
        "直近 10 本の実績はまだありません",
        recent_sentence(&RecentOutcomeSummary::empty())
    );
}

#[test]
fn 次のレベルまでに必要な本数はしきい値から決まる() {
    let default = AutomationThresholds::default();
    assert_eq!(
        default.suggest_examples,
        required_examples_for(AutomationLevel::Collecting, None)
    );
    assert_eq!(
        default.draft_examples,
        required_examples_for(AutomationLevel::Suggest, None)
    );
    assert_eq!(
        default.queue_examples,
        required_examples_for(AutomationLevel::Draft, None)
    );
    assert_eq!(0, required_examples_for(AutomationLevel::Queue, None));
    // しきい値を変えれば表示も変わる（固定文にしない）。
    assert_eq!(
        8,
        required_examples_for(
            AutomationLevel::Collecting,
            Some(&AutomationThresholds {
                suggest_examples: 8,
                ..AutomationThresholds::default()
            })
        )
    );
}
