using Microsoft.UI.Xaml;

namespace ClipTrim.WinUI.Themes;

/// <summary>
/// ClipTrim の表示トークン（Themes/ClipTrimTheme.xaml）をアプリ全体へ 1 回だけ登録する。
/// <para>
/// トークンは UserControl ごとの Resources ではなく、アプリの Resources に置く。
/// ClipCard のように単独で InitializeComponent するコントロールは、親の Resources ではなく
/// アプリの Resources を見るため、ここへ 1 度マージしておけば全ての画面で解決できる。
/// </para>
/// </summary>
public sealed partial class ClipTrimTheme : ResourceDictionary
{
    private static ClipTrimTheme? _registered;

    public ClipTrimTheme()
    {
        InitializeComponent();
    }

    /// <summary>アプリの Resources に未登録なら登録する。二重登録しない。</summary>
    public static void EnsureRegistered(Application application)
    {
        ArgumentNullException.ThrowIfNull(application);

        var resources = application.Resources;
        if (_registered is not null && resources.MergedDictionaries.Contains(_registered)) return;

        foreach (var dictionary in resources.MergedDictionaries)
        {
            if (dictionary is ClipTrimTheme existing)
            {
                _registered = existing;
                return;
            }
        }

        var theme = new ClipTrimTheme();
        resources.MergedDictionaries.Add(theme);
        _registered = theme;
    }
}
