using System.Runtime.InteropServices;

namespace ClipTrim.Desktop.Interop;

/// <summary>
/// 独自クラスを登録して作る Win32 ウィンドウ。トップレベルと子ウィンドウの両方に使う。
/// </summary>
internal class NativeWindow : IDisposable
{
    private readonly NativeMethods.WndProc _wndProc;
    private readonly string _className;
    private GCHandle _selfHandle;
    private IntPtr _classNamePtr;
    private bool _disposed;

    protected NativeWindow(string className)
    {
        _className = className;
        _wndProc = WindowProc;
    }

    public IntPtr Handle { get; private set; }

    public bool IsHandleCreated => Handle != IntPtr.Zero && NativeMethods.IsWindow(Handle);

    protected virtual void OnCreated()
    {
    }

    protected virtual IntPtr OnMessage(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam) =>
        NativeMethods.DefWindowProc(hWnd, msg, wParam, lParam);

    protected void CreateWindow(int style, int x, int y, int width, int height, IntPtr parent, string title, int exStyle = 0)
    {
        var instance = NativeMethods.GetModuleHandle(null);
        var wndClass = new NativeMethods.WNDCLASSEX
        {
            cbSize = Marshal.SizeOf<NativeMethods.WNDCLASSEX>(),
            style = NativeMethods.CS_HREDRAW | NativeMethods.CS_VREDRAW,
            lpfnWndProc = Marshal.GetFunctionPointerForDelegate(_wndProc),
            hInstance = instance,
            hCursor = NativeMethods.LoadCursor(IntPtr.Zero, NativeMethods.IDC_ARROW),
            lpszClassName = Marshal.StringToHGlobalUni(_className),
        };
        _classNamePtr = wndClass.lpszClassName;
        NativeMethods.RegisterClassEx(ref wndClass);

        _selfHandle = GCHandle.Alloc(this);
        Handle = NativeMethods.CreateWindowEx(
            exStyle,
            _className,
            title,
            style,
            x,
            y,
            width,
            height,
            parent,
            IntPtr.Zero,
            instance,
            GCHandle.ToIntPtr(_selfHandle));

        if (Handle == IntPtr.Zero)
        {
            throw new InvalidOperationException($"CreateWindowEx failed for {_className}: {Marshal.GetLastWin32Error()}");
        }

        OnCreated();
    }

    private IntPtr WindowProc(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam)
    {
        // CreateWindowEx の途中（WM_NCCREATE など）でも正しい HWND で既定処理を行う。
        if (Handle == IntPtr.Zero)
        {
            Handle = hWnd;
        }

        return OnMessage(hWnd, msg, wParam, lParam);
    }

    public void Show(int cmdShow = NativeMethods.SW_SHOW) => NativeMethods.ShowWindow(Handle, cmdShow);

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        if (IsHandleCreated) NativeMethods.DestroyWindow(Handle);
        if (_selfHandle.IsAllocated) _selfHandle.Free();
        if (_classNamePtr != IntPtr.Zero) Marshal.FreeHGlobal(_classNamePtr);
    }
}