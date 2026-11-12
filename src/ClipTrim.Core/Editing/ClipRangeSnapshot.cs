using System.Globalization;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Editing;

/// <summary>セッション JSON に永続化する範囲。64bit 整数は文字列として保存する（technical-spec §4）。</summary>
/// <remarks>
/// <para>
/// 提案の由来と確認状態（docs/auto-cut-learning-plan.md §6.1）は任意項目として持つ。列挙は名前で保存し、
/// 手動・確認不要（既定値）のときは書き出さないので、手動クリップの保存結果は従来と同じ形になる。
/// </para>
/// <para>
/// 旧セッション JSON（この項目が無い）は手動・確認不要として読む。セッション JSON の schemaVersion は 1 のまま
/// （増やすと既存ファイルを読めなくなるため、任意項目の追加で済ませる）。
/// 未知の文字列が入っていても例外にせず既定値へフォールバックする（アプリの更新差でセッション全体を
/// 失わないことを、読めない1件を捨てない方針より優先する）。
/// </para>
/// </remarks>
public sealed record ClipRangeSnapshot(
    string Id,
    string? Name,
    string? RequestedInPts,
    string? RequestedOutPts,
    string? StartPts,
    string? EndPts)
{
    /// <summary>由来（<c>Manual</c> / <c>Suggested</c>）。null または不明な値は手動として読む。</summary>
    public string? Origin { get; init; }

    /// <summary>提案ID（<c>D</c> 形式の文字列）。手動・提案なしなら null。</summary>
    public string? SuggestionId { get; init; }

    /// <summary>確認状態（<c>NotRequired</c> / <c>Pending</c> / <c>Approved</c>）。null または不明な値は確認不要として読む。</summary>
    public string? Review { get; init; }

    public static ClipRangeSnapshot From(CutRange range)
    {
        ArgumentNullException.ThrowIfNull(range);

        return new ClipRangeSnapshot(
            range.Id.ToString("D"),
            range.Name,
            range.RequestedInPts?.ToString(CultureInfo.InvariantCulture),
            range.RequestedOutPts?.ToString(CultureInfo.InvariantCulture),
            range.StartPts?.ToString(CultureInfo.InvariantCulture),
            range.EndPts?.ToString(CultureInfo.InvariantCulture))
        {
            Origin = FormatOrigin(range.Origin),
            SuggestionId = FormatSuggestionId(range.SuggestionId),
            Review = FormatReview(range.Review),
        };
    }

    public CutRange ToCutRange(TimeBase videoTimeBase) => new CutRange(
        Guid.TryParse(Id, out var id) ? id : Guid.NewGuid(),
        Name,
        Parse(RequestedInPts),
        Parse(RequestedOutPts),
        Parse(StartPts),
        Parse(EndPts),
        videoTimeBase)
    {
        Origin = ParseOrigin(Origin),
        SuggestionId = Guid.TryParse(SuggestionId, out var suggestionId) ? suggestionId : null,
        Review = ParseReview(Review),
    };

    /// <summary>由来の保存形式。手動（既定値）は null にして書き出さない。</summary>
    public static string? FormatOrigin(ClipOrigin origin) =>
        origin == ClipOrigin.Manual ? null : origin.ToString();

    /// <summary>提案IDの保存形式。無ければ null。</summary>
    public static string? FormatSuggestionId(Guid? suggestionId) => suggestionId?.ToString("D");

    /// <summary>確認状態の保存形式。確認不要（既定値）は null にして書き出さない。</summary>
    public static string? FormatReview(ReviewState review) =>
        review == ReviewState.NotRequired ? null : review.ToString();

    /// <summary>由来の読み取り。null・未知の文字列・数値文字列は手動として扱う（例外にしない）。</summary>
    public static ClipOrigin ParseOrigin(string? text) =>
        string.Equals(text, nameof(ClipOrigin.Suggested), StringComparison.OrdinalIgnoreCase)
            ? ClipOrigin.Suggested
            : ClipOrigin.Manual;

    /// <summary>確認状態の読み取り。null・未知の文字列・数値文字列は確認不要として扱う（例外にしない）。</summary>
    public static ReviewState ParseReview(string? text)
    {
        if (string.Equals(text, nameof(ReviewState.Approved), StringComparison.OrdinalIgnoreCase))
        {
            return ReviewState.Approved;
        }

        return string.Equals(text, nameof(ReviewState.Pending), StringComparison.OrdinalIgnoreCase)
            ? ReviewState.Pending
            : ReviewState.NotRequired;
    }

    private static long? Parse(string? text) =>
        long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value)
            ? value
            : null;
}
