using ClipTrim.Desktop.Hosting;
using ClipTrim.Desktop.Interop;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace ClipTrim.Desktop;

internal static class Program
{
    [STAThread]
    private static int Main(string[] args)
    {
        Log.Write("start");
        try
        {
            // Island ホストの前提: UI スレッドに DispatcherQueue と XAML 環境を作る（technical-spec §2）。
            var controller = DispatcherQueueController.CreateOnCurrentThread();
            Log.Write("dispatcher ok");

            var xamlApp = new XamlHostApp();
            Log.Write("xaml app ok");

            var winUiAssemblyPath = Path.Combine(AppContext.BaseDirectory, "ClipTrim.WinUI.dll");
            if (File.Exists(winUiAssemblyPath))
            {
                var provider = XamlMetadataProviderLocator.TryCreateFor(winUiAssemblyPath);
                Log.Write("winui provider: " + (provider is null ? "none" : provider.GetType().FullName));
                if (provider is not null)
                {
                    xamlApp.AddProvider(provider);
                }
            }

            var appHost = new AppHost();
            var window = new MainWindow();
            var content = appHost.CreateView(window, DispatcherQueue.GetForCurrentThread());
            Log.Write("content created: " + content.GetType().FullName);
            window.Create(content, window);
            appHost.AttachVideoHost();
            Log.Write("window created");
            window.Show();
            NativeMethods.UpdateWindow(window.Handle);
            Log.Write("window shown");

            RunMessageLoop();
            Log.Write("message loop end");

            appHost.ShutdownAsync().GetAwaiter().GetResult();
            window.DisposeHosts();
            window.Dispose();
            controller.ShutdownQueue();
            Log.Write("shutdown ok");
            return 0;
        }
        catch (Exception ex)
        {
            Log.WriteException("fatal", ex);
            return 1;
        }
    }

    private static void RunMessageLoop()
    {
        while (true)
        {
            var result = NativeMethods.GetMessage(out var msg, IntPtr.Zero, 0, 0);
            if (result <= 0)
            {
                break;
            }

            if (NativeMethods.ContentPreTranslateMessage(ref msg))
            {
                continue;
            }

            NativeMethods.TranslateMessage(ref msg);
            NativeMethods.DispatchMessage(ref msg);
        }
    }
}