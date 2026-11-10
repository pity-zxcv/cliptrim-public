using ClipTrim.Desktop.Interop;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// 動画領域の上に重ねる透明な入力受け皿。クリックやホイールをアプリへ渡し、
/// キーボードフォーカスを XAML 側へ戻す（technical-spec §2 の入力検証項目）。
/// 描画はしない（アルファ 1/255 の層）。
/// </summary>
internal sealed class PreviewOverlayWindow : NativeWindow
{
    public const int WS_EX_LAYERED = 0x00080000;
    private const uint LWA_ALPHA = 0x00000002;

    public PreviewOverlayWindow()
        : base("ClipTrim.PreviewOverlay")
    {
    }

    public Action? PointerPressed { get; set; }

    public Action<int, bool>? PointerWheel { get; set; }

    public void Create(IntPtr parent, int x, int y, int width, int height)
    {
        CreateWindow(
            NativeMethods.WS_CHILD | NativeMethods.WS_VISIBLE | NativeMethods.WS_CLIPSIBLINGS,
            x,
            y,
            Math.Max(width, 1),
            Math.Max(height, 1),
            parent,
            string.Empty,
            WS_EX_LAYERED);
        SetLayeredWindowAttributes(Handle, 0, 1, LWA_ALPHA);
    }

    public void Move(int x, int y, int width, int height)
    {
        if (!IsHandleCreated) return;
        NativeMethods.SetWindowPos(
            Handle,
            IntPtr.Zero,
            x,
            y,
            Math.Max(width, 1),
            Math.Max(height, 1),
            NativeMethods.SWP_NOZORDER | NativeMethods.SWP_NOACTIVATE);
    }

    public void SetVisible(bool visible)
    {
        if (!IsHandleCreated) return;
        NativeMethods.ShowWindow(Handle, visible ? NativeMethods.SW_SHOW : 0);
    }

    protected override IntPtr OnMessage(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case NativeMethods.WM_LBUTTONDOWN:
            case NativeMethods.WM_LBUTTONUP:
                if (msg == NativeMethods.WM_LBUTTONUP)
                {
                    PointerPressed?.Invoke();
                }
                return IntPtr.Zero;
            case NativeMethods.WM_MOUSEWHEEL:
            {
                var delta = (short)((long)wParam >> 16);
                var control = (NativeMethods.GetKeyState(0x11) & 0x8000) != 0;
                PointerWheel?.Invoke(delta, control);
                return IntPtr.Zero;
            }
        }

        return NativeMethods.DefWindowProc(hWnd, msg, wParam, lParam);
    }

    [System.Runtime.InteropServices.DllImport("user32.dll")]
    private static extern bool SetLayeredWindowAttributes(IntPtr hwnd, uint crKey, byte bAlpha, uint dwFlags);
}