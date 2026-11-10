namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// ウィンドウの DIP 幅から決まるレイアウト（ui-spec §2）。XAML の AdaptiveTrigger と同じ境界を
/// 数値として1か所に置き、ヘッドレスで境界（960 / 1120 DIP）と DPI 丸めを検証できるようにする。
/// カード構成（Themes/ClipTrimTheme.xaml と MainView.xaml）の寸法もここに集め、
/// 「最小 960×640 でもカードがはみ出さない」ことを数値で確認する。
/// </summary>
public static class LayoutMetrics
{
    /// <summary>右パネルを畳む境界。これ未満で畳み、クリップ一覧をタイムライン下の横並びにする。</summary>
    public const double NarrowThresholdDip = 1120;

    /// <summary>右パネルの初期幅（カード幅）。</summary>
    public const double RightPanelWidthDip = 320;

    /// <summary>最小ウィンドウサイズ。</summary>
    public const double MinimumWidthDip = 960;
    public const double MinimumHeightDip = 640;

    // ---- カード構成の寸法（MainView.xaml と揃える） ----

    /// <summary>ルートの外周の余白。ここは透明で Mica が見える。</summary>
    public const double OuterPaddingDip = 10;

    /// <summary>カード間の余白（カードは下端に margin を持たせる）。</summary>
    public const double CardGapDip = 10;

    /// <summary>カードの角丸。</summary>
    public const double CardRadiusDip = 16;

    /// <summary>ヘッダカードの高さ（内容 34 + 上下のカード内余白 22 + 枠 2）。</summary>
    public const double HeaderCardHeightDip = 58;

    /// <summary>再生バーのカードの高さ（ボタン 42 + 上下 20 + 枠 2）。</summary>
    public const double PlayBarCardHeightDip = 64;

    /// <summary>タイムラインのカードの高さ（つまみ6 + キャンバス144 + スクロールバー14 + 上下16 + 枠2）。</summary>
    public const double TimelineCardHeightDip = 182;

    /// <summary>タイムラインのキャンバスの高さ（帯は 0〜144 に収まる）。</summary>
    public const double TimelineCanvasHeightDip = 144;

    /// <summary>保存バーのカードの高さ（内容 34 + 上下 22 + 枠 2）。</summary>
    public const double SaveBarCardHeightDip = 58;

    /// <summary>通知帯のカードの高さ（1行）。</summary>
    public const double NoticeCardHeightDip = 44;

    /// <summary>狭い幅のときのクリップ一覧カードの最大の高さ。</summary>
    public const double NarrowClipPanelHeightDip = 140;

    public static bool IsNarrow(double windowWidthDip) => windowWidthDip < NarrowThresholdDip;

    public static bool IsRightPanelVisible(double windowWidthDip) => !IsNarrow(windowWidthDip);

    public static bool IsNarrowClipPanelVisible(double windowWidthDip) => IsNarrow(windowWidthDip);

    /// <summary>プレビュー領域の幅（右パネルがあるときはカード幅とカード間の分を除く）。</summary>
    public static double PreviewAreaWidthDip(double windowWidthDip)
    {
        var chrome = OuterPaddingDip * 2 + (IsRightPanelVisible(windowWidthDip) ? RightPanelWidthDip + CardGapDip : 0);
        return Math.Max(0, windowWidthDip - chrome);
    }

    /// <summary>
    /// カード構成の固定分の高さ（外周＋カード間＋プレビュー以外のカード）。
    /// 通知帯・狭い幅の一覧は見えているときだけ加算する。
    /// </summary>
    public static double ChromeHeightDip(bool noticeVisible, bool narrowPanelVisible)
    {
        var height = (OuterPaddingDip * 2)
                     + (CardGapDip * 4)
                     + HeaderCardHeightDip
                     + PlayBarCardHeightDip
                     + TimelineCardHeightDip
                     + SaveBarCardHeightDip;
        if (noticeVisible) height += NoticeCardHeightDip + CardGapDip;
        if (narrowPanelVisible) height += NarrowClipPanelHeightDip + CardGapDip;
        return height;
    }

    /// <summary>プレビュー行に残る高さ。0 以上（MinHeight を強制しないので、はみ出さない）。</summary>
    public static double PreviewRowHeightDip(double windowHeightDip, bool noticeVisible, bool narrowPanelVisible) =>
        Math.Max(0, windowHeightDip - ChromeHeightDip(noticeVisible, narrowPanelVisible));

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
