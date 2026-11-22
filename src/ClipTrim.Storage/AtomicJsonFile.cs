using System.Collections.Concurrent;
using System.Text;
using System.Text.Json;

namespace ClipTrim.Storage;

/// <summary>
/// JSON の一時ファイル→flush→置換による更新（technical-spec §10）。
/// 置換は既定で上書きし、64bit 整数は呼び出し側の DTO で文字列として保存する。
/// </summary>
/// <remarks>
/// <para>
/// 置換（rename）は「宛先を開いているハンドルが 1 つでもある」と失敗する
/// （Windows の rename は宛先の削除権限を要するため）。そのため同じパスに対する
/// 読み取りと書き込みはプロセス内で直列化し、別プロセスと競合した場合は少し待って retry する。
/// </para>
/// <para>
/// 読み取りと書き込みの直列化しないと、receipt を読みながら裏で更新した直後に
/// 置換が失敗し、記録（receipt）が失われる。記録を失うと元動画の削除ができなくなる。
/// </para>
/// </remarks>
internal static class AtomicJsonFile
{
    private static readonly JsonSerializerOptions Options = new()
    {
        WriteIndented = true,
        DefaultIgnoreCondition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull,
    };

    /// <summary>パスごとのロック。読み取りと置換を直列化する。</summary>
    private static readonly ConcurrentDictionary<string, object> Gates = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>置換の retry 回数と待ち時間（合計 100 ミリ秒程度）。</summary>
    private const int MoveRetryAttempts = 5;

    public static T? Read<T>(string path)
        where T : class
    {
        if (!File.Exists(path)) return null;
        lock (GateFor(path))
        {
            if (!File.Exists(path)) return null;
            // delete 共有を許す。置換（rename）は宛先を開いていると失敗するため、
            // 読み取りが置換を妨げない共有モードで開く。
            using var stream = new FileStream(
                path,
                FileMode.Open,
                FileAccess.Read,
                FileShare.ReadWrite | FileShare.Delete,
                bufferSize: 4096,
                FileOptions.SequentialScan);
            using var reader = new StreamReader(stream, Encoding.UTF8);
            var text = reader.ReadToEnd();
            if (string.IsNullOrWhiteSpace(text)) return null;
            return JsonSerializer.Deserialize<T>(text, Options);
        }
    }

    /// <summary>
    /// シリアライズ設定を指定して読む。<see cref="Write{T}(string,T,JsonSerializerOptions)"/> と
    /// 対になる（設定を片方だけ変えると、書いた形式が読めなくなる）。
    /// </summary>
    public static T? Read<T>(string path, JsonSerializerOptions options)
        where T : class
    {
        ArgumentNullException.ThrowIfNull(options);
        if (!File.Exists(path)) return null;
        lock (GateFor(path))
        {
            if (!File.Exists(path)) return null;
            using var stream = new FileStream(
                path,
                FileMode.Open,
                FileAccess.Read,
                FileShare.ReadWrite | FileShare.Delete,
                bufferSize: 4096,
                FileOptions.SequentialScan);
            using var reader = new StreamReader(stream, Encoding.UTF8);
            var text = reader.ReadToEnd();
            if (string.IsNullOrWhiteSpace(text)) return null;
            return JsonSerializer.Deserialize<T>(text, options);
        }
    }

    /// <summary>
    /// 一時ファイルの書き込みストリームを作る差し込み口。null（既定）なら実ファイルシステムを使う。
    /// 書き込み途中の障害（容量不足・接続断）を擬似的に起こす試験のための最小限の注入点で、
    /// 本番の呼び出しは必ず <see cref="FileStream"/> 経路になる。
    /// </summary>
    internal static Func<string, Stream>? TempFileStreamFactory { get; set; }

    internal static Stream OpenTempFileForWrite(string tempPath) =>
        TempFileStreamFactory?.Invoke(tempPath)
        ?? new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None);

    /// <summary>書き込みをディスクまで押し出す。注入されたストリームでも同じ保証を試す。</summary>
    internal static void FlushToDisk(Stream stream)
    {
        if (stream is FileStream fileStream)
        {
            fileStream.Flush(flushToDisk: true);
        }
        else
        {
            stream.Flush();
        }
    }

    public static void Write<T>(string path, T value) => Write(path, value, Options);

    /// <summary>
    /// シリアライズ設定を指定して書く。既定の設定（インデント・null 省略）を変えたくない
    /// 呼び出し（設定 JSON は既存のキー名・表記を保つ必要がある）のために分けている。
    /// 一時ファイル → flush → 置換の手順は同じ。
    /// </summary>
    public static void Write<T>(string path, T value, JsonSerializerOptions options)
    {
        ArgumentNullException.ThrowIfNull(options);
        var directory = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(directory)) Directory.CreateDirectory(directory);

        var tempPath = path + ".tmp-" + Guid.NewGuid().ToString("N");
        try
        {
            var json = JsonSerializer.Serialize(value, options);
            using (var stream = OpenTempFileForWrite(tempPath))
            {
                var bytes = Encoding.UTF8.GetBytes(json);
                stream.Write(bytes, 0, bytes.Length);
                FlushToDisk(stream);
            }

            lock (GateFor(path))
            {
                MoveWithRetry(tempPath, path);
            }
        }
        finally
        {
            if (File.Exists(tempPath))
            {
                try
                {
                    File.Delete(tempPath);
                }
                catch (IOException)
                {
                    // 一時ファイルは次回の整理に任せる。
                }
            }
        }
    }

    public static string Serialize<T>(T value) => JsonSerializer.Serialize(value, Options);

    private static object GateFor(string path) => Gates.GetOrAdd(path, static _ => new object());

    /// <summary>
    /// 置換する。既に宛先がある場合は <see cref="File.Replace"/> を使う。
    /// <c>File.Move(overwrite: true)</c> と違って、delete 共有を許す読み取りに邪魔されない。
    /// </summary>
    private static void MoveWithRetry(string source, string destination)
    {
        for (var attempt = 1; ; attempt++)
        {
            try
            {
                if (File.Exists(destination))
                {
                    // 原子置換。メタデータの差異で失敗しないよう無視する。
                    File.Replace(source, destination, null, ignoreMetadataErrors: true);
                }
                else
                {
                    File.Move(source, destination);
                }

                return;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException && attempt < MoveRetryAttempts)
            {
                // 別プロセス（または AV）が宛先を開いている。共有違反は一時的なことがあるので
                // 少し待って試す。取れなければ呼び出し側へエラーを返す（握り潰さない）。
                Thread.Sleep(10 * attempt);
            }
        }
    }
}
