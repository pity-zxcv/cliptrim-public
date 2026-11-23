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
            ChildProcessJob.Install();
            var controller = DispatcherQueueController.CreateOnCurrentThread();

            // WinUI の非同期継続を UI スレッドへ戻す（Island ホストでは既定で設定されない）。
            var dispatcherQueue = DispatcherQueue.GetForCurrentThread();
            SynchronizationContext.SetSynchronizationContext(new DispatcherQueueSynchronizationContext(dispatcherQueue));
            Log.Write("dispatcher ok");

            AppDomain.CurrentDomain.UnhandledException += (_, e) =>
                Log.WriteException("AppDomain unhandled", e.ExceptionObject as Exception ?? new Exception("unknown"));
            TaskScheduler.UnobservedTaskException += (_, e) =>
            {
                Log.WriteException("unobserved task", e.Exception);
                e.SetObserved();
            };

            var xamlApp = new XamlHostApp();
            xamlApp.UnhandledException += (_, e) =>
            {
                // 画面側の例外でプロセスを落とさず、原因をログに残す（編集状態を失わない）。
                Log.WriteException("xaml unhandled", e.Exception);
                e.Handled = true;
            };
            Log.Write("xaml app ok");

            // WinUI クラスライブラリの XAML 型を解決するためのメタデータプロバイダ（technical-spec §2）。
            xamlApp.AddProvider(new ClipTrim.WinUI.ClipTrim_WinUI_XamlTypeInfo.XamlMetaDataProvider());
            Log.Write("winui metadata provider registered");

            var selfTestPath = GetArgument(args, "--selftest");
            var previewTestPath = GetArgument(args, "--preview-test");
            var diagnosticExitCode = 0;
            var folderTest = args.Any(a => string.Equals(a, "--pick-folder-test", StringComparison.OrdinalIgnoreCase));
            var openPath = GetArgument(args, "--open") ?? GetPositionalPath(args);
            var autoTest = args.Any(a => string.Equals(a, "--autotest", StringComparison.OrdinalIgnoreCase));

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

            if (previewTestPath is not null)
            {
                dispatcherQueue.TryEnqueue(async () =>
                {
                    try
                    {
                        await Diagnostics.PreviewTest.RunAsync(appHost, window, previewTestPath);
                    }
                    catch (Exception ex)
                    {
                        Log.WriteException("[preview-test] FAIL", ex);
                        diagnosticExitCode = 1;
                    }
                    finally
                    {
                        window.Close();
                    }
                });
            }

            if (folderTest)
            {
                dispatcherQueue.TryEnqueue(async () =>
                {
                    try
                    {
                        Log.Write("pick-folder-test: opening folder picker");
                        var dialogs = appHost.FileDialogs;
                        if (dialogs is null)
                        {
                            Log.Write("pick-folder-test: dialog service is null");
                        }
                        else
                        {
                            var folder = await dialogs.PickOutputFolderAsync(null, CancellationToken.None);
                            Log.Write("pick-folder-test: result=" + (folder ?? "<null>"));
                        }
                    }
                    catch (Exception ex)
                    {
                        Log.WriteException("pick-folder-test failed", ex);
                    }
                    finally
                    {
                        NativeMethods.PostQuitMessage(0);
                    }
                });
            }

            if (!string.IsNullOrWhiteSpace(openPath))
            {
                dispatcherQueue.TryEnqueue(async () =>
                {
                    try
                    {
                        await appHost.OpenAsync(openPath!);
                    }
                    catch (Exception ex)
                    {
                        Log.WriteException("open failed", ex);
                    }
                });
            }

            if (autoTest && appHost.View is not null && !string.IsNullOrWhiteSpace(openPath))
            {
                dispatcherQueue.TryEnqueue(async () =>
                {
                    try
                    {
                        var view = appHost.View!;
                        diagnosticExitCode = await Diagnostics.AutomationDriver.RunAsync(
                            view.ViewModel,
                            message => Log.Write("[auto] " + message),
                            CancellationToken.None);
                    }
                    catch (Exception ex)
                    {
                        Log.WriteException("autotest failed", ex);
                        diagnosticExitCode = 1;
                    }
                    finally
                    {
                        Log.Write("[auto] exit=" + diagnosticExitCode);
                        NativeMethods.PostQuitMessage(0);
                    }
                });
            }
            else if (selfTestPath is not null)
            {
                dispatcherQueue.TryEnqueue(async () =>
                {
                    try
                    {
                        var writer = TextWriter.Synchronized(Console.Out);
                        diagnosticExitCode = await Diagnostics.SelfTest.RunAsync(selfTestPath, window.VideoHostHandle, writer, CancellationToken.None);
                    }
                    catch (Exception ex)
                    {
                        Log.WriteException("selftest failed", ex);
                        diagnosticExitCode = 1;
                    }
                    finally
                    {
                        NativeMethods.PostQuitMessage(0);
                    }
                });
            }

            RunMessageLoop();
            Log.Write("message loop end");

            appHost.ShutdownAsync().GetAwaiter().GetResult();
            window.DisposeHosts();
            window.Dispose();
            controller.ShutdownQueue();
            Log.Write("shutdown ok");
            return diagnosticExitCode;
        }
        catch (Exception ex)
        {
            Log.WriteException("fatal", ex);
            return 1;
        }
        finally
        {
            // 非同期ログの残りを必ず吐き切ってからプロセスを終える（正常・fatal 共通）。
            Log.Shutdown();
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

    /// <summary>
    /// エクスプローラーの「送る」・ドラッグ起動で渡される位置引数（-- で始まらない既存ファイル 1 つ）を拾う。
    /// オプションの値や、位置引数が複数ある場合は開かない（曖昧さを残さない）。
    /// </summary>
    private static string? GetPositionalPath(string[] args)
    {
        string? found = null;
        for (var i = 0; i < args.Length; i++)
        {
            var arg = args[i];
            if (IsValueOption(arg))
            {
                i++; // --name の直後はその値なので位置引数にしない
                continue;
            }

            if (arg.StartsWith("--", StringComparison.Ordinal)) continue;
            if (!File.Exists(arg)) continue;
            if (found is not null) return null;
            found = arg;
        }

        return found;

        static bool IsValueOption(string arg) =>
            string.Equals(arg, "--open", StringComparison.OrdinalIgnoreCase)
            || string.Equals(arg, "--selftest", StringComparison.OrdinalIgnoreCase)
            || string.Equals(arg, "--preview-test", StringComparison.OrdinalIgnoreCase);
    }

    private static string? GetArgument(string[] args, string name)
    {
        for (var i = 0; i < args.Length; i++)
        {
            if (string.Equals(args[i], name, StringComparison.OrdinalIgnoreCase))
            {
                return i + 1 < args.Length ? args[i + 1] : string.Empty;
            }

            var prefix = name + "=";
            if (args[i].StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            {
                return args[i][prefix.Length..];
            }
        }

        return null;
    }
}
