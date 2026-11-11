namespace ClipTrim.WinUI.Hosting;

/// <summary>物理ピクセルの矩形（左上原点）。</summary>
public readonly record struct PhysicalRect(int X, int Y, int Width, int Height)
{
    public bool IsEmpty => Width <= 0 || Height <= 0;

    public override string ToString() => $"{X},{Y} {Width}x{Height}";
}

/// <summary>
/// placeholder の DIP 矩形を物理ピクセルへ変換し、変化したときだけ通知する（technical-spec §2）。
/// 幅・高さは左端/上端と右端/下端をそれぞれ丸めてから差を取る。幅に倍率を掛けて丸める方式だと、
/// リサイズ中に幅と位置の丸めが食い違って 1 ピクセルの隙間や重なりが出るため。
/// </summary>
public sealed class PreviewRectTracker
{
    private bool _visibilityNotified;

    public PhysicalRect? Current { get; private set; }

    public bool Visible { get; private set; }

    /// <summary>DIP 矩形と拡大率から物理矩形を作る。幅か高さが 0 以下なら false。</summary>
    public static bool TryCompute(double x, double y, double width, double height, double rasterizationScale, out PhysicalRect rect)
    {
        rect = default;
        if (double.IsNaN(x) || double.IsNaN(y) || double.IsNaN(width) || double.IsNaN(height)) return false;
        if (double.IsNaN(rasterizationScale) || rasterizationScale <= 0) return false;

        var left = (int)Math.Round(x * rasterizationScale, MidpointRounding.AwayFromZero);
        var top = (int)Math.Round(y * rasterizationScale, MidpointRounding.AwayFromZero);
        var right = (int)Math.Round((x + width) * rasterizationScale, MidpointRounding.AwayFromZero);
        var bottom = (int)Math.Round((y + height) * rasterizationScale, MidpointRounding.AwayFromZero);
        if (right <= left || bottom <= top) return false;

        rect = new PhysicalRect(left, top, right - left, bottom - top);
        return true;
    }

    /// <summary>矩形が変わったときだけ true を返し、現在値を更新する。</summary>
    public bool TryUpdate(PhysicalRect rect)
    {
        if (rect.IsEmpty) return false;
        if (Current == rect) return false;
        Current = rect;
        return true;
    }

    /// <summary>表示可否が変わったときだけ true を返す。矩形は保持する。</summary>
    public bool TrySetVisible(bool visible)
    {
        if (_visibilityNotified && Visible == visible) return false;
        _visibilityNotified = true;
        Visible = visible;
        return true;
    }

    public void Reset()
    {
        Current = null;
        Visible = false;
        _visibilityNotified = false;
    }
}
