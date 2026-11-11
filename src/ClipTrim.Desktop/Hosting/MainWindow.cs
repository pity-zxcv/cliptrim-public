using ClipTrim.Desktop.Interop;
using ClipTrim.Core.Abstractions;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Windows.Graphics;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// トップレベル Win32 ウィンドウ。XAML Island と動画 HWND を並べるだけの薄いホスト（technical-spec §2）。
/// レイアウト・DPI・フォーカス・ライフサイクルを仲介する。
/// </summary>
internal sealed class MainWindow : NativeWindow, IPreviewSurfaceHost, IWindowChromeHost
{
    private const int DefaultWidthDip = 1280;
    private const int DefaultHeightDip = 820;
    private const int MinWidthDip = 960;
    private const int MinHeightDip = 640;

    private IslandHost? _island;
    private VideoHostWindow? _videoHost;
    private PreviewOverlayWindow? _overlay;
    private FrameworkElement? _content;
    private bool _videoVisible = true;
    private AppWindow? _appWindow;
    private bool _wasMaximized;

    public MainWindow()
        : base("ClipTrim.MainWindow")
    {
    }

    public IntPtr VideoHostHandle => _videoHost?.Handle ?? IntPtr.Zero;

    public void Create(FrameworkElement content, IPreviewSurfaceHost? previewSurface = null)
    {
        _content = content;

        var dpi = (int)NativeMethods.GetDpiForSystem();
        if (dpi <= 0) dpi = 96;
        var width = DefaultWidthDip * dpi / 96;
        var height = DefaultHeightDip * dpi / 96;

        // 画面の作業領域に収める（ui-spec §2）。小さい画面でもはみ出さない。
        var monitor = NativeMethods.MonitorFromWindow(IntPtr.Zero, NativeMethods.MONITOR_DEFAULTTONEAREST);
        if (monitor != IntPtr.Zero)
        {
            var info = new NativeMethods.MONITORINFO { cbSize = System.Runtime.InteropServices.Marshal.SizeOf<NativeMethods.MONITORINFO>() };
            if (NativeMethods.GetMonitorInfo(monitor, ref info))
            {
                var workWidth = info.rcWork.Width;
                var workHeight = info.rcWork.Height;
                width = Math.Min(width, workWidth - 40);
                height = Math.Min(height, workHeight - 40);
            }
        }

        CreateWindow(
            NativeMethods.WS_OVERLAPPEDWINDOW | NativeMethods.WS_CLIPCHILDREN,
            NativeMethods.CW_USEDEFAULT,
            NativeMethods.CW_USEDEFAULT,
            width,
            height,
            IntPtr.Zero,
            "ClipTrim");
    }

    protected override void OnCreated()
    {
        ApplyTitleBarTheme();
        ConfigureModernTitleBar();

        // 診断用: 起動直後に映像 HWND を仮の矩形へ置く（MainView からの通知が来たら上書きされる）。

        NativeMethods.GetClientRect(Handle, out var client);

        _island = new IslandHost();
        _island.Create(Handle, Math.Max(client.Width, 1), Math.Max(client.Height, 1));
        if (_content is not null) _island.SetContent(_content);

        _videoHost = new VideoHostWindow();
        _videoHost.Create(Handle, 0, 0, 16, 16);

        _overlay = new PreviewOverlayWindow();
        _overlay.Create(Handle, 0, 0, 16, 16);
        _overlay.PointerPressed = OnPreviewPointerPressed;
        _overlay.PointerWheel = OnPreviewPointerWheel;
        ApplyPreviewZOrder();

        Interop.Log.Write($"hwnd main=0x{Handle.ToInt64():X} island=0x{_island.Handle.ToInt64():X} video=0x{_videoHost.Handle.ToInt64():X} overlay=0x{_overlay.Handle.ToInt64():X} dpi={(int)NativeMethods.GetDpiForWindow(Handle)}");
    }

    public void LayoutClientArea()
    {
        if (!IsHandleCreated || _island is null) return;
        NativeMethods.GetClientRect(Handle, out var client);
        _island.Resize(client.Width, client.Height);
        if (!_hasPreviewRect)
        {
            // MainView からプレビュー矩形が来るまでの仮配置（診断用）。
            var margin = (int)(12 * GetScale());
            SetPreviewRect(client.Left + margin, client.Top + margin, Math.Max(client.Width - margin * 2, 1), Math.Max(client.Height - margin * 2, 1));
        }
    }

    private bool _hasPreviewRect;

    private double GetScale()
    {
        var dpi = (int)NativeMethods.GetDpiForWindow(Handle);
        return dpi <= 0 ? 1.0 : dpi / 96.0;
    }

    /// <summary>UI から通知された映像矩形（XAML Island クライアント座標の物理ピクセル）へ動画 HWND を移す。</summary>
    public void SetPreviewRect(int x, int y, int width, int height)
    {
        _hasPreviewRect = true;
        if (_videoHost is null || _overlay is null) return;
        _videoHost.Move(x, y, width, height);
        _overlay.Move(x, y, width, height);
        _videoHost.SetVisible(_videoVisible);
        _overlay.SetVisible(_videoVisible && width > 0 && height > 0);
    }

    public void SetPreviewVisible(bool visible)
    {
        _videoVisible = visible;
        _videoHost?.SetVisible(visible);
        _overlay?.SetVisible(visible);
    }

    /// <summary>
    /// Win32 の子ウィンドウは新規作成時に背面へ置かれる。XAML、映像、透明入力層の重なりを
    /// 明示し、映像が XAML の不透明背景に隠れないようにする。
    /// </summary>
    private void ApplyPreviewZOrder()
    {
        if (_island is null || _videoHost is null || _overlay is null) return;
        var flags = NativeMethods.SWP_NOMOVE | NativeMethods.SWP_NOSIZE | NativeMethods.SWP_NOACTIVATE;
        NativeMethods.SetWindowPos(_videoHost.Handle, NativeMethods.HWND_TOP, 0, 0, 0, 0, flags);
        NativeMethods.SetWindowPos(_overlay.Handle, NativeMethods.HWND_TOP, 0, 0, 0, 0, flags);
        NativeMethods.SetWindowPos(_island.Handle, NativeMethods.HWND_BOTTOM, 0, 0, 0, 0, flags);
        Interop.Log.Write("preview z-order: island < video < overlay");
    }

    /// <summary>ウィンドウタイトルを更新する（ファイル名を出して、どの録画を編集中か分かるようにする）。</summary>
    public void SetTitle(string title)
    {
        if (IsHandleCreated) NativeMethods.SetWindowText(Handle, string.IsNullOrWhiteSpace(title) ? "ClipTrim" : title);
    }

    // ---- 自前キャプション（ネイティブのタイトルバーを持たない） ----

    public bool IsMaximized => IsHandleCreated && NativeMethods.IsZoomed(Handle);

    public event EventHandler<WindowChromeState>? StateChanged;

    /// <summary>ヘッダのドラッグでウィンドウを動かす。システムの移動ループに入るため、画面端のスナップも効く。</summary>
    public void BeginDragMove()
    {
        if (!IsHandleCreated) return;
        NativeMethods.ReleaseCapture();
        NativeMethods.SendMessage(Handle, NativeMethods.WM_NCLBUTTONDOWN, NativeMethods.HTCAPTION, IntPtr.Zero);
    }

    public void Minimize()
    {
        if (IsHandleCreated) NativeMethods.ShowWindow(Handle, NativeMethods.SW_MINIMIZE);
    }

    public void ToggleMaximize()
    {
        if (!IsHandleCreated) return;
        NativeMethods.ShowWindow(Handle, IsMaximized ? NativeMethods.SW_RESTORE : NativeMethods.SW_MAXIMIZE);
    }

    public void Close()
    {
        if (IsHandleCreated) NativeMethods.SendMessage(Handle, NativeMethods.WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
    }

    private void RaiseChromeStateIfChanged()
    {
        var maximized = IsMaximized;
        if (maximized == _wasMaximized) return;
        _wasMaximized = maximized;
        StateChanged?.Invoke(this, new WindowChromeState(maximized));
    }

    public void FocusXaml()
    {
        _island?.FocusContent();
    }

    private void OnPreviewPointerPressed()
    {
        FocusXaml();
        if (_content is IPreviewInputTarget input)
        {
            input.NotifyPreviewPointerPressed();
        }
    }

    private void OnPreviewPointerWheel(int delta, bool control)
    {
        FocusXaml();
        if (_content is IPreviewInputTarget input)
        {
            input.NotifyPreviewPointerWheel(delta, control);
        }
    }

    /// <summary>
    /// タイトルバーをシステムのテーマ（ライト/ダーク）へ合わせる。Mica の見た目と揃えるための最小限の調整で、
    /// ネイティブのタイトルバー自体は差し替えない（ui-spec §2）。
    /// </summary>
    private void ApplyTitleBarTheme()
    {
        if (!IsHandleCreated) return;
        try
        {
            var dark = IsSystemDarkTheme();
            var value = dark ? 1 : 0;
            NativeMethods.DwmSetWindowAttribute(Handle, NativeMethods.DWMWA_USE_IMMERSIVE_DARK_MODE, ref value, sizeof(int));
        }
        catch (Exception ex)
        {
            Log.Write("title bar theme failed: " + ex.Message);
        }
    }

    /// <summary>
    /// クラシックなタイトルバーをやめて、中身と一体化したモダンなキャプションへ切り替える。
    /// Win32 ホストでも AppWindowTitleBar が使える環境では、クライアント領域をキャプションまで広げる。
    /// </summary>
    private void ConfigureModernTitleBar()
    {
        try
        {
            var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(Handle);
            _appWindow = AppWindow.GetFromWindowId(windowId);
            var supported = AppWindowTitleBar.IsCustomizationSupported();
            Log.Write($"titlebar: customizationSupported={supported}");

            if (!supported)
            {
                Log.Write("titlebar: カスタムタイトルバー非対応のため従来のキャプションを使います");
                return;
            }

            var titleBar = _appWindow.TitleBar;
            titleBar.ExtendsContentIntoTitleBar = true;
            titleBar.ButtonBackgroundColor = Colors.Transparent;
            titleBar.ButtonInactiveBackgroundColor = Colors.Transparent;
            titleBar.ButtonHoverBackgroundColor = ColorHelper.FromArgb(0x24, 0xFF, 0xFF, 0xFF);
            titleBar.ButtonPressedBackgroundColor = ColorHelper.FromArgb(0x3A, 0xFF, 0xFF, 0xFF);
            titleBar.ButtonForegroundColor = null;
            titleBar.ButtonInactiveForegroundColor = null;

            // キャプション帯の高さを詰める（対応 SDK のみ）。
            try
            {
                titleBar.PreferredHeightOption = Microsoft.UI.Windowing.TitleBarHeightOption.Collapsed;
                Log.Write("titlebar: PreferredHeightOption=Collapsed");
            }
            catch (Exception ex)
            {
                Log.Write("titlebar: PreferredHeightOption 未対応: " + ex.Message);
            }

            // キャプション帯を DWM の Mica で描かせる（未設定だと黒い帯が残る）。
            var backdropType = 2; // DWMSBT_MAINWINDOW
            var hr = Interop.NativeMethods.DwmSetWindowAttribute(Handle, 38 /* DWMWA_SYSTEMBACKDROP_TYPE */, ref backdropType, sizeof(int));
            Log.Write($"titlebar: systemBackdropType=MAINWINDOW hr={hr}");

            // 角丸（Windows 11）。枠の丸みを中身の角丸と揃える。
            var corner = 2; // DWMWCP_ROUND
            Interop.NativeMethods.DwmSetWindowAttribute(Handle, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, ref corner, sizeof(int));

            Log.Write("titlebar: ExtendsContentIntoTitleBar=true");

            LayoutClientArea();
        }
        catch (Exception ex)
        {
            Log.Write("titlebar: 設定に失敗しました: " + ex.Message);
        }
    }

    private static bool IsSystemDarkTheme()
    {
        try
        {
            using var key = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(
                @"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
            return key?.GetValue("AppsUseLightTheme") is int value && value == 0;
        }
        catch (Exception)
        {
            return true;
        }
    }

    protected override IntPtr OnMessage(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case NativeMethods.WM_SETTINGCHANGE:
                // ライト/ダーク切り替えに追従する。
                ApplyTitleBarTheme();
                return IntPtr.Zero;
            case NativeMethods.WM_SIZE:
                LayoutClientArea();
                RaiseChromeStateIfChanged();
                return IntPtr.Zero;
            case NativeMethods.WM_DPICHANGED:
            {
                // 推奨矩形（物理ピクセル）へ合わせてから、レイアウトと映像 HWND を更新する。
                var suggested = System.Runtime.InteropServices.Marshal.PtrToStructure<NativeMethods.RECT>(lParam);
                NativeMethods.SetWindowPos(
                    hWnd,
                    IntPtr.Zero,
                    suggested.Left,
                    suggested.Top,
                    suggested.Width,
                    suggested.Height,
                    NativeMethods.SWP_NOZORDER | NativeMethods.SWP_NOACTIVATE);
                LayoutClientArea();
                return IntPtr.Zero;
            }
            case 0x0024: // WM_GETMINMAXINFO
            {
                var info = System.Runtime.InteropServices.Marshal.PtrToStructure<NativeMethods.MINMAXINFO>(lParam);
                var dpi = (int)NativeMethods.GetDpiForWindow(hWnd);
                if (dpi <= 0) dpi = 96;
                info.ptMinTrackSize.X = MinWidthDip * dpi / 96;
                info.ptMinTrackSize.Y = MinHeightDip * dpi / 96;
                System.Runtime.InteropServices.Marshal.StructureToPtr(info, lParam, false);
                return IntPtr.Zero;
            }
            case NativeMethods.WM_SETFOCUS:
                _island?.FocusContent();
                return IntPtr.Zero;
            case NativeMethods.WM_CLOSE:
                DisposeHosts();
                NativeMethods.DestroyWindow(hWnd);
                return IntPtr.Zero;
            case NativeMethods.WM_DESTROY:
                NativeMethods.PostQuitMessage(0);
                return IntPtr.Zero;
            default:
                return NativeMethods.DefWindowProc(hWnd, msg, wParam, lParam);
        }
    }

    public void DisposeHosts()
    {
        _overlay?.Dispose();
        _overlay = null;
        _videoHost?.Dispose();
        _videoHost = null;
        _island?.DisposeIsland();
        _island?.Dispose();
        _island = null;
    }
}
