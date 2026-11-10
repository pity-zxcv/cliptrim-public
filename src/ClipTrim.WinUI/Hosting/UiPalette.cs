using ClipTrim.WinUI.Timeline;

namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// 面のランプ（Themes/ClipTrimTheme.xaml と同じ値）と、タイムラインへ渡す配色。
/// タイムラインは WinUI の型を持たない層で描くため、色は文字列で受け渡す。
/// テーマ辞書とこの定数の値は一致させること（違うと画面とタイムラインの色が食い違う）。
/// </summary>
public static class UiPalette
{
    // ダーク: わずかに青みのあるインク寄りのグラファイト
    public const string DarkDeepest = "#0F0F10";
    public const string DarkPage = "#141415";
    public const string DarkCard = "#19191B";
    public const string DarkRaised = "#232325";
    public const string DarkHairline = "#14FFFFFF";
    public const string DarkTextPrimary = "#EDEDED";
    public const string DarkTextSecondary = "#A1A1A6";
    public const string DarkTextMuted = "#85858B";

    // ライト
    public const string LightDeepest = "#F2F2F3";
    public const string LightPage = "#FAFAFA";
    public const string LightCard = "#FFFFFF";
    public const string LightRaised = "#F4F4F5";
    public const string LightHairline = "#14000000";
    public const string LightTextPrimary = "#171717";
    public const string LightTextSecondary = "#525252";
    public const string LightTextMuted = "#6F6F6F";

    /// <summary>アクセントが取れないときの予備（Windows の標準アクセントに近い青）。</summary>
    public const string FallbackAccent = "#FF3B82F6";

    /// <summary>タイムラインの配色。アクセントは再生位置と選択中クリップだけに使う。</summary>
    public static TimelineSceneColors ForTimeline(bool dark, string? accentHex)
    {
        var accent = string.IsNullOrWhiteSpace(accentHex) ? FallbackAccent : accentHex;
        return dark
            ? new TimelineSceneColors(accent, DarkRaised, DarkHairline, DarkCard, DarkTextPrimary, DarkTextMuted)
            : new TimelineSceneColors(accent, LightRaised, LightHairline, LightCard, LightTextPrimary, LightTextMuted);
    }
}
