using System.Diagnostics;
using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;

namespace ClipTrim.Desktop.Services;

/// <summary>OS のシェル操作。保存先や出力をエクスプローラーで開く。</summary>
internal sealed class ExplorerShellService : IShellService
{
    public void OpenInExplorer(string path)
    {
        if (string.IsNullOrWhiteSpace(path)) return;
        try
        {
            string? target = path;
            if (File.Exists(path)) target = Path.GetDirectoryName(path);
            if (target is null || !Directory.Exists(target))
            {
                Log.Write("explorer: フォルダーが見つかりません: " + path);
                return;
            }

            var startInfo = new ProcessStartInfo
            {
                FileName = "explorer.exe",
                UseShellExecute = true,
            };
            startInfo.ArgumentList.Add(target);
            Process.Start(startInfo);
            Log.Write("explorer: " + target);
        }
        catch (Exception ex)
        {
            Log.WriteException("explorer: 開けませんでした", ex);
        }
    }
}
