namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// ウィンドウの DIP 幅から決まるレイアウト（ui-spec §2）。XAML の AdaptiveTrigger と同じ境界を
/// 数値として1か所に置き、ヘッドレスで境界（960 / 1120 DIP）と DPI 丸めを検証できるようにする。
/// </summary>
public static class LayoutMetrics
{
    /// <summary>右パネルを畳む境界。これ未満で畳み、クリップ一覧をタイムライン下の横並びにする。</summary>
    public const double NarrowThresholdDip = 1120;

    /// <summary>右パネルの初期幅。</summary>
    public const double RightPanelWidthDip = 320;

    /// <summary>最小ウィンドウサイズ。</summary>
    public const double MinimumWidthDip = 960;
    public const double MinimumHeightDip = 640;

    /// <summary>タイムラインの初期高さ。</summary>
    public const double TimelineHeightDip = 172;

    public static bool IsNarrow(double windowWidthDip) => windowWidthDip < NarrowThresholdDip;

    public static bool IsRightPanelVisible(double windowWidthDip) => !IsNarrow(windowWidthDip);

    public static bool IsNarrowClipPanelVisible(double windowWidthDip) => IsNarrow(windowWidthDip);

    /// <summary>プレビュー領域の幅（右パネルがあるときはその分を除く）。</summary>
    public static double PreviewAreaWidthDip(double windowWidthDip) =>
        Math.Max(0, windowWidthDip - (IsRightPanelVisible(windowWidthDip) ? RightPanelWidthDip : 0));

    /// <summary>素材のアスペクト比を保ってプレビュー領域へ収める（16:9）。</summary>
    public static (double Width, double Height) FitPreview(double areaWidthDip, double areaHeightDip, double aspectWidth = 16, double aspectHeight = 9)
    {
        if (areaWidthDip <= 0 || areaHeightDip <= 0 || aspectWidth <= 0 || aspectHeight <= 0) return (0, 0);
        var height = areaHeightDip;
        var width = height * aspectWidth / aspectHeight;
        if (width > areaWidthDip)
        {
            width = areaWidthDip;
            height = width * aspectHeight / aspectWidth;
        }
        return (width, height);
    }
}
