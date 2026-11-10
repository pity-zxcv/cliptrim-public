using ClipTrim.Desktop.Interop;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// mpv の描画先になる子ウィンドウ。<c>--wid</c> へこの HWND を渡す（technical-spec §2）。
/// アプリはこの中に何も描かない（描画は mpv が行う）。
/// </summary>
internal sealed class VideoHostWindow : NativeWindow
{
    public VideoHostWindow()
        : base("ClipTrim.VideoHost")
    {
    }

    public void Create(IntPtr parent, int x, int y, int width, int height)
    {
        CreateWindow(
            NativeMethods.WS_CHILD | NativeMethods.WS_VISIBLE | NativeMethods.WS_CLIPSIBLINGS,
            x,
            y,
            Math.Max(width, 1),
            Math.Max(height, 1),
            parent,
            string.Empty);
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
        NativeMethods.ShowWindow(Handle, visible ? NativeMethods.SW_SHOW : 0 /* SW_HIDE */);
    }
}
