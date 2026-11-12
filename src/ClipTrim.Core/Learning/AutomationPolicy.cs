using ClipTrim.Core.Abstractions;

namespace ClipTrim.Core.Learning;

/// <summary>自動化レベルを上げ下げする材料（docs/auto-cut-learning-plan.md §5.7）。</summary>
/// <param name="ExampleCount">学習例（録画）の数。</param>
/// <param name="ClipRecall">交差検証のクリップ再現率。</param>
/// <param name="BoundaryErrorMedianSegments">境界誤差の中央値（セグメント数）。</param>
/// <param name="RecentRejectionRate">直近 10 本の却下率（0〜1）。記録が無ければ 0。</param>
/// <param name="RecentUnchangedRate">直近 10 本の無修正率（0〜1）。記録が無ければ 0。</param>
/// <param name="RecentManualAdded">直近 10 本の手動追加（見逃し）の件数。</param>
/// <param name="RecentRecordingCount">直近 10 本の実績として数えた録画の数（0 なら実績なし）。</param>
public sealed record LevelAssessment(
    int ExampleCount,
    double ClipRecall,
    double BoundaryErrorMedianSegments,
    double RecentRejectionRate,
    double RecentUnchangedRate,
    int RecentManualAdded,
    int RecentRecordingCount);

/// <summary>自動化レベルのしきい値（既定は計画書 §5.7 の表。設定で変えられる）。</summary>
/// <param name="SuggestExamples">レベル 1 に必要な学習例の数。</param>
/// <param name="SuggestRecall">レベル 1 に必要なクリップ再現率。</param>
/// <param name="DraftExamples">レベル 2 に必要な学習例の数。</param>
/// <param name="DraftRecall">レベル 2 に必要なクリップ再現率。</param>
/// <param name="DraftMaximumBoundaryError">レベル 2 に必要な境界誤差の中央値の上限。</param>
/// <param name="DraftMaximumRejectionRate">レベル 2 に必要な直近の却下率の上限。</param>
/// <param name="QueueExamples">レベル 3 に必要な学習例の数。</param>
/// <param name="QueueMinimumUnchangedRate">レベル 3 に必要な直近の無修正率の下限。</param>
/// <param name="QueueMaximumManualAdded">レベル 3 に必要な直近の手動追加の上限。</param>
public sealed record AutomationThresholds(
    int SuggestExamples,
    double SuggestRecall,
    int DraftExamples,
    double DraftRecall,
    double DraftMaximumBoundaryError,
    double DraftMaximumRejectionRate,
    int QueueExamples,
    double QueueMinimumUnchangedRate,
    int QueueMaximumManualAdded)
{
    /// <summary>計画書 §5.7 の表の既定値。</summary>
    public static AutomationThresholds Default { get; } = new(
        SuggestExamples: 5,
        SuggestRecall: 0.60,
        DraftExamples: 15,
        DraftRecall: 0.85,
        DraftMaximumBoundaryError: 1.0,
        DraftMaximumRejectionRate: 0.2,
        QueueExamples: 30,
        QueueMinimumUnchangedRate: 0.6,
        QueueMaximumManualAdded: 1);
}

/// <summary>レベルの判定結果。</summary>
/// <param name="Level">判定した自動化レベル。</param>
/// <param name="Cap">適用した上限レベル。</param>
/// <param name="Demoted">降格したか（直近の実績が条件を割った）。</param>
/// <param name="Reasons">人に見せる理由（「学習 12 本」など）。</param>
/// <param name="NextRequirement">次のレベルに必要なもの。最大レベルなら null。</param>
public sealed record LevelDecision(
    AutomationLevel Level,
    AutomationLevel Cap,
    bool Demoted,
    IReadOnlyList<string> Reasons,
    string? NextRequirement);

/// <summary>
/// 学習例の件数と評価成績から自動化レベルを決める（docs/auto-cut-learning-plan.md §5.7）。
/// </summary>
/// <remarks>
/// <para>
/// 表の条件をすべて満たす最も高いレベルを選び、設定された上限（「提案まで」など）で頭打ちにする。
/// 直近 10 本の実績条件を割っていたら 1 段下げる（降格）。<b>どのレベルでも保存の開始と削除は人の明示操作</b>
/// （不変条件 I3）。この型は「どこまで自動で下書きを置くか」だけを決める。
/// </para>
/// <para>
/// しきい値は <see cref="AutomationThresholds"/> で差し替えられる（設定画面から変える想定）。
/// </para>
/// </remarks>
public static class AutomationPolicy
{
    /// <summary>降格の履歴として見る録画数。</summary>
    public const int RecentWindow = 10;

    /// <summary>レベルを判定する。</summary>
    /// <param name="assessment">学習例の件数と評価成績。</param>
    /// <param name="cap">上限レベル（既定は <see cref="AutomationLevel.Queue"/>）。</param>
    /// <param name="thresholds">しきい値。null なら既定。</param>
    /// <param name="previousLevel">前回のレベル。降格の判定に使う（null なら降格しない）。</param>
    public static LevelDecision Evaluate(
        LevelAssessment assessment,
        AutomationLevel cap = AutomationLevel.Queue,
        AutomationThresholds? thresholds = null,
        AutomationLevel? previousLevel = null)
    {
        ArgumentNullException.ThrowIfNull(assessment);

        var limits = thresholds ?? AutomationThresholds.Default;
        var reasons = new List<string>(4);

        // ---- 各レベルの条件を満たすか（上から順に見て、満たす最も高いレベル）----
        var level = AutomationLevel.Collecting;

        var suggestReady = assessment.ExampleCount >= limits.SuggestExamples
            && assessment.ClipRecall >= limits.SuggestRecall;
        var draftReady = suggestReady
            && assessment.ExampleCount >= limits.DraftExamples
            && assessment.ClipRecall >= limits.DraftRecall
            && assessment.BoundaryErrorMedianSegments <= limits.DraftMaximumBoundaryError
            && assessment.RecentRejectionRate <= limits.DraftMaximumRejectionRate;
        var queueReady = draftReady
            && assessment.ExampleCount >= limits.QueueExamples
            && assessment.RecentRecordingCount > 0
            && assessment.RecentUnchangedRate >= limits.QueueMinimumUnchangedRate
            && assessment.RecentManualAdded <= limits.QueueMaximumManualAdded;

        if (queueReady) level = AutomationLevel.Queue;
        else if (draftReady) level = AutomationLevel.Draft;
        else if (suggestReady) level = AutomationLevel.Suggest;

        // ---- 降格: 直近の実績が条件を割ったら 1 段下げる（計画書 §5.7）----
        var demoted = false;
        if (previousLevel is { } previous && level < previous && (int)previous - (int)level == 1)
        {
            demoted = true;
            reasons.Add("直近の実績が条件を下回ったため 1 段下げました");
        }
        else if (previousLevel is { } earlier && level + 1 < earlier)
        {
            // 2 段以上落ちる場合は「学習し直し」なので、降格ではなく条件未達として扱う。
            reasons.Add("条件を満たさなくなったためレベルを下げました");
        }

        if ((int)level > (int)cap)
        {
            reasons.Add($"上限の設定（{(int)cap}）に合わせました");
            level = cap;
        }

        // ---- 説明 ----
        reasons.Insert(0, $"学習 {assessment.ExampleCount} 本・レベル {(int)level}");
        if (assessment.ExampleCount > 0 && assessment.ClipRecall > 0)
        {
            reasons.Add($"クリップ再現率 {assessment.ClipRecall:P0}・境界のずれ 中央値 {assessment.BoundaryErrorMedianSegments:0.#}");
        }

        var next = NextRequirement(level, assessment, limits);
        return new LevelDecision(level, cap, demoted, reasons, next);
    }

    /// <summary>次のレベルへ進むのに足りないもの（レベル最大なら null）。</summary>
    public static string? NextRequirement(AutomationLevel level, LevelAssessment assessment, AutomationThresholds? thresholds = null)
    {
        ArgumentNullException.ThrowIfNull(assessment);

        var limits = thresholds ?? AutomationThresholds.Default;
        return level switch
        {
            AutomationLevel.Collecting => $"あと {Math.Max(limits.SuggestExamples - assessment.ExampleCount, 0)} 本で提案を始めます",
            AutomationLevel.Suggest => assessment.ExampleCount < limits.DraftExamples
                ? $"あと {limits.DraftExamples - assessment.ExampleCount} 本で下書き配置"
                : $"再現率 {limits.DraftRecall:P0} で下書き配置",
            AutomationLevel.Draft => assessment.ExampleCount < limits.QueueExamples
                ? $"あと {limits.QueueExamples - assessment.ExampleCount} 本で連続確認"
                : "直近の成績が条件に達すると連続確認",
            _ => null,
        };
    }

    /// <summary>直近の実績（<see cref="LearningCommit"/> の履歴）から評価材料の実績部分を作る。</summary>
    /// <param name="examples">学習例。</param>
    /// <param name="window">見る録画数（既定 10）。</param>
    public static (double RejectionRate, double UnchangedRate, int ManualAdded, int RecordingCount) SummarizeRecentOutcomes(
        IReadOnlyList<LearningExample> examples,
        int window = RecentWindow)
    {
        ArgumentNullException.ThrowIfNull(examples);

        var ordered = examples
            .Where(example => example.Commits.Count > 0)
            .OrderByDescending(example => example.UpdatedAt)
            .Take(Math.Max(window, 1))
            .ToList();

        if (ordered.Count == 0) return (0, 0, 0, 0);

        var rejected = 0;
        var totalOutcomes = 0;
        var manualAdded = 0;
        var unchanged = 0;

        foreach (var example in ordered)
        {
            var last = example.Commits[^1];
            if (last.Outcomes.Count == 0 && last.Suggestion is null) continue;

            manualAdded += last.ManualAdded;
            var anyRejected = false;
            foreach (var outcome in last.Outcomes)
            {
                totalOutcomes++;
                if (outcome.Result == LearningOutcomeResult.Rejected) anyRejected = true;
            }

            if (!anyRejected) unchanged++;
        }

        var rejectionRate = totalOutcomes > 0 ? (double)rejected / totalOutcomes : 0;
        // 却下が 1 件も無かった録画＝提案がそのまま使えた録画として数える。
        var unchangedRate = (double)unchanged / ordered.Count;
        return (rejectionRate, unchangedRate, manualAdded, ordered.Count);
    }
}
