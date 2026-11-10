namespace ClipTrim.Desktop.Interop;

/// <summary>起動・終了の切り分け用の最小ログ。%LOCALAPPDATA%\ClipTrim\logs\desktop.log へ追記する。</summary>
internal static class Log
{
    private static readonly object Gate = new();
    private static readonly string FilePath = CreatePath();

    private static string CreatePath()
    {
        try
        {
            var dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ClipTrim", "logs");
            Directory.CreateDirectory(dir);
            return Path.Combine(dir, "desktop.log");
        }
        catch (Exception)
        {
            return Path.Combine(Path.GetTempPath(), "cliptrim-desktop.log");
        }
    }

    public static string LogPath => FilePath;

    public static void Write(string message)
    {
        try
        {
            lock (Gate)
            {
                File.AppendAllText(FilePath, $"{DateTime.Now:HH:mm:ss.fff} {message}{Environment.NewLine}");
            }
        }
        catch (Exception)
        {
            // ログ失敗は致命的ではない。
        }
    }

    public static void WriteException(string message, Exception ex) => Write($"{message}: {ex.GetType().Name}: {ex.Message}{Environment.NewLine}{ex.StackTrace}");
}