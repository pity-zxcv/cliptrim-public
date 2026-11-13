using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 自動化レベルの昇降格（docs/auto-cut-learning-plan.md §5.7）。
/// </summary>
/// <remarks>
/// <b>M2 の学習の質（CV 再現率 0.9）は未達</b>なので、「実データでレベル 2 に上がる」ことは
/// この試験の目的にしない。ここで固定するのは、<b>与えた CV 値に対して昇降格の規則が
/// 正しく動くこと</b>（1 段ずつ・上限つき・しきい値を差し替えられること）。
/// </remarks>
public sealed class AutomationPolicyTests
{
    private static LevelAssessment Assessment(
        int examples,
        double recall,
        double boundary = 0,
        double rejection = 0,
        double unchanged = 0,
        int manualAdded = 0,
        int recent = 0) =>
        new(examples, recall, boundary, rejection, unchanged, manualAdded, recent);

    /// <summary>レベル 3 の条件をすべて満たす材料（40 本・再現率 0.95・境界 0・無修正 0.8）。</summary>
    private static LevelAssessment Excellent() =>
        Assessment(40, 0.95, boundary: 0, rejection: 0, unchanged: 0.8, manualAdded: 0, recent: 10);

    [Fact]
    public void 条件を満たしたら1段上がる()
    {
        // 例 12 本・再現率 0.7 はレベル 1 の条件（例 5 本以上・再現率 0.60 以上）を満たす。
        var decision = AutomationPolicy.Evaluate(
            Assessment(12, 0.70, boundary: 1, rejection: 0.1, unchanged: 0.5, recent: 10),
            previousLevel: AutomationLevel.Collecting);

        Assert.Equal(AutomationLevel.Suggest, decision.Level);
        Assert.False(decision.Demoted);
        Assert.NotNull(decision.Notice);
        Assert.Contains("上げました", decision.Notice!, StringComparison.Ordinal);
        Assert.Contains("提案", decision.Notice!, StringComparison.Ordinal);
    }

    [Fact]
    public void 条件を2段分満たしても1段ずつ上げる()
    {
        var assessment = Excellent();
        var decision = AutomationPolicy.Evaluate(assessment, previousLevel: AutomationLevel.Collecting);

        // 条件だけならレベル 3 だが、前回が収集中なので 1 段だけ。
        Assert.Equal(AutomationLevel.Queue, AutomationPolicy.TargetLevel(assessment));
        Assert.Equal(AutomationLevel.Suggest, decision.Level);
        Assert.False(decision.Demoted);
        Assert.Contains(decision.Reasons, reason => reason.Contains("1 段ずつ", StringComparison.Ordinal));
    }

    [Fact]
    public void 前回が無いときは条件のレベルをそのまま使う()
    {
        var decision = AutomationPolicy.Evaluate(Excellent(), previousLevel: null);

        Assert.Equal(AutomationLevel.Queue, decision.Level);
        Assert.Null(decision.Notice);
        Assert.False(decision.Demoted);
    }

    [Fact]
    public void 直近の実績が条件を割ったら1段下がる()
    {
        // 再現率 0.5 はレベル 1 の条件（0.60）を割るので、目標は「収集中」。
        var decision = AutomationPolicy.Evaluate(
            Assessment(40, 0.50, boundary: 2, rejection: 0.4, unchanged: 0.2, manualAdded: 3, recent: 10),
            previousLevel: AutomationLevel.Queue);

        // 目標は 0 だが、降格は 1 段ずつ（計画書 §5.7）。
        Assert.Equal(AutomationLevel.Draft, decision.Level);
        Assert.True(decision.Demoted);
        Assert.NotNull(decision.Notice);
        Assert.Contains("下げました", decision.Notice!, StringComparison.Ordinal);
        Assert.Contains("連続確認", decision.Notice!, StringComparison.Ordinal);
        Assert.Contains("下書き", decision.Notice!, StringComparison.Ordinal);
    }

    [Fact]
    public void 降格の理由は通知帯の1行に入る()
    {
        var decision = AutomationPolicy.Evaluate(
            Assessment(20, 0.40, boundary: 3, rejection: 0.5, unchanged: 0.1, manualAdded: 4, recent: 10),
            previousLevel: AutomationLevel.Draft);

        Assert.Equal(AutomationLevel.Suggest, decision.Level);
        Assert.True(decision.Demoted);
        // 通知帯へ出す 1 行（それ以外の理由は学習パネル側の補足）。
        var notice = Assert.Single(decision.Reasons, reason => reason.Contains("下げました", StringComparison.Ordinal));
        Assert.Equal(decision.Notice, notice);
    }

    [Fact]
    public void 上限で固定したレベルを超えて昇格しない()
    {
        var decision = AutomationPolicy.Evaluate(
            Excellent(),
            cap: AutomationLevel.Suggest,
            previousLevel: AutomationLevel.Collecting);

        Assert.Equal(AutomationLevel.Suggest, decision.Level);
        Assert.True(decision.LimitedByCap);
        Assert.False(decision.Demoted, "上限で止めただけなので降格ではない");
        Assert.Null(decision.Notice);
        Assert.Contains(decision.Reasons, reason => reason.Contains("上限", StringComparison.Ordinal));
    }

    [Fact]
    public void 上限を下げても降格として扱わない()
    {
        // 実績は良い（目標 3）が、上限を 1 に固定している。降格ではない。
        var decision = AutomationPolicy.Evaluate(
            Excellent(),
            cap: AutomationLevel.Suggest,
            previousLevel: AutomationLevel.Draft);

        Assert.Equal(AutomationLevel.Suggest, decision.Level);
        Assert.False(decision.Demoted);
        Assert.Null(decision.Notice);
    }

    [Fact]
    public void しきい値は設定で変えられる()
    {
        var assessment = Assessment(3, 0.65);

        // 既定（5 本・0.60）ではまだ提案しない。
        var defaults = AutomationPolicy.Evaluate(assessment, previousLevel: null);
        Assert.Equal(AutomationLevel.Collecting, defaults.Level);

        // 3 本・0.60 に緩めれば提案を始める。
        var relaxed = AutomationThresholds.Default with { SuggestExamples = 3 };
        var relaxedDecision = AutomationPolicy.Evaluate(assessment, thresholds: relaxed, previousLevel: null);
        Assert.Equal(AutomationLevel.Suggest, relaxedDecision.Level);

        // 再現率のしきい値を上げれば、同じデータでも提案しない。
        var strict = AutomationThresholds.Default with { SuggestRecall = 0.9 };
        var strictDecision = AutomationPolicy.Evaluate(assessment, thresholds: strict, previousLevel: null);
        Assert.Equal(AutomationLevel.Collecting, strictDecision.Level);
    }

    [Fact]
    public void 異常なしきい値は既定へ戻す()
    {
        var broken = AutomationThresholds.Default with
        {
            SuggestExamples = 0,
            SuggestRecall = 2.5,
            DraftMaximumRejectionRate = double.NaN,
        };

        var limits = broken.Normalized();

        Assert.Equal(AutomationThresholds.Default.SuggestExamples, limits.SuggestExamples);
        Assert.Equal(AutomationThresholds.Default.SuggestRecall, limits.SuggestRecall);
        Assert.Equal(AutomationThresholds.Default.DraftMaximumRejectionRate, limits.DraftMaximumRejectionRate);
    }

    [Fact]
    public void 次のレベルまでの条件を返す()
    {
        var next = AutomationPolicy.NextRequirement(AutomationLevel.Collecting, Assessment(2, 0));

        Assert.NotNull(next);
        Assert.Contains("3", next!, StringComparison.Ordinal);
        Assert.Null(AutomationPolicy.NextRequirement(AutomationLevel.Queue, Excellent()));
    }

    [Fact]
    public void 直近の実績を数える()
    {
        var examples = new List<LearningExample>
        {
            // そのまま使えた（無修正）5 本。
            Example("a", 1, Commit(Result(LearningOutcomeResult.Accepted, shift: 0), Result(LearningOutcomeResult.Accepted, shift: 0))),
            Example("a", 2, Commit(Result(LearningOutcomeResult.Accepted))),
            Example("a", 3, Commit(Result(LearningOutcomeResult.Accepted))),
            Example("a", 4, Commit(Result(LearningOutcomeResult.Accepted))),
            Example("a", 5, Commit(Result(LearningOutcomeResult.Accepted))),
            // 境界を 1 動かした 2 本。
            Example("b", 6, Commit(Result(LearningOutcomeResult.Edited, shift: 1))),
            Example("b", 7, Commit(Result(LearningOutcomeResult.Edited, shift: 3))),
            // 提案が無い録画（記録だけ）は実績に数えない。
            Example("c", 8, Commit()),
        };

        var summary = AutomationPolicy.SummarizeRecentOutcomes(examples);

        Assert.Equal(7, summary.RecordingCount);
        Assert.Equal(5, summary.UnchangedCount);
        Assert.Equal(2, summary.EditedCount);
        Assert.Equal(0, summary.RejectedRecordingCount);
        Assert.Equal(5.0 / 7.0, summary.UnchangedRate, 6);
        Assert.Equal(0, summary.RejectionRate, 6);
        // ずれは 0,0,0,0,0,1,3 の中央値 0。
        Assert.Equal(0, summary.BoundaryErrorMedianSegments, 3);
        Assert.Equal(0, summary.ManualAdded);
    }

    [Fact]
    public void 却下と見逃しを数える()
    {
        var examples = new List<LearningExample>
        {
            Example("a", 1, Commit(Result(LearningOutcomeResult.Rejected))),
            Example("a", 2, Commit(Result(LearningOutcomeResult.Rejected))),
            Example("a", 3, Commit(Result(LearningOutcomeResult.Accepted))),
        };

        var summary = AutomationPolicy.SummarizeRecentOutcomes(examples);

        Assert.Equal(3, summary.RecordingCount);
        Assert.Equal(1, summary.UnchangedCount);
        Assert.Equal(2, summary.RejectedRecordingCount);
        Assert.Equal(2.0 / 3.0, summary.RejectionRate, 6);
    }

    [Fact]
    public void 手動で足した本数を数える()
    {
        var examples = new List<LearningExample>
        {
            Example("a", 1, Commit(Result(LearningOutcomeResult.Accepted), manualAdded: 2)),
            Example("a", 2, Commit(Result(LearningOutcomeResult.Accepted), manualAdded: 1)),
        };

        var summary = AutomationPolicy.SummarizeRecentOutcomes(examples);

        Assert.Equal(3, summary.ManualAdded);
        Assert.Equal(2, summary.UnchangedCount);
    }

    [Fact]
    public void 実績が無いときは空の要約()
    {
        var summary = AutomationPolicy.SummarizeRecentOutcomes(new List<LearningExample>());

        Assert.Same(RecentOutcomeSummary.Empty, summary);
        Assert.Equal(0, summary.RecordingCount);
    }

    [Fact]
    public void 材料は学習例とCVの成績から作る()
    {
        var examples = new List<LearningExample>
        {
            Example("a", 1, Commit(Result(LearningOutcomeResult.Accepted))),
            Example("a", 2, Commit(Result(LearningOutcomeResult.Accepted))),
            Example("a", 3, Commit(Result(LearningOutcomeResult.Rejected))),
        };

        var assessment = LevelAssessment.Create(examples, clipRecall: 0.7, boundaryErrorMedianSegments: 1);

        Assert.Equal(3, assessment.ExampleCount);
        Assert.Equal(0.7, assessment.ClipRecall, 6);
        Assert.Equal(1, assessment.BoundaryErrorMedianSegments, 6);
        Assert.Equal(2.0 / 3.0, assessment.RecentUnchangedRate, 6);
        Assert.Equal(1.0 / 3.0, assessment.RecentRejectionRate, 6);
        Assert.Equal(3, assessment.RecentRecordingCount);
    }

[Fact]
    public void 学習パネルの1画面分の材料になる()
    {
        var assessment = Assessment(12, 0.70, boundary: 1, rejection: 0.1, unchanged: 0.5, recent: 10);
        var decision = AutomationPolicy.Evaluate(assessment, previousLevel: AutomationLevel.Collecting);
        var recent = AutomationPolicy.SummarizeRecentOutcomes(new List<LearningExample>());

        var view = LearningPanelSummary.Create(decision, assessment, recent, "model-1", requiredExampleCount: 15);

        Assert.Equal(AutomationLevel.Suggest, view.Level);
        Assert.Equal("提案", view.LevelLabel);
        Assert.Equal("学習 12 本・提案", view.Headline);
        Assert.Equal(12, view.ExampleCount);
        Assert.Equal(15, view.RequiredExampleCount);
        Assert.Equal(AutomationLevel.Draft, view.NextLevel);
        Assert.NotNull(view.NextRequirement);
        Assert.Equal("model-1", view.ModelId);
        Assert.Equal(decision.Notice, view.Notice);
        Assert.False(view.Demoted);
        Assert.False(view.LimitedByCap);
        Assert.Same(recent, view.Recent);
        Assert.Equal(LearningPanelSummary.RecentSentence(recent), view.RecentSentence);
    }

    [Fact]
    public void 上限レベルに達したら次のレベルを出さない()
    {
        var assessment = Assessment(40, 0.95, boundary: 0, rejection: 0, unchanged: 0.8, recent: 10);
        var decision = AutomationPolicy.Evaluate(assessment, previousLevel: AutomationLevel.Draft);

        var view = LearningPanelSummary.Create(decision, assessment, RecentOutcomeSummary.Empty, null, requiredExampleCount: 0);

        Assert.Equal(AutomationLevel.Queue, view.Level);
        Assert.Null(view.NextLevel);
        Assert.Null(view.NextRequirement);
        Assert.Equal(0, view.RequiredExampleCount);
    }

    [Fact]
    public void 実績の文は計画書の例文と同じ形()
    {
        var sentence = LearningPanelSummary.RecentSentence(new RecentOutcomeSummary(
            RecordingCount: 10,
            UnchangedCount: 3,
            EditedCount: 7,
            RejectedRecordingCount: 0,
            UnchangedRate: 0.3,
            RejectionRate: 0,
            BoundaryErrorMedianSegments: 1,
            ManualAdded: 4));

        Assert.Equal("そのまま使えた 3 本／境界のずれ 中央値 1 つ／見逃し 4 場面", sentence);
        Assert.Equal("直近 10 本の実績はまだありません", LearningPanelSummary.RecentSentence(RecentOutcomeSummary.Empty));
    }

    [Fact]
    public void 次のレベルまでに必要な本数はしきい値から決まる()
    {
        Assert.Equal(AutomationThresholds.Default.SuggestExamples, LearningPanelSummary.RequiredExamplesFor(AutomationLevel.Collecting));
        Assert.Equal(AutomationThresholds.Default.DraftExamples, LearningPanelSummary.RequiredExamplesFor(AutomationLevel.Suggest));
        Assert.Equal(AutomationThresholds.Default.QueueExamples, LearningPanelSummary.RequiredExamplesFor(AutomationLevel.Draft));
        Assert.Equal(0, LearningPanelSummary.RequiredExamplesFor(AutomationLevel.Queue));
        // しきい値を変えれば表示も変わる（固定文にしない）。
        Assert.Equal(8, LearningPanelSummary.RequiredExamplesFor(
            AutomationLevel.Collecting,
            AutomationThresholds.Default with { SuggestExamples = 8 }));
    }

    private static LearningCommit Commit(params LearningOutcome[] outcomes) =>
        new("plan-" + Guid.NewGuid().ToString("N")[..8], DateTimeOffset.UtcNow, null, outcomes, 0);

    private static LearningCommit Commit(LearningOutcome outcome, int manualAdded) =>
        new("plan-" + Guid.NewGuid().ToString("N")[..8], DateTimeOffset.UtcNow, null, new[] { outcome }, manualAdded);

    private static LearningOutcome Result(LearningOutcomeResult result, int shift = 0) =>
        new(Guid.NewGuid(), result, shift, shift);

    private static LearningExample Example(string sha, int seed, LearningCommit commit)
    {
        var recordedAt = new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9));
        return new LearningExample(
            string.Concat(Enumerable.Repeat(sha, 64 / sha.Length)),
            "Replay 2026-11-07 15-13-25.mp4",
            @"D:\obs",
            @"D:\obs|Replay *",
            BaseSignals.FeatureSchemaVersion,
            new[] { new LearningRange(144_000, 320_000) },
            new[] { commit },
            ExcludedFromTraining: false,
            recordedAt,
            recordedAt.AddMinutes(seed));
    }
}
