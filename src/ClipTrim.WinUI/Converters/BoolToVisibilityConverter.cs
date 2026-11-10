using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Data;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace ClipTrim.WinUI.Converters;

/// <summary>bool を可視性へ変える。true で表示、Invert で反転。</summary>
public sealed class BoolToVisibilityConverter : IValueConverter
{
    public bool Invert { get; set; }

    public object Convert(object value, Type targetType, object parameter, string language)
    {
        var flag = value is bool b && b;
        if (Invert) flag = !flag;
        return flag ? Visibility.Visible : Visibility.Collapsed;
    }

    public object ConvertBack(object value, Type targetType, object parameter, string language) =>
        value is Visibility visibility && visibility == Visibility.Visible;
}

/// <summary>文字列が空でないとき表示する。</summary>
public sealed class TextToVisibilityConverter : IValueConverter
{
    public bool Invert { get; set; }

    public object Convert(object value, Type targetType, object parameter, string language)
    {
        var hasText = value is string text && !string.IsNullOrWhiteSpace(text);
        if (Invert) hasText = !hasText;
        return hasText ? Visibility.Visible : Visibility.Collapsed;
    }

    public object ConvertBack(object value, Type targetType, object parameter, string language) =>
        throw new NotSupportedException();
}

/// <summary>
/// 対象クリップの強調。色だけに頼らず「対象」の文字も併記する（design §5）。
/// </summary>
public sealed class TargetToBrushConverter : IValueConverter
{
    private static readonly SolidColorBrush TargetBrush = new(Color.FromArgb(0xFF, 0x2E, 0x6F, 0xB7));
    private static readonly SolidColorBrush NormalBrush = new(Color.FromArgb(0x40, 0x80, 0x80, 0x80));

    public object Convert(object value, Type targetType, object parameter, string language) =>
        value is bool isTarget && isTarget ? TargetBrush : NormalBrush;

    public object ConvertBack(object value, Type targetType, object parameter, string language) =>
        throw new NotSupportedException();
}

/// <summary>索引前の行を薄くする。</summary>
public sealed class PendingOpacityConverter : IValueConverter
{
    public object Convert(object value, Type targetType, object parameter, string language) =>
        value is bool isPending && isPending ? 0.55 : 1.0;

    public object ConvertBack(object value, Type targetType, object parameter, string language) =>
        throw new NotSupportedException();
}
/// <summary>「#RRGGBB」の文字列をブラシにする（色の目印用）。</summary>
public sealed class HexToBrushConverter : IValueConverter
{
    public object Convert(object value, Type targetType, object parameter, string language)
    {
        if (value is string hex && hex.Length == 7 && hex[0] == '#')
        {
            try
            {
                var r = System.Convert.ToByte(hex.Substring(1, 2), 16);
                var g = System.Convert.ToByte(hex.Substring(3, 2), 16);
                var b = System.Convert.ToByte(hex.Substring(5, 2), 16);
                return new SolidColorBrush(Color.FromArgb(0xFF, r, g, b));
            }
            catch (FormatException)
            {
                // 想定外の文字列は既定色にする。
            }
        }
        return new SolidColorBrush(Color.FromArgb(0xFF, 0x40, 0x80, 0xC0));
    }

    public object ConvertBack(object value, Type targetType, object parameter, string language) =>
        throw new NotSupportedException();
}
