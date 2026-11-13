using ClipTrim.WinUI.ViewModels;

namespace ClipTrim.WinUI.Timeline;

/// <summary>タイムラインの帯の高さ（ui-spec §2）。描画とデータ生成で同じ値を使う。</summary>
public static class TimelineLayout
{
    public const double TickBandHeight = 20;
    public const double ThumbnailBandTop = 20;
    public const double ThumbnailBandHeight = 44;

    /// <summary>スコア帯（サムネイル帯とクリップレーンの間。docs/auto-cut-learning-plan.md §7.1）。</summary>
    public const double ScoreBandTop = 64;
    public const double ScoreBandHeight = 8;

    public const double ClipBandTop = 72;
    public const double ClipBandHeight = 44;
    public const double WaveformBandTop = 116;
    public const double WaveformBandHeight = 36;

    /// <summary>スコア帯からクリップレーンまでの区切り。</summary>
    public const double TotalBandHeight = WaveformBandTop + WaveformBandHeight;

    /// <summary>境界ハンドルの当たり判定の幅（見た目より広い。ui-spec §4.2）。</summary>
    public const double HandleHitWidth = 14;
}

/// <summary>タイムラインに描く要素の種類。View はこれを見て FrameworkElement を作る。</summary>
public enum TimelineSceneKind
{
    TickLine,
    TickLabel,
    BoundaryMark,
    ThumbnailCell,
    ScoreCell,
    BandSeparator,
    ClipBar,
    ClipHandle,
    Waveform,
    Playhead,
    EmptyHint,

    /// <summary>採用前の提案（破線の輪郭だけ。docs/auto-cut-learning-plan.md §7.1）。</summary>
    SuggestionBar,

    /// <summary>未確認の提案クリップ（斜線＋「提案 ?」）。</summary>
    SuggestionPending,

    /// <summary>確認済みの提案クリップに付ける小さな「提案」印。</summary>
    SuggestionMark,
}

/// <summary>
/// 描画する1要素。数値と色だけを持ち、WinUI の型に依存しない（ヘッドレスで差分を測れるようにする）。
/// </summary>
public sealed record TimelineSceneItem(
    string Key,
    TimelineSceneKind Kind,
    double X,
    double Y,
    double Width = 0,
    double Height = 0,
    string? ColorHex = null,
    string? SecondaryColorHex = null,
    double Opacity = 1,
    double Thickness = 1,
    string? Text = null,
    IReadOnlyList<(double X, double Y)>? Points = null,
    int ZIndex = 0)
{
    /// <summary>帯セルの画像を引くための安全境界 PTS（サムネイルのみ）。</summary>
    public long? ImagePts { get; init; }
}

/// <summary>タイムライン全体の描画データ。Changed が無ければ要素を作り直さない。</summary>
public sealed record TimelineScene(IReadOnlyList<TimelineSceneItem> Items, bool HasContent, TimelineSceneItem? EmptyHint = null);

/// <summary>
/// タイムラインの配色。テーマ（面のランプ）とシステムアクセントは View が渡す。
/// アクセントを使うのは「再生位置」と「選択中クリップ」だけ（unslop: アクセントは3種類まで）。
/// </summary>
public sealed record TimelineSceneColors(
    string AccentHex,
    string BarFillHex,
    string BarBorderHex,
    string CellHex,
    string TextHex,
    string MutedHex)
{
    /// <summary>既定（ダークのランプ）。ヘッドレス検証と、配色が取れないときの予備。</summary>
    public static readonly TimelineSceneColors Dark = new(
        AccentHex: "#FF3B82F6",
        BarFillHex: "#FF2A2A2E",
        BarBorderHex: "#24FFFFFF",
        CellHex: "#FF232325",
        TextHex: "#FFEDEDED",
        MutedHex: "#FF85858B");

    /// <summary>ライトのランプ。</summary>
    public static readonly TimelineSceneColors Light = new(
        AccentHex: "#FF3B82F6",
        BarFillHex: "#FFECECEF",
        BarBorderHex: "#24000000",
        CellHex: "#FFF4F4F5",
        TextHex: "#FF171717",
        MutedHex: "#FF6F6F6F");
}

/// <summary>前回の描画データとの差分。作成・更新・削除だけを行う（全消し＋全作成をしない）。</summary>
public readonly record struct TimelineSceneChange(
    IReadOnlyList<TimelineSceneItem> Create,
    IReadOnlyList<TimelineSceneItem> Update,
    IReadOnlyList<string> Remove,
    int Unchanged)
{
    public int Created => Create.Count;

    public int Updated => Update.Count;

    public int Removed => Remove.Count;
}

/// <summary>
/// タイムラインの描画データを作る。要素のキーは安定させ、スクロール・ズーム・再生位置の更新で
/// 同じ要素を使い回せるようにする（ui-spec §5。240fps 素材で毎フレーム作り直さない）。
/// </summary>
public static class TimelineSceneBuilder
{
    private const string HandleFillColor = "#F0FFFFFF";
    private const string EmptyHintText = "ここをドラッグ、または I / O で開始・終了";

    /// <summary>
    /// スコア 0〜1 を濃淡（不透明度）へ写す。帯として読める範囲（0.12〜0.72）に収める。
    /// 色は使わず濃淡だけで表す（docs/auto-cut-learning-plan.md §7.1）。
    /// </summary>
    private static double ScoreOpacity(float score) => 0.12 + (Math.Clamp(score, 0f, 1f) * 0.6);

    public static TimelineScene Build(TimelineSnapshot snapshot, bool showEmptyClipLaneHint, TimelineSceneColors? colors = null)
    {
        ArgumentNullException.ThrowIfNull(snapshot);
        colors ??= TimelineSceneColors.Dark;
        if (!snapshot.HasContent)
        {
            var hint = new TimelineSceneItem(
                "empty-hint",
                TimelineSceneKind.EmptyHint,
                0,
                0,
                snapshot.WidthDip,
                snapshot.HeightDip,
                ColorHex: "#99FFFFFF",
                Text: "動画を開くとタイムラインが表示されます",
                ZIndex: 5);
            return new TimelineScene(Array.Empty<TimelineSceneItem>(), HasContent: false, hint);
        }

        var items = new List<TimelineSceneItem>(512);

        // 1) 時刻目盛り（線 + ラベル）
        for (var i = 0; i < snapshot.Ticks.Count; i++)
        {
            var tick = snapshot.Ticks[i];
            items.Add(new TimelineSceneItem(
                "tick:" + i,
                TimelineSceneKind.TickLine,
                tick.X,
                TimelineLayout.TickBandHeight - 5,
                Height: 5,
                ColorHex: colors.MutedHex,
                Thickness: 1));
            items.Add(new TimelineSceneItem(
                "tick-label:" + i,
                TimelineSceneKind.TickLabel,
                tick.X + 2,
                0,
                ColorHex: colors.MutedHex,
                Text: tick.Label));
        }

        // 2) 安全境界の目盛り
        for (var i = 0; i < snapshot.BoundaryMarks.Count; i++)
        {
            var mark = snapshot.BoundaryMarks[i];
            items.Add(new TimelineSceneItem(
                "boundary:" + i,
                TimelineSceneKind.BoundaryMark,
                mark.X,
                TimelineLayout.TickBandHeight,
                Height: TimelineLayout.ThumbnailBandTop + TimelineLayout.ThumbnailBandHeight - TimelineLayout.TickBandHeight,
                ColorHex: colors.MutedHex,
                Thickness: 1));
        }

        // 3) サムネイル帯
        for (var i = 0; i < snapshot.ThumbnailCells.Count; i++)
        {
            var cell = snapshot.ThumbnailCells[i];
            items.Add(new TimelineSceneItem(
                "cell:" + i,
                TimelineSceneKind.ThumbnailCell,
                cell.X,
                TimelineLayout.ThumbnailBandTop,
                Math.Max(1, cell.Width - 1),
                TimelineLayout.ThumbnailBandHeight,
                ColorHex: colors.CellHex,
                Opacity: 1)
            {
                // 表示する画像は安全境界（キーフレーム）の PTS で引く。色は取得までのプレースホルダ。
                ImagePts = cell.BoundaryPts,
            });
        }
        items.Add(new TimelineSceneItem(
            "band-separator:thumbnail",
            TimelineSceneKind.BandSeparator,
            0,
            TimelineLayout.ThumbnailBandTop + TimelineLayout.ThumbnailBandHeight,
            snapshot.WidthDip,
            ColorHex: colors.BarBorderHex));

        // 3.5) スコア帯（提案の根拠。濃淡だけで表し、新しいアクセント色は足さない）
        if (snapshot.ScoreCells is { Count: > 0 } scoreCells)
        {
            for (var i = 0; i < scoreCells.Count; i++)
            {
                var score = scoreCells[i];
                items.Add(new TimelineSceneItem(
                    "score:" + score.SegmentIndex.ToString(System.Globalization.CultureInfo.InvariantCulture),
                    TimelineSceneKind.ScoreCell,
                    score.X,
                    TimelineLayout.ScoreBandTop,
                    Math.Max(1, score.Width - 1),
                    TimelineLayout.ScoreBandHeight,
                    ColorHex: colors.MutedHex,
                    Opacity: ScoreOpacity(score.Score)));
            }
        }
        items.Add(new TimelineSceneItem(
            "band-separator:score",
            TimelineSceneKind.BandSeparator,
            0,
            TimelineLayout.ScoreBandTop + TimelineLayout.ScoreBandHeight,
            snapshot.WidthDip,
            ColorHex: colors.BarBorderHex));

        // 4) クリップレーン（帯 + 境界ハンドル）
        foreach (var bar in snapshot.ClipBars)
        {
            var barWidth = Math.Max(2, bar.Width);
            var barTop = TimelineLayout.ClipBandTop + 4;
            var barHeight = TimelineLayout.ClipBandHeight - 8;

            if (bar.IsSuggested && bar.IsAwaitingReview)
            {
                // 未確認の提案: 斜線＋「提案 ?」（docs/auto-cut-learning-plan.md §7.1）。
                // キーは種類ごとに分ける。確認済みへ移ると要素の型が変わるため、
                // 同じキーで使い回すと ApplySceneItem のキャストで落ちる。
                items.Add(new TimelineSceneItem(
                    "pending:" + bar.ClipId.ToString("N"),
                    TimelineSceneKind.SuggestionPending,
                    bar.X,
                    barTop,
                    barWidth,
                    barHeight,
                    ColorHex: colors.TextHex,
                    SecondaryColorHex: bar.IsTarget ? colors.AccentHex : colors.BarBorderHex,
                    Opacity: 1,
                    Thickness: 1,
                    Text: bar.ShowLabel ? "提案 ?" : null));
            }
            else
            {
                items.Add(new TimelineSceneItem(
                    "clip:" + bar.ClipId.ToString("N"),
                    TimelineSceneKind.ClipBar,
                    bar.X,
                    barTop,
                    barWidth,
                    barHeight,
                    ColorHex: colors.BarFillHex,
                    SecondaryColorHex: bar.IsTarget ? colors.AccentHex : colors.BarBorderHex,
                    Opacity: bar.IsComplete ? 1 : 0.6,
                    Thickness: bar.IsTarget ? 1 : 1,
                    Text: bar.ShowLabel ? (bar.IsComplete ? bar.Label : bar.Label + "（未完成）") : null));

                if (bar.IsSuggested && bar.IsComplete)
                {
                    // 確認済みの提案: 通常のクリップ表示＋小さな「提案」印。
                    items.Add(new TimelineSceneItem(
                        "suggestion-mark:" + bar.ClipId.ToString("N"),
                        TimelineSceneKind.SuggestionMark,
                        bar.X + Math.Max(2, bar.Width) - 40,
                        barTop + 2,
                        36,
                        16,
                        ColorHex: colors.TextHex,
                        SecondaryColorHex: colors.BarFillHex,
                        Text: "提案",
                        ZIndex: 8));
                }
            }

            if (!bar.IsComplete) continue;
            var handleTop = TimelineLayout.ClipBandTop + 4;
            var handleHeight = TimelineLayout.ClipBandHeight - 8;
            items.Add(new TimelineSceneItem(
                "clip-handle:" + bar.ClipId.ToString("N") + ":start",
                TimelineSceneKind.ClipHandle,
                bar.X,
                handleTop,
                8,
                handleHeight,
                ColorHex: HandleFillColor,
                SecondaryColorHex: colors.BarBorderHex));
            items.Add(new TimelineSceneItem(
                "clip-handle:" + bar.ClipId.ToString("N") + ":end",
                TimelineSceneKind.ClipHandle,
                bar.X + barWidth - 8,
                handleTop,
                8,
                handleHeight,
                ColorHex: HandleFillColor,
                SecondaryColorHex: colors.BarBorderHex));
        }

        if (showEmptyClipLaneHint && snapshot.ClipBars.Count == 0)
        {
            items.Add(new TimelineSceneItem(
                "clip-lane-hint",
                TimelineSceneKind.EmptyHint,
                10,
                TimelineLayout.ClipBandTop + 12,
                ColorHex: colors.MutedHex,
                Text: EmptyHintText,
                ZIndex: 5));
        }

        // 4.5) 採用前の提案（クリップレーンに重ねる破線の輪郭だけ）
        if (snapshot.SuggestedBars is { Count: > 0 } proposals)
        {
            foreach (var proposal in proposals)
            {
                items.Add(new TimelineSceneItem(
                    "suggestion:" + proposal.SuggestionId.ToString("N"),
                    TimelineSceneKind.SuggestionBar,
                    proposal.X,
                    TimelineLayout.ClipBandTop + 4,
                    Math.Max(2, proposal.Width),
                    TimelineLayout.ClipBandHeight - 8,
                    ColorHex: colors.TextHex,
                    Opacity: 0.75,
                    Thickness: 1,
                    ZIndex: 6));
            }
        }

        // 5) 波形（1本の折れ線にまとめる）
        items.Add(new TimelineSceneItem(
            "band-separator:waveform",
            TimelineSceneKind.BandSeparator,
            0,
            TimelineLayout.WaveformBandTop,
            snapshot.WidthDip,
            ColorHex: colors.BarBorderHex));
        if (snapshot.WaveformPoints.Count > 0)
        {
            var points = new List<(double X, double Y)>(snapshot.WaveformPoints.Count * 2);
            foreach (var (x, yTop, yBottom) in snapshot.WaveformPoints)
            {
                points.Add((x, TimelineLayout.WaveformBandTop + yTop));
                points.Add((x, TimelineLayout.WaveformBandTop + yBottom));
            }
            items.Add(new TimelineSceneItem(
                "waveform",
                TimelineSceneKind.Waveform,
                0,
                TimelineLayout.WaveformBandTop,
                snapshot.WidthDip,
                TimelineLayout.WaveformBandHeight,
                ColorHex: colors.MutedHex,
                Points: points));
        }

        // 6) 再生位置（毎フレーム動くが、要素は1つを使い回す）
        items.Add(new TimelineSceneItem(
            "playhead",
            TimelineSceneKind.Playhead,
            snapshot.PlayheadX,
            0,
            Height: snapshot.HeightDip,
            ColorHex: colors.AccentHex,
            Thickness: 2,
            ZIndex: 30));

        return new TimelineScene(items, HasContent: true);
    }

    /// <summary>前回と今回の描画データを突き合わせる。キーが同じで内容が同じ要素は触らない。</summary>
    public static TimelineSceneChange Compare(IReadOnlyList<TimelineSceneItem> previous, IReadOnlyList<TimelineSceneItem> next)
    {
        ArgumentNullException.ThrowIfNull(previous);
        ArgumentNullException.ThrowIfNull(next);

        var previousByKey = new Dictionary<string, TimelineSceneItem>(previous.Count, StringComparer.Ordinal);
        foreach (var item in previous) previousByKey[item.Key] = item;

        var create = new List<TimelineSceneItem>();
        var update = new List<TimelineSceneItem>();
        var unchanged = 0;
        var nextKeys = new HashSet<string>(next.Count, StringComparer.Ordinal);

        foreach (var item in next)
        {
            nextKeys.Add(item.Key);
            if (!previousByKey.TryGetValue(item.Key, out var old))
            {
                create.Add(item);
                continue;
            }
            if (Equals(old, item)) unchanged++;
            else update.Add(item);
        }

        List<string>? remove = null;
        foreach (var key in previousByKey.Keys)
        {
            if (nextKeys.Contains(key)) continue;
            (remove ??= new List<string>()).Add(key);
        }

        return new TimelineSceneChange(create, update, remove ?? (IReadOnlyList<string>)Array.Empty<string>(), unchanged);
    }
}
