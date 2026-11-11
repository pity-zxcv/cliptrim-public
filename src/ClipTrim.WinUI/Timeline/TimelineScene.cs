using ClipTrim.WinUI.ViewModels;

namespace ClipTrim.WinUI.Timeline;

/// <summary>タイムラインの帯の高さ（ui-spec §2）。描画とデータ生成で同じ値を使う。</summary>
public static class TimelineLayout
{
    public const double TickBandHeight = 20;
    public const double ThumbnailBandTop = 20;
    public const double ThumbnailBandHeight = 44;
    public const double ClipBandTop = 64;
    public const double ClipBandHeight = 44;
    public const double WaveformBandTop = 108;
    public const double WaveformBandHeight = 36;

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
    BandSeparator,
    ClipBar,
    ClipHandle,
    Waveform,
    Playhead,
    EmptyHint,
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

        // 4) クリップレーン（帯 + 境界ハンドル）
        foreach (var bar in snapshot.ClipBars)
        {
            var barWidth = Math.Max(2, bar.Width);
            items.Add(new TimelineSceneItem(
                "clip:" + bar.ClipId.ToString("N"),
                TimelineSceneKind.ClipBar,
                bar.X,
                TimelineLayout.ClipBandTop + 4,
                barWidth,
                TimelineLayout.ClipBandHeight - 8,
                ColorHex: colors.BarFillHex,
                SecondaryColorHex: bar.IsTarget ? colors.AccentHex : colors.BarBorderHex,
                Opacity: bar.IsComplete ? 1 : 0.6,
                Thickness: bar.IsTarget ? 1 : 1,
                Text: bar.ShowLabel ? (bar.IsComplete ? bar.Label : bar.Label + "（未完成）") : null));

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
