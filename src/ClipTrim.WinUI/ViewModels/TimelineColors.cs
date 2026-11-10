namespace ClipTrim.WinUI.ViewModels;

/// <summary>クリップの色の目印。色だけで区別しないための補助（design §5）。</summary>
public static class TimelineColors
{
    private static readonly string[] Palette =
    {
        "#2E6FB7", "#2F7D63", "#8A5A2B", "#6B4E9E", "#1F6F8B", "#8C4A5A",
    };

    public static string ForOrdinal(int ordinal) => Palette[(Math.Max(ordinal, 1) - 1) % Palette.Length];
}
