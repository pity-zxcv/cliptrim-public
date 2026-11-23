using ClipTrim.Storage;

namespace ClipTrim.Desktop.Interop;

/// <summary>
/// 起動・終了と実行時情報の最小ログ。%LOCALAPPDATA%\ClipTrim\logs\desktop.log へ追記し、
/// technical-spec §10 の上限（logs 合計 20 MiB）でローテーションする。
/// <para>
/// 書き込みは <see cref="AsyncLogWriter"/> がバックグラウンド 1 本で行う（<see cref="RotatingLogWriter"/>）。
/// 呼び出し側はキューへ積むだけでディスクを待たない。プロセス内の複数スレッドと、
/// 同じ保存領域を使う他プロセスからの書き込みに耐える。ログの失敗はアプリの動作に影響させない。
/// </para>
/// </summary>
internal static class Log
{
    private static readonly AsyncLogWriter Writer = CreateWriter();

    private static AsyncLogWriter CreateWriter()
    {
        try
        {
            var directory = ClipTrimPaths.Default.LogsDirectory;
            Directory.CreateDirectory(directory);
            return new AsyncLogWriter(new RotatingLogWriter(directory));
        }
        catch (Exception)
        {
            // 保存領域が使えない環境では一時ディレクトリへ。ログのために起動を止めない。
            var fallback = Path.Combine(Path.GetTempPath(), "cliptrim-logs");
            try
            {
                Directory.CreateDirectory(fallback);
            }
            catch (Exception)
            {
                // 書けなければ Write 側で握りつぶされる。
            }

            return new AsyncLogWriter(new RotatingLogWriter(fallback));
        }
    }

    /// <summary>現在のログファイルのパス（バグ報告に添付するファイル）。</summary>
    public static string LogPath => Writer.CurrentFilePath;

    /// <summary>logs 合計の現在のサイズ。</summary>
    public static long TotalBytes => Writer.GetTotalBytes();

    /// <summary>直近の書き込み失敗の説明（成功していれば null）。</summary>
    public static string? LastError => Writer.LastError;

    public static void Write(string message) => Writer.Write(message);

    public static void WriteException(string message, Exception ex) =>
        Write($"{message}: {ex.GetType().Name}: {ex.Message}{Environment.NewLine}{ex.StackTrace}");

    /// <summary>
    /// まだファイルへ出ていない行を吐き切る（終了時と fatal の記録後に呼ぶ）。
    /// 時間内に流し切れたら true。失敗しても例外は投げない。
    /// </summary>
    public static bool Flush() => Writer.Flush(TimeSpan.FromSeconds(5));

    /// <summary>書き込み受付を止め、残りを吐き切ってワーカーを終了する。</summary>
    public static void Shutdown()
    {
        Flush();
        Writer.Dispose();
    }

    /// <summary>
    /// 合計が上限を超えている分を古いログから削除する。起動時に呼ぶ（書き込み時にも自動で確認する）。
    /// 削除した件数を返す。
    /// </summary>
    public static int TrimToLimit() => Writer.EnsureWithinLimits();
}
