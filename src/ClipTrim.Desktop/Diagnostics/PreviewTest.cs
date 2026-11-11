using ClipTrim.Desktop.Hosting;
using ClipTrim.Desktop.Interop;
using ClipTrim.WinUI.Input;

namespace ClipTrim.Desktop.Diagnostics;

/// <summary>空画面でレイアウトした後に開く、通常のファイル選択と同じ表示遷移を検証する。</summary>
internal static class PreviewTest
{
    public static async Task RunAsync(AppHost host, MainWindow window, string path)
    {
        await Task.Delay(500);
        Require(!NativeMethods.IsWindowVisible(window.VideoHostHandle), "empty preview hidden");
        await host.OpenAsync(path);
        await Task.Delay(500);
        var vm = host.View!.ViewModel;
        Require(vm.CanPlay, "playback ready");
        Require(NativeMethods.IsWindowVisible(window.VideoHostHandle), "video HWND visible after open");
        Require(NativeMethods.GetClientRect(window.VideoHostHandle, out var bounds)
            && bounds.Width > 16 && bounds.Height > 16, "preview bounds applied");
        RequirePreviewZOrder(window.Handle);

        var playback = host.Services.Playback;
        var diagnostics = await playback.GetDiagnosticsAsync();
        Require(diagnostics.HwdecCurrent == "d3d11va", "D3D11VA decoding active");
        Require(diagnostics.VideoOutput == "gpu", "GPU video output active");
        var before = vm.PlayheadPts;
        await vm.ExecuteCommandAsync(UiCommand.TogglePlay);
        await Task.Delay(1200);
        await playback.PauseAsync();
        await Task.Delay(100);
        Require(vm.PlayheadPts > before, "playback position advancing");
        Require(NativeMethods.IsWindowVisible(window.VideoHostHandle), "preview remains visible during playback");
        Log.Write($"[preview-test] PASS bounds={bounds.Width}x{bounds.Height} hwdec={diagnostics.HwdecCurrent} vo={diagnostics.VideoOutput} pts={before}->{vm.PlayheadPts}");
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException("preview-test: " + message);
        Log.Write("[preview-test] " + message);
    }

    private static void RequirePreviewZOrder(IntPtr parent)
    {
        var classes = new List<string>();
        for (var child = NativeMethods.GetTopWindow(parent); child != IntPtr.Zero; child = NativeMethods.GetWindow(child, NativeMethods.GW_HWNDNEXT))
        {
            var name = new System.Text.StringBuilder(128);
            NativeMethods.GetClassName(child, name, name.Capacity);
            var value = name.ToString();
            if (value.StartsWith("ClipTrim.", StringComparison.Ordinal)) classes.Add(value);
        }

        var overlay = classes.IndexOf("ClipTrim.PreviewOverlay");
        var video = classes.IndexOf("ClipTrim.VideoHost");
        var island = classes.IndexOf("ClipTrim.XamlHost");
        Require(overlay >= 0 && video > overlay && island > video,
            "preview z-order is overlay > video > xaml: " + string.Join(" > ", classes));
    }
}
