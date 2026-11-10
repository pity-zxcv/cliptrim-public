using ClipTrim.Core.Time;

namespace ClipTrim.Core.Editing;

/// <summary>セッション JSON に永続化する範囲。64bit 整数は文字列として保存する（technical-spec §4）。</summary>
public sealed record ClipRangeSnapshot(
    string Id,
    string? Name,
    string? RequestedInPts,
    string? RequestedOutPts,
    string? StartPts,
    string? EndPts)
{
    public static ClipRangeSnapshot From(CutRange range) => new(
        range.Id.ToString("D"),
        range.Name,
        range.RequestedInPts?.ToString(System.Globalization.CultureInfo.InvariantCulture),
        range.RequestedOutPts?.ToString(System.Globalization.CultureInfo.InvariantCulture),
        range.StartPts?.ToString(System.Globalization.CultureInfo.InvariantCulture),
        range.EndPts?.ToString(System.Globalization.CultureInfo.InvariantCulture));

    public CutRange ToCutRange(TimeBase videoTimeBase) => new(
        Guid.TryParse(Id, out var id) ? id : Guid.NewGuid(),
        Name,
        Parse(RequestedInPts),
        Parse(RequestedOutPts),
        Parse(StartPts),
        Parse(EndPts),
        videoTimeBase);

    private static long? Parse(string? text) =>
        long.TryParse(text, System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out var value)
            ? value
            : null;
}
