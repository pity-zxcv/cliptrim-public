using System.Globalization;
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
    int RecentRecordingCount)
{
    /// <summary>実績が 1 件も無いときの材料（収集のみ）。</summary>
    public static LevelAssessment None { get; } = new(0, 0, 0, 0, 0, 0, 0);

    /// <summary>
    /// 学習例と交差検証の成績から材料を作る（docs/auto-cut-learning-plan.md §5.7）。
    /// </summary>
    /// <param name="examples">学習例（除外済みは数えない）。</param>
    /// <param name="clipRecall">交差検証のクリップ再現率（現行モデルの値）。</param>
    /// <param name="boundaryErrorMedianSegments">交差検証の境界誤差の中央値（セグメント数）。</param>
    /// <param name="window">直近の実績として見る録画数。</param>
    public static LevelAssessment Create(
        IReadOnlyList<LearningExample> examples,
        double clipRecall,
        double boundaryErrorMedianSegments,
        int window = RecentWindowLimit)
    {
        ArgumentNullException.ThrowIfNull(examples);

        var trainable = examples.Count(example => example.IsTrainable);
        var recent = AutomationPolicy.SummarizeRecentOutcomes(examples, window);
        return new LevelAssessment(
            trainable,
            clipRecall,
            boundaryErrorMedianSegments,
            recent.RejectionRate,
            recent.UnchangedRate,
            recent.ManualAdded,
            recent.RecordingCount);
    }

    /// <summary>直近の実績を見る録画数の既定値（<see cref="AutomationPolicy.RecentWindow"/> と同じ）。</summary>
    public const int RecentWindowLimit = AutomationPolicy.RecentWindow;
}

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

    /// <summary>
    /// 設定から読んだ値でも安全に使えるようにする（範囲外・非有限の値はその項目だけ既定へ戻す）。
    /// 設定ファイルが壊れていても、学習の判定が「常に収集」や「常に連続確認」に固まらないようにする。
    /// </summary>
    public AutomationThresholds Normalized() => new(
        SuggestExamples: AtLeastOne(SuggestExamples, Default.SuggestExamples),
        SuggestRecall: Ratio(SuggestRecall, Default.SuggestRecall),
        DraftExamples: AtLeastOne(DraftExamples, Default.DraftExamples),
        DraftRecall: Ratio(DraftRecall, Default.DraftRecall),
        DraftMaximumBoundaryError: NotNegative(DraftMaximumBoundaryError, Default.DraftMaximumBoundaryError),
        DraftMaximumRejectionRate: Ratio(DraftMaximumRejectionRate, Default.DraftMaximumRejectionRate),
        QueueExamples: AtLeastOne(QueueExamples, Default.QueueExamples),
        QueueMinimumUnchangedRate: Ratio(QueueMinimumUnchangedRate, Default.QueueMinimumUnchangedRate),
        QueueMaximumManualAdded: NotNegativeInt(QueueMaximumManualAdded, Default.QueueMaximumManualAdded));

    private static int AtLeastOne(int value, int fallback) => value >= 1 ? value : fallback;

    private static int NotNegativeInt(int value, int fallback) => value >= 0 ? value : fallback;

    private static double NotNegative(double value, double fallback) =>
        double.IsFinite(value) && value >= 0 ? value : fallback;

    private static double Ratio(double value, double fallback) =>
        double.IsFinite(value) && value is >= 0 and <= 1 ? value : fallback;
}

/// <summary>
/// 直近の実績（<see cref="LearningExample.Commits"/>）の要約（docs/auto-cut-learning-plan.md §5.6・§7.3）。
/// </summary>
/// <param name="RecordingCount">実績として数えた録画の数。</param>
/// <param name="UnchangedCount">そのまま使えた（無修正で保存された）録画の数。</param>
/// <param name="EditedCount">境界を動かして保存された録画の数。</param>
/// <param name="RejectedRecordingCount">提案が 1 件以上却下された録画の数。</param>
/// <param name="UnchangedRate">無修正率（<see cref="UnchangedCount"/> / <see cref="RecordingCount"/>）。</param>
/// <param name="RejectionRate">却下率（却下された提案 / 対応付けられた提案）。</param>
/// <param name="BoundaryErrorMedianSegments">境界のずれの中央値（セグメント数。開始・終了の大きい方）。</param>
/// <param name="ManualAdded">手動で足したクリップ（見逃し）の合計。</param>
public sealed record RecentOutcomeSummary(
    int RecordingCount,
    int UnchangedCount,
    int EditedCount,
    int RejectedRecordingCount,
    double UnchangedRate,
    double RejectionRate,
    double BoundaryErrorMedianSegments,
    int ManualAdded)
{
    /// <summary>実績が 1 件も無いときの値。</summary>
    public static RecentOutcomeSummary Empty { get; } = new(0, 0, 0, 0, 0, 0, 0, 0);

    /// <summary>境界が動いた 1 件のずれ（セグメント数。開始・終了の大きい方）。</summary>
    public static int Shift(LearningOutcome outcome)
    {
        ArgumentNullException.ThrowIfNull(outcome);
        return Math.Max(Math.Abs(outcome.StartShiftSegments), Math.Abs(outcome.EndShiftSegments));
    }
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
    string? NextRequirement)
{
    /// <summary>
    /// 通知帯へ出す 1 行（昇格・降格したときだけ。無ければ null）。
    /// 学習パネルの表示は M3b の担当だが、文の材料はここで確定させる。
    /// </summary>
    public string? Notice { get; init; }

    /// <summary>上限で頭打ちになったか（設定で上げられない状態）。</summary>
    public bool LimitedByCap => (int)Level == (int)Cap && (int)Cap < (int)AutomationLevel.Queue;
}

/// <summary>
/// 学習パネルの 1 画面分（docs/auto-cut-learning-plan.md §7.3）。
/// </summary>
/// <remarks>
/// <b>表示（XAML）は UI 側の担当</b>。ここは「どの数値を、どの順で、どの文にするか」までを
/// 確定させる場所で、UI からそのまま読める形にしてある。Core の型にしてあるのは、
/// 学習パネルを WinUI から直接参照できない（Desktop → WinUI の一方向）ため、
/// <c>ILearningPanelProvider</c> ごと AppHost が UiServices へ載せられるようにするため。
/// </remarks>
/// <param name="Level">現在の自動化レベル。</param>
/// <param name="Cap">上限レベル。</param>
/// <param name="LevelLabel">レベルの表示名（「提案」など）。</param>
/// <param name="Headline">ヘッダーのチップに出す 1 行（「学習 12 本・提案」）。</param>
/// <param name="ExampleCount">学習例（録画）の数。</param>
/// <param name="RequiredExampleCount">次のレベルに必要な学習例の数。</param>
/// <param name="NextLevel">次のレベル。最大レベル・上限で頭打ちなら null。</param>
/// <param name="NextRequirement">次のレベルまでの条件（平易な文）。無ければ null。</param>
/// <param name="ModelId">現在使っているモデルの ID。</param>
/// <param name="Notice">通知帯へ出す 1 行（昇格・降格したときだけ）。</param>
/// <param name="Demoted">直近の実績で 1 段下がったか。</param>
/// <param name="LimitedByCap">上限の設定で頭打ちになっているか。</param>
/// <param name="Recent">直近 10 本の実績。</param>
/// <param name="RecentSentence">直近 10 本の実績を 1 文にしたもの。</param>
/// <param name="Reasons">判定の理由（学習パネルの補足）。</param>
public sealed record LearningPanelView(
    AutomationLevel Level,
    AutomationLevel Cap,
    string LevelLabel,
    string Headline,
    int ExampleCount,
    int RequiredExampleCount,
    AutomationLevel? NextLevel,
    string? NextRequirement,
    string? ModelId,
    string? Notice,
    bool Demoted,
    bool LimitedByCap,
    RecentOutcomeSummary Recent,
    string RecentSentence,
    IReadOnlyList<string> Reasons);

/// <summary>
/// 学習の状態を UI へ渡す口（docs/auto-cut-learning-plan.md §7.3）。
/// </summary>
/// <remarks>
/// <see cref="Abstractions.ILearningStatusProvider"/> はヘッダーのチップ用の最小限の面。
/// 学習パネルは「直近 10 本の実績」「次のレベルまでの条件」「通知帯の 1 行」まで必要なので、
/// 別の口を用意する。AppHost が <c>UiServices</c> へ載せ、UI はこれだけを見る。
/// </remarks>
public interface ILearningPanelProvider
{
    /// <summary>現在の学習パネルの材料。</summary>
    LearningPanelView Current { get; }

    /// <summary>学習の状態が変わった（モデルを採用した・巻き戻した・消去した）。</summary>
    event EventHandler<LearningPanelView>? Changed;

    /// <summary>
    /// 表示を最新へ更新させる（上限レベルなどを設定で変えたときに UI から呼ぶ）。
    ///  subscriber へ <see cref="Changed"/> を 1 回流す。
    /// </summary>
    void NotifyChanged();

    /// <summary>
    /// この録画を学習から除外する（学習パネルの「この録画を学習から除外」。docs §6.5）。
    /// 記録は消さず <see cref="LearningExample.ExcludedFromTraining"/> を立てるだけ。
    /// </summary>
    /// <returns>実際に切り替えたとき true（学習例が無い・すでに除外済みのときは false）。</returns>
    Task<bool> ExcludeFromTrainingAsync(string sourceSha256, CancellationToken cancellationToken = default);

    /// <summary>この録画の除外を取り消す（学習パネルの「学習に戻す」）。</summary>
    /// <returns>実際に切り替えたとき true。</returns>
    Task<bool> IncludeInTrainingAsync(string sourceSha256, CancellationToken cancellationToken = default);

    /// <summary>直前のモデルへ戻す（学習パネルの「モデルを戻す」）。</summary>
    Task RollbackModelAsync(CancellationToken cancellationToken = default);

    /// <summary>学習データとモデルをすべて消す（学習パネルの「学習データを消去」）。</summary>
    Task ForgetAllAsync(CancellationToken cancellationToken = default);
}

/// <summary>
/// 自動化レベルの上限・しきい値の読み書き（docs/auto-cut-learning-plan.md §5.7・§7.3）。
/// </summary>
/// <remarks>
/// 保存先は設定（<c>settings.json</c>）。学習専用の保存は作らない。永続化の契機（いつ書くか）は
/// 呼び出し側が決める（<see cref="SaveAsync"/> を呼ぶ）。失敗しても例外にしない実装を渡すこと。
/// </remarks>
public interface IAutomationLevelStore
{
    /// <summary>上限レベル。</summary>
    AutomationLevel Cap { get; }

    /// <summary>しきい値（既定は <see cref="AutomationThresholds.Default"/>）。</summary>
    AutomationThresholds Thresholds { get; }

    /// <summary>上限レベルを変える（永続化は <see cref="SaveAsync"/>）。</summary>
    void SetCap(AutomationLevel cap);

    /// <summary>しきい値を変える（永続化は <see cref="SaveAsync"/>）。null で既定へ戻す。</summary>
    void SetThresholds(AutomationThresholds? thresholds);

    /// <summary>設定を保存する。失敗しても例外にしない。</summary>
    Task SaveAsync(CancellationToken cancellationToken = default);
}

/// <summary>
/// 学習パネルの数値と文の組み立て（docs/auto-cut-learning-plan.md §7.3）。
/// </summary>
public static class LearningPanelSummary
{
    /// <summary>直近 10 本の実績を 1 文にする（計画書 §7.3 の例文と同じ形）。</summary>
    /// <remarks>
    /// 「そのまま使えた 3 本／境界のずれ 中央値 1 つ／見逃し 4 場面」。
    /// 実績が無いときは「まだ無い」とだけ言い、0 本に見せない。
    /// </remarks>
    public static string RecentSentence(RecentOutcomeSummary recent)
    {
        ArgumentNullException.ThrowIfNull(recent);

        if (recent.RecordingCount == 0) return "直近 10 本の実績はまだありません";

        var boundary = recent.BoundaryErrorMedianSegments.ToString("0.#", CultureInfo.InvariantCulture);
        return string.Create(CultureInfo.InvariantCulture,
            $"そのまま使えた {recent.UnchangedCount} 本／境界のずれ 中央値 {boundary} つ／見逃し {recent.ManualAdded} 場面");
    }

    /// <summary>判定結果と実績から 1 画面分を作る。</summary>
    public static LearningPanelView Create(
        LevelDecision decision,
        LevelAssessment assessment,
        RecentOutcomeSummary recent,
        string? modelId,
        int requiredExampleCount)
    {
        ArgumentNullException.ThrowIfNull(decision);
        ArgumentNullException.ThrowIfNull(assessment);
        ArgumentNullException.ThrowIfNull(recent);

        var nextLevel = (int)decision.Level < (int)AutomationLevel.Queue
            ? (AutomationLevel)((int)decision.Level + 1)
            : (AutomationLevel?)null;
        var headline = string.Create(CultureInfo.InvariantCulture,
            $"学習 {assessment.ExampleCount} 本・{AutomationPolicy.LevelName(decision.Level)}");

        return new LearningPanelView(
            decision.Level,
            decision.Cap,
            AutomationPolicy.LevelName(decision.Level),
            headline,
            assessment.ExampleCount,
            requiredExampleCount,
            nextLevel,
            decision.NextRequirement,
            modelId,
            decision.Notice,
            decision.Demoted,
            decision.LimitedByCap,
            recent,
            RecentSentence(recent),
            decision.Reasons);
    }

    /// <summary>次のレベルまでに必要な学習例の数（最大レベル・上限で頭打ちなら 0）。</summary>
    public static int RequiredExamplesFor(AutomationLevel level, AutomationThresholds? thresholds = null)
    {
        var limits = (thresholds ?? AutomationThresholds.Default).Normalized();
        return level switch
        {
            AutomationLevel.Collecting => limits.SuggestExamples,
            AutomationLevel.Suggest => limits.DraftExamples,
            AutomationLevel.Draft => limits.QueueExamples,
            _ => 0,
        };
    }
}

/// <summary>
/// 学習例の件数と評価成績から自動化レベルを決める（docs/auto-cut-learning-plan.md §5.7）。
/// </summary>
/// <remarks>
/// <para>
/// 表の条件をすべて満たす最も高いレベルを「目標」として求め、そこから
/// <b>1 段ずつ</b>上げ下げする。実データで 2 段以上いっぺんに動くと、何が効いたのか
/// 分からなくなるため（計画書 §5.7 の降格も「1 段下げる」）。
/// </para>
/// <para>
/// 設定された上限（「提案まで」など）は目標より上へは進まない。上限で止めたときは降格として扱わない
/// （実績が悪いのではなく、設定で止めているだけ）。
/// </para>
/// <para>
/// <b>どのレベルでも保存の開始と削除は人の明示操作</b>（不変条件 I3）。
/// この型は「どこまで自動で下書きを置くか」だけを決める。
/// </para>
/// </remarks>
public static class AutomationPolicy
{
    /// <summary>昇降格の履歴として見る録画数。</summary>
    public const int RecentWindow = 10;

    /// <summary>レベルを判定する。</summary>
    /// <param name="assessment">学習例の件数と評価成績。</param>
    /// <param name="cap">上限レベル（既定は <see cref="AutomationLevel.Queue"/>）。</param>
    /// <param name="thresholds">しきい値。null なら既定。</param>
    /// <param name="previousLevel">前回のレベル。null なら前回が無い（初回）として、目標のレベルをそのまま使う。</param>
    public static LevelDecision Evaluate(
        LevelAssessment assessment,
        AutomationLevel cap = AutomationLevel.Queue,
        AutomationThresholds? thresholds = null,
        AutomationLevel? previousLevel = null)
    {
        ArgumentNullException.ThrowIfNull(assessment);

        var limits = (thresholds ?? AutomationThresholds.Default).Normalized();
        var reasons = new List<string>(4);

        var target = TargetLevel(assessment, limits);
        var demoted = false;
        var promoted = false;
        var level = target;

        if (previousLevel is { } previous)
        {
            if ((int)target > (int)previous)
            {
                // 昇格は 1 段ずつ（目標まで届いていても、まず 1 段）。
                level = (AutomationLevel)((int)previous + 1);
                promoted = true;
                if ((int)level < (int)target)
                {
                    reasons.Add($"条件は満たしていますが、1 段ずつ上げるため {LevelName(previous)} → {LevelName(level)} にしました");
                }
            }
            else if ((int)target < (int)previous)
            {
                // 降格も 1 段ずつ（計画書 §5.7「直近 10 本の実績が条件を割ったら 1 段下げる」）。
                level = (AutomationLevel)((int)previous - 1);
                demoted = true;
            }
        }

        // ---- 上限（「提案まで」などの固定）----
        var limitedByCap = (int)target > (int)cap;
        if ((int)level > (int)cap)
        {
            level = cap;
        }

        if (limitedByCap)
        {
            demoted = false;
            promoted = false;
            reasons.Add($"上限の設定（{LevelName(cap)}）に合わせています");
        }

        // 上限で止めたときは昇降格の通知を出さない（設定で止めているだけで、実績の話ではない）。
        var notice = limitedByCap
            ? null
            : demoted
            ? $"直近の実績が条件を下回ったため {LevelName(previousLevel!.Value)} → {LevelName(level)} に下げました"
            : promoted
                ? $"実績が条件に届いたため {LevelName(previousLevel!.Value)} → {LevelName(level)} に上げました"
                : null;

        reasons.Insert(0, $"学習 {assessment.ExampleCount} 本・レベル {(int)level}（{LevelName(level)}）");
        if (assessment.ExampleCount > 0 && assessment.ClipRecall > 0)
        {
            reasons.Add($"クリップ再現率 {assessment.ClipRecall:P0}・境界のずれ 中央値 {assessment.BoundaryErrorMedianSegments:0.#}");
        }

        if (notice is not null)
        {
            reasons.Insert(1, notice);
        }

        var next = NextRequirement(level, assessment, limits);
        return new LevelDecision(level, cap, demoted, reasons, next) { Notice = notice };
    }

    /// <summary>条件（表）だけから見た目標のレベル。しきい値は <paramref name="thresholds"/>。</summary>
    public static AutomationLevel TargetLevel(LevelAssessment assessment, AutomationThresholds? thresholds = null)
    {
        ArgumentNullException.ThrowIfNull(assessment);

        var limits = (thresholds ?? AutomationThresholds.Default).Normalized();

        var suggestReady = assessment.ExampleCount >= limits.SuggestExamples
            && assessment.ClipRecall >= limits.SuggestRecall;
        if (!suggestReady) return AutomationLevel.Collecting;

        var draftReady = assessment.ExampleCount >= limits.DraftExamples
            && assessment.ClipRecall >= limits.DraftRecall
            && assessment.BoundaryErrorMedianSegments <= limits.DraftMaximumBoundaryError
            && assessment.RecentRejectionRate <= limits.DraftMaximumRejectionRate;
        if (!draftReady) return AutomationLevel.Suggest;

        var queueReady = assessment.ExampleCount >= limits.QueueExamples
            && assessment.RecentRecordingCount > 0
            && assessment.RecentUnchangedRate >= limits.QueueMinimumUnchangedRate
            && assessment.RecentManualAdded <= limits.QueueMaximumManualAdded;
        return queueReady ? AutomationLevel.Queue : AutomationLevel.Draft;
    }

    /// <summary>次のレベルへ進むのに足りないもの（レベル最大なら null）。</summary>
    public static string? NextRequirement(AutomationLevel level, LevelAssessment assessment, AutomationThresholds? thresholds = null)
    {
        ArgumentNullException.ThrowIfNull(assessment);

        var limits = (thresholds ?? AutomationThresholds.Default).Normalized();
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

    /// <summary>レベルの表示名（「収集中」「提案」など）。</summary>
    public static string LevelName(AutomationLevel level) => level switch
    {
        AutomationLevel.Collecting => "収集中",
        AutomationLevel.Suggest => "提案",
        AutomationLevel.Draft => "下書き",
        AutomationLevel.Queue => "連続確認",
        _ => "不明",
    };

    /// <summary>
    /// 直近の実績（<see cref="LearningCommit"/> の履歴）を要約する（docs/auto-cut-learning-plan.md §5.6）。
    /// </summary>
    /// <remarks>
    /// 無修正率は「提案がそのまま最終結果になった録画の割合」。境界を 1 つでも動かした録画は
    /// 無修正に数えない（動かした事実は「そのままでは使えなかった」ことを意味する）。
    /// 境界のずれは開始・終了の大きい方を 1 件として集め、最後に中央値へする
    /// （録画ごとの平均を使うと、短い録画と長い録画が同じ重みになるため）。
    /// </remarks>
    /// <param name="examples">学習例。</param>
    /// <param name="window">見る録画数（既定 10）。</param>
    public static RecentOutcomeSummary SummarizeRecentOutcomes(
        IReadOnlyList<LearningExample> examples,
        int window = RecentWindow)
    {
        ArgumentNullException.ThrowIfNull(examples);

        var ordered = examples
            .Where(example => example.Commits.Count > 0)
            .OrderByDescending(example => example.UpdatedAt)
            .Take(Math.Max(window, 1))
            .ToList();

        if (ordered.Count == 0) return RecentOutcomeSummary.Empty;

        var considered = 0;
        var unchanged = 0;
        var edited = 0;
        var rejectedRecordings = 0;
        var rejectedOutcomes = 0;
        var totalOutcomes = 0;
        var manualAdded = 0;
        var shifts = new List<double>();

        foreach (var example in ordered)
        {
            var last = example.Commits[^1];
            if (last.Outcomes.Count == 0 && last.Suggestion is null) continue;

            considered++;
            manualAdded += last.ManualAdded;

            var anyRejected = false;
            var anyEdited = false;
            foreach (var outcome in last.Outcomes)
            {
                totalOutcomes++;
                if (outcome.Result == LearningOutcomeResult.Rejected)
                {
                    rejectedOutcomes++;
                    anyRejected = true;
                    continue;
                }

                var shift = RecentOutcomeSummary.Shift(outcome);
                shifts.Add(shift);
                // 「動かした」はずれ量ではなく結果の種類で判定する。ずれは特徴量の抽出が
                // 済んだ時点で埋め直されるので、抽出前のコミットでは 0 のまま残りうるため。
                if (outcome.Result == LearningOutcomeResult.Edited || shift > 0) anyEdited = true;
            }

            if (anyRejected) rejectedRecordings++;
            else if (anyEdited) edited++;
            else unchanged++;
        }

        if (considered == 0) return RecentOutcomeSummary.Empty;

        return new RecentOutcomeSummary(
            considered,
            unchanged,
            edited,
            rejectedRecordings,
            (double)unchanged / considered,
            totalOutcomes > 0 ? (double)rejectedOutcomes / totalOutcomes : 0,
            shifts.Count > 0 ? Models.ClipShapeStatistics.Quantile(shifts, 0.5) : 0,
            manualAdded);
    }
}
