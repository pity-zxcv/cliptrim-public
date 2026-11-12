namespace ClipTrim.Core.Learning;

/// <summary>
/// 録画1本分の学習例（docs/auto-cut-learning-plan.md §4.3）。保存に成功した範囲が正解ラベルになる。
/// </summary>
/// <remarks>
/// <para>
/// <see cref="KeptRanges"/> はその元動画で保存に成功した範囲の和集合。後から別のクリップを追加保存した
/// 場合は足す（重なりは結合）。ラベル付けの作業は要らない。
/// </para>
/// <para>
/// クリップを1件も保存しなかった録画は学習例にしない（「全部捨てる」が正解だったのか後回しなのか
/// 区別できないため。計画書 §10-5 の既定案）。<see cref="IsTrainable"/> がその判定。
/// </para>
/// </remarks>
public sealed record LearningExample(
    string SourceSha256,
    string FileName,
    string Directory,
    string ProfileKey,
    int FeatureSchemaVersion,
    IReadOnlyList<LearningRange> KeptRanges,
    IReadOnlyList<LearningCommit> Commits,
    bool ExcludedFromTraining,
    DateTimeOffset FirstRecordedAt,
    DateTimeOffset UpdatedAt)
{
    public const int SchemaVersion = 1;

    /// <summary>学習に使えるか。除外されていておらず、保存できた範囲が1つ以上あるもの。</summary>
    public bool IsTrainable => !ExcludedFromTraining && KeptRanges.Count > 0;

    /// <summary>保存できた範囲の合計秒。<see cref="Segments"/> と突き合わせて奇妙な例を見つけるのに使う。</summary>
    public double KeptSeconds => KeptRanges.Sum(range => (range.EndPts - range.StartPts) / 15360.0);

    public LearningExample WithRange(LearningRange range) => this with
    {
        KeptRanges = Merge(KeptRanges, range),
        UpdatedAt = DateTimeOffset.UtcNow,
    };

    /// <summary>既存の範囲に足して、重なりを結合した和集合を返す。</summary>
    public static IReadOnlyList<LearningRange> Merge(IReadOnlyList<LearningRange> existing, LearningRange added)
    {
        ArgumentNullException.ThrowIfNull(existing);
        ArgumentNullException.ThrowIfNull(added);

        var all = existing.Append(added).Where(range => range.EndPts > range.StartPts).OrderBy(range => range.StartPts).ToList();
        var merged = new List<LearningRange>(all.Count);
        foreach (var range in all)
        {
            if (merged.Count > 0 && range.StartPts <= merged[^1].EndPts)
            {
                var last = merged[^1];
                merged[^1] = last with { EndPts = Math.Max(last.EndPts, range.EndPts) };
                continue;
            }

            merged.Add(range);
        }

        return merged;
    }
}

/// <summary>保存に成功した範囲（映像 time_base、終了は排他）。</summary>
public sealed record LearningRange(long StartPts, long EndPts)
{
    public long LengthTicks => EndPts - StartPts;

    /// <summary>2範囲の IoU（0〜1）。提案と最終範囲の対応付けに使う（計画書 §4.3）。</summary>
    public static double IoU(LearningRange a, LearningRange b)
    {
        var intersection = Math.Min(a.EndPts, b.EndPts) - Math.Max(a.StartPts, b.StartPts);
        if (intersection <= 0) return 0;
        var union = Math.Max(a.EndPts, b.EndPts) - Math.Min(a.StartPts, b.StartPts);
        return union <= 0 ? 0 : (double)intersection / union;
    }
}

/// <summary>1回の保存（確定した計画）と、そのとき出ていた提案。</summary>
public sealed record LearningCommit(
    string PlanId,
    DateTimeOffset CommittedAt,
    LearningSuggestion? Suggestion,
    IReadOnlyList<LearningOutcome> Outcomes,
    int ManualAdded)
{
    public const double MatchIoU = 0.5;
}

/// <summary>そのとき画面に出ていた提案一式（モデルが無ければ null）。</summary>
public sealed record LearningSuggestion(string ModelId, string Level, IReadOnlyList<LearningRange> Ranges);

/// <summary>提案1件の結果（計画書 §4.3）。評価ボタンなどの UI は作らず、IoU で自動対応付ける。</summary>
/// <param name="SuggestionId">提案ID。</param>
/// <param name="Result">accepted（無修正）/ edited（境界を動かした）/ rejected（削除した）。</param>
/// <param name="StartShiftSegments">開始のずれ（セグメント数）。編集で動いた量。</param>
/// <param name="EndShiftSegments">終了のずれ（セグメント数）。</param>
public sealed record LearningOutcome(Guid SuggestionId, LearningOutcomeResult Result, int StartShiftSegments, int EndShiftSegments);

public enum LearningOutcomeResult
{
    /// <summary>提案どおり保存された（無修正）。</summary>
    Accepted = 0,

    /// <summary>境界を動かして保存された。</summary>
    Edited = 1,

    /// <summary>提案が却下された（クリップが削除され、その範囲は保存されなかった）。</summary>
    Rejected = 2,
}
