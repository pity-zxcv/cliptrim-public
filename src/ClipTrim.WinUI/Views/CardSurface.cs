using Microsoft.UI.Xaml.Controls;

namespace ClipTrim.WinUI.Views;

/// <summary>
/// 画面のカード（角丸 + 1px の枠 + 軽い影）を1か所にまとめた入れ物。
/// 影は ThemeShadow に依存せず、背後に半透明の角丸を 2 層置いて表現する
/// （XAML Island でも確実に出て、毎フレーム変化する要素には影響しない）。
/// 見た目は Themes/ClipTrimTheme.xaml の既定スタイルで決める。
/// </summary>
public sealed class CardSurface : ContentControl
{
    public CardSurface()
    {
        DefaultStyleKey = typeof(CardSurface);
    }
}
