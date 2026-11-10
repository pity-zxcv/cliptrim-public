using ClipTrim.Desktop.Interop;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Composition.SystemBackdrops;
using Windows.Foundation;
using Windows.Graphics;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// DesktopWindowXamlSource を子ウィンドウに載せ、WinUI 3 画面をホストする（technical-spec §2）。
/// HWND ツリー: トップレベル → XamlHost(このウィンドウ) → DesktopChildSiteBridge → XAML コンテンツ。
/// </summary>
internal sealed class IslandHost : NativeWindow
{
    private DesktopWindowXamlSource? _xamlSource;
    private FrameworkElement? _content;

    public IslandHost()
        : base("ClipTrim.XamlHost")
    {
    }

    public IntPtr TakeFocusRequestedToParent { get; set; }

    public void Create(IntPtr parent, int width, int height)
    {
        CreateWindow(
            NativeMethods.WS_CHILD | NativeMethods.WS_VISIBLE | NativeMethods.WS_CLIPCHILDREN | NativeMethods.WS_CLIPSIBLINGS,
            0,
            0,
            width,
            height,
            parent,
            string.Empty);

        _xamlSource = new DesktopWindowXamlSource();
        _xamlSource.Initialize(new WindowId((ulong)Handle));
        _xamlSource.TakeFocusRequested += OnTakeFocusRequested;
        _xamlSource.SiteBridge.MoveAndResize(new RectInt32(0, 0, Math.Max(width, 1), Math.Max(height, 1)));
        if (_content is not null)
        {
            _xamlSource.Content = _content;
        }
    }

    /// <summary>Mica が使える環境か。起動ログと UI のフォールバック判断に使う。</summary>
    public static bool MicaSupported { get; private set; }

    private static void ApplyBackdrop(DesktopWindowXamlSource source)
    {
        try
        {
            MicaSupported = MicaController.IsSupported();
            if (MicaSupported)
            {
                source.SystemBackdrop = new MicaBackdrop { Kind = MicaKind.BaseAlt };
                Interop.Log.Write("backdrop: MicaBackdrop(BaseAlt) applied");
                return;
            }

            Interop.Log.Write("backdrop: Mica 未対応のため不透明なテーマ背景を使います");
            source.SystemBackdrop = null;
        }
        catch (Exception ex)
        {
            MicaSupported = false;
            Interop.Log.Write("backdrop: Mica の適用に失敗しました: " + ex.Message);
        }
    }

    public void SetContent(FrameworkElement content)
    {
        _content = content;
        if (_xamlSource is null) return;

        _xamlSource.Content = content;

        // WinUI の Window を持たないホスト（XAML Island）なので、Window.SystemBackdrop の代わりに
        // DesktopWindowXamlSource.SystemBackdrop に Mica を設定する。
        // コンテンツを設定した後に呼ぶ必要がある（先に呼ぶとネイティブ側でアクセス違反になる）。
        ApplyBackdrop(_xamlSource);
    }

    /// <summary>Mica を再適用する（テーマ変更・DPI 変更後の復帰用）。</summary>
    public void RefreshBackdrop()
    {
        if (_xamlSource is not null) ApplyBackdrop(_xamlSource);
    }

    public void Resize(int width, int height)
    {
        if (_xamlSource is null) return;
        NativeMethods.SetWindowPos(
            Handle,
            IntPtr.Zero,
            0,
            0,
            Math.Max(width, 1),
            Math.Max(height, 1),
            NativeMethods.SWP_NOZORDER | NativeMethods.SWP_NOACTIVATE);
        _xamlSource.SiteBridge.MoveAndResize(new RectInt32(0, 0, Math.Max(width, 1), Math.Max(height, 1)));
    }

    /// <summary>動画 HWND からキー入力が戻ったときなどに XAML 側へフォーカスを渡す。</summary>
    public void FocusContent(bool backwards = false)
    {
        if (_xamlSource is null || _focusEntering) return;
        _focusEntering = true;
        try
        {
            FocusContentCore(backwards);
        }
        finally
        {
            _focusEntering = false;
        }
    }

    private bool _focusEntering;

    private void FocusContentCore(bool backwards)
    {
        if (_xamlSource is null) return;
        var reason = backwards ? XamlSourceFocusNavigationReason.Last : XamlSourceFocusNavigationReason.First;
        _xamlSource.NavigateFocus(new XamlSourceFocusNavigationRequest(reason));
    }

    private void OnTakeFocusRequested(DesktopWindowXamlSource sender, DesktopWindowXamlSourceTakeFocusRequestedEventArgs args)
    {
        // Win32 側に他のネイティブ入力部品が無いため、ここで再度 NavigateFocus を呼ぶ必要はない。
        // （呼ぶと TakeFocusRequested と無限に往復する。）
    }

    public void DisposeIsland()
    {
        if (_xamlSource is not null)
        {
            _xamlSource.TakeFocusRequested -= OnTakeFocusRequested;
            _xamlSource.Content = null;
            _xamlSource.Dispose();
            _xamlSource = null;
        }
    }

    protected override IntPtr OnMessage(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam) =>
        NativeMethods.DefWindowProc(hWnd, msg, wParam, lParam);
}