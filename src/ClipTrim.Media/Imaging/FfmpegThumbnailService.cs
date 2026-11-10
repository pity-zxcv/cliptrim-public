using System.Diagnostics;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Tools;

namespace ClipTrim.Media.Imaging;

/// <summary>サムネイル1枚分の詳細。要求した PTS と実際に復号されたフレームの PTS を併記する。</summary>
public sealed record ThumbnailDetails(
    ThumbnailResult Result,
    long ActualVideoPts,
    double ActualSeconds,
    bool FromCache,
    TimeSpan Elapsed);

/// <summary>
/// ffmpeg で1フレームだけ復号して BGRA の縮小画像を作る（<see cref="IThumbnailService"/> の実装）。
/// <para>
/// 再生用 mpv のシークで代用しない（technical-spec §3）。低優先度（BelowNormal）で実行し、
/// 結果は %LOCALAPPDATA%\ClipTrim\cache\thumb にキャッシュする。生成は同時 1 本に制限する。
/// </para>
/// <para>
/// 時刻指定の正確さについて: 入力オプションとしての <c>-ss</c> は、ffmpeg が直前のランダムアクセスポイント
/// （本素材では約 1.041667 秒間隔の IDR）へシークしたうえで目標時刻まで復号して捨てる
/// （-accurate_seek が既定）。したがって結果は「要求時刻以降で最初に提示されるフレーム」になり、
/// 要求位置が安全境界と一致していればそのフレームそのものになる。一方、要求時刻が境界の間にある場合は
/// 前のフレームを返さず必ず次のフレームを返すため、索引の PTS とは一致しないことがある。
/// そのため <see cref="GetDetailedAsync"/> は ffmpeg の showinfo から実際の pts_time を読み取り、
/// 要求した PTS と実際の PTS の両方を返す。呼び出し側（タイムラインのホバー表示など）は、
/// 両者が一致しない場合に「索引の最近傍フレームの画像」として扱うか、境界へスナップして要求し直すかを
/// 選べる。<see cref="GetAsync"/> は画素だけを返すので差異は検出できない。
/// </para>
/// </summary>
public sealed class FfmpegThumbnailService : IThumbnailService
{
    private const string CacheMagic = "CTTH";
    private const int CacheVersion = 1;
    private const int CacheHeaderBytes = 4 + 4 + 4 + 4 + 8 + 8 + 8;
    private const int MinimumWidth = 8;

    private static readonly string[] ShowInfoTokens = { " pts_time:", " pts:" };

    private readonly MediaToolLocator _locator;
    private readonly string _cacheDirectory;
    private readonly TimeSpan _timeout;
    private readonly SemaphoreSlim _concurrency = new(1, 1);

    public FfmpegThumbnailService(MediaToolLocator? locator = null, string? cacheDirectory = null, TimeSpan? timeout = null)
    {
        _locator = locator ?? MediaToolLocator.CreateDefault();
        _cacheDirectory = cacheDirectory ?? Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "ClipTrim",
            "cache",
            "thumb");
        _timeout = timeout ?? TimeSpan.FromSeconds(30);
    }

    public async Task<ThumbnailResult> GetAsync(ThumbnailRequest request, CancellationToken cancellationToken = default)
    {
        var details = await GetDetailedAsync(request, cancellationToken).ConfigureAwait(false);
        return details.Result;
    }

    public async Task<ThumbnailDetails> GetDetailedAsync(ThumbnailRequest request, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);
        if (string.IsNullOrWhiteSpace(request.Path)) throw new ArgumentException("パスが空です", nameof(request));

        var stopwatch = Stopwatch.StartNew();
        var fullPath = Path.GetFullPath(request.Path);
        if (!File.Exists(fullPath)) throw new MediaInputException($"ファイルが見つかりません: {fullPath}");

        var maxWidth = Math.Max(MinimumWidth, request.MaxWidth);
        var seconds = request.VideoTimeBase.ToSeconds(request.VideoPts);
        if (seconds < 0) seconds = 0;

        var cachePath = BuildCachePath(fullPath, request.VideoPts, request.VideoTimeBase, maxWidth);
        if (TryReadCache(cachePath, out var cached))
        {
            stopwatch.Stop();
            return new ThumbnailDetails(cached, request.VideoPts, seconds, true, stopwatch.Elapsed);
        }

        await _concurrency.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            if (TryReadCache(cachePath, out cached))
            {
                stopwatch.Stop();
                return new ThumbnailDetails(cached, request.VideoPts, seconds, true, stopwatch.Elapsed);
            }

            var generated = await GenerateAsync(fullPath, seconds, maxWidth, request.VideoTimeBase, cancellationToken).ConfigureAwait(false);
            if (!generated.Result.IsEmpty)
            {
                TryWriteCache(cachePath, generated.Result, generated.ActualVideoPts, request.VideoTimeBase);
            }

            stopwatch.Stop();
            return generated with { Elapsed = stopwatch.Elapsed };
        }
        finally
        {
            _concurrency.Release();
        }
    }

    private async Task<ThumbnailDetails> GenerateAsync(
        string path,
        double seconds,
        int maxWidth,
        TimeBase videoTimeBase,
        CancellationToken cancellationToken)
    {
        var tool = await _locator.ResolveAsync(MediaToolKind.Ffmpeg, cancellationToken).ConfigureAwait(false);

        // 要求時刻以降で最初のフレームを復号する。-copyts を付けて showinfo の pts_time を絶対時刻にする。
        var arguments = new[]
        {
            "-hide_banner",
            "-v", "info",
            "-nostdin",
            "-copyts",
            "-ss", seconds.ToString("0.######", CultureInfo.InvariantCulture),
            "-i", path,
            "-frames:v", "1",
            "-an", "-sn", "-dn",
            "-vf", $"scale=w='if(gt(iw,{maxWidth.ToString(CultureInfo.InvariantCulture)}),{maxWidth.ToString(CultureInfo.InvariantCulture)},iw)':h=-2,showinfo",
            "-f", "rawvideo",
            "-pix_fmt", "bgra",
            "-",
        };

        var startInfo = ProcessRunner.CreateStartInfo(tool.ExecutablePath, arguments);
        var stopwatch = Stopwatch.StartNew();

        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);
        var stderrTask = process.StandardError.ReadToEndAsync(CancellationToken.None);

        byte[] pixels;
        try
        {
            using var buffer = new MemoryStream(1024 * 64);
            await process.StandardOutput.BaseStream.CopyToAsync(buffer, cancellationToken).ConfigureAwait(false);
            pixels = buffer.ToArray();
        }
        catch (OperationCanceledException)
        {
            ProcessRunner.Kill(process);
            throw;
        }

        await ProcessRunner.WaitOrKillAsync(process, tool.ExecutablePath, _timeout, cancellationToken).ConfigureAwait(false);
        var standardError = await stderrTask.ConfigureAwait(false);
        stopwatch.Stop();

        if (process.ExitCode != 0)
        {
            throw new MediaToolException(
                $"サムネイルを作れませんでした（終了コード {process.ExitCode}、{seconds:0.###} 秒、{path}）",
                standardError);
        }

        if (pixels.Length == 0)
        {
            return new ThumbnailDetails(ThumbnailResult.Empty, 0, 0, false, stopwatch.Elapsed);
        }

        var parsed = ParseShowInfo(standardError);
        var (width, height) = ResolveDimensions(parsed.Width, parsed.Height, pixels.Length, maxWidth);
        if (width <= 0 || height <= 0 || width * height * 4 != pixels.Length)
        {
            throw new MediaToolException(
                $"復号したフレームの寸法を確定できませんでした（{pixels.Length} バイト、{parsed.Width}x{parsed.Height}）。");
        }

        var actualSeconds = parsed.Seconds ?? seconds;
        var actualPts = videoTimeBase.FromSeconds(actualSeconds);
        return new ThumbnailDetails(new ThumbnailResult(pixels, width, height), actualPts, actualSeconds, false, stopwatch.Elapsed);
    }

    /// <summary>
    /// showinfo の1行目（実際に復号された先頭フレーム）から pts と出力寸法を読む。
    /// 例: "[Parsed_showinfo_1 @ ...] n:   0 pts: 144000 pts_time:9.375 ... s:160x90 i:P ..."
    /// </summary>
    internal static (double? Seconds, int Width, int Height) ParseShowInfo(string standardError)
    {
        if (string.IsNullOrEmpty(standardError)) return (null, 0, 0);

        foreach (var line in standardError.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
        {
            if (!line.Contains("Parsed_showinfo", StringComparison.Ordinal)) continue;

            double? seconds = null;
            var ptsTimeIndex = line.IndexOf("pts_time:", StringComparison.Ordinal);
            if (ptsTimeIndex >= 0)
            {
                var rest = line.AsSpan(ptsTimeIndex + "pts_time:".Length).TrimStart();
                var end = 0;
                while (end < rest.Length && !char.IsWhiteSpace(rest[end])) end++;
                if (double.TryParse(rest[..end], NumberStyles.Float, CultureInfo.InvariantCulture, out var parsed)) seconds = parsed;
            }

            var width = 0;
            var height = 0;
            var sizeIndex = line.IndexOf(" s:", StringComparison.Ordinal);
            if (sizeIndex >= 0)
            {
                var rest = line.AsSpan(sizeIndex + 3);
                var end = 0;
                while (end < rest.Length && !char.IsWhiteSpace(rest[end])) end++;
                var sizeText = rest[..end];
                var x = sizeText.IndexOf('x');
                if (x > 0
                    && int.TryParse(sizeText[..x], NumberStyles.Integer, CultureInfo.InvariantCulture, out width)
                    && int.TryParse(sizeText[(x + 1)..], NumberStyles.Integer, CultureInfo.InvariantCulture, out height))
                {
                    return (seconds, width, height);
                }
            }

            if (seconds is not null) return (seconds, 0, 0);
        }

        return (null, 0, 0);
    }

    private static (int Width, int Height) ResolveDimensions(int parsedWidth, int parsedHeight, int byteCount, int requestedWidth)
    {
        if (parsedWidth > 0 && parsedHeight > 0 && parsedWidth * parsedHeight * 4 == byteCount)
        {
            return (parsedWidth, parsedHeight);
        }

        // showinfo を読めなかった場合は、要求幅とバイト数から高さを求める（幅 * 高さ * 4 = バイト数）。
        if (byteCount % (requestedWidth * 4) == 0)
        {
            var height = byteCount / (requestedWidth * 4);
            if (height > 0) return (requestedWidth, height);
        }

        return (0, 0);
    }

    private string BuildCachePath(string path, long videoPts, TimeBase videoTimeBase, int maxWidth)
    {
        var info = new FileInfo(path);
        var material = string.Join(
            '|',
            path,
            info.Length.ToString(CultureInfo.InvariantCulture),
            info.LastWriteTimeUtc.Ticks.ToString(CultureInfo.InvariantCulture),
            videoPts.ToString(CultureInfo.InvariantCulture),
            videoTimeBase.Numerator.ToString(CultureInfo.InvariantCulture),
            videoTimeBase.Denominator.ToString(CultureInfo.InvariantCulture),
            maxWidth.ToString(CultureInfo.InvariantCulture));
        var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(material))).ToLowerInvariant();
        return Path.Combine(_cacheDirectory, hash.Substring(0, 32) + ".thumb");
    }

    private static bool TryReadCache(string cachePath, out ThumbnailResult result)
    {
        result = ThumbnailResult.Empty;
        if (!File.Exists(cachePath)) return false;

        try
        {
            var bytes = File.ReadAllBytes(cachePath);
            if (bytes.Length <= CacheHeaderBytes) return false;
            if (!bytes.AsSpan(0, 4).SequenceEqual(Encoding.ASCII.GetBytes(CacheMagic))) return false;
            if (BitConverter.ToInt32(bytes, 4) != CacheVersion) return false;
            var width = BitConverter.ToInt32(bytes, 8);
            var height = BitConverter.ToInt32(bytes, 12);
            if (width <= 0 || height <= 0) return false;
            var expected = width * height * 4;
            if (bytes.Length - CacheHeaderBytes != expected) return false;

            var pixels = new byte[expected];
            Buffer.BlockCopy(bytes, CacheHeaderBytes, pixels, 0, expected);
            result = new ThumbnailResult(pixels, width, height);
            return true;
        }
        catch (IOException)
        {
            return false;
        }
        catch (UnauthorizedAccessException)
        {
            return false;
        }
    }

    private static void TryWriteCache(string cachePath, ThumbnailResult result, long actualVideoPts, TimeBase videoTimeBase)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(cachePath)!);
            var total = CacheHeaderBytes + result.BgraPixels.Length;
            var bytes = new byte[total];
            Encoding.ASCII.GetBytes(CacheMagic).CopyTo(bytes, 0);
            BitConverter.GetBytes(CacheVersion).CopyTo(bytes, 4);
            BitConverter.GetBytes(result.Width).CopyTo(bytes, 8);
            BitConverter.GetBytes(result.Height).CopyTo(bytes, 12);
            BitConverter.GetBytes(actualVideoPts).CopyTo(bytes, 16);
            BitConverter.GetBytes(videoTimeBase.Numerator).CopyTo(bytes, 24);
            BitConverter.GetBytes(videoTimeBase.Denominator).CopyTo(bytes, 32);
            Buffer.BlockCopy(result.BgraPixels, 0, bytes, CacheHeaderBytes, result.BgraPixels.Length);
            File.WriteAllBytes(cachePath, bytes);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }
}
