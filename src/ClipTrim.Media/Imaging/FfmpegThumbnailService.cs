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
/// <para>
/// まとめて生成する入口は <see cref="BatchAsync"/>（<see cref="IThumbnailBatchService"/>）。安全境界の
/// サムネイル帯のように数十〜数百枚必要な場面では、キーフレームだけを復号する ffmpeg を 1 回起動して
/// まとめて取り出す。キーフレームと一致しない要求は上の 1 枚経路へ戻すので、意味は常に同じになる。
/// </para>
/// </summary>
public sealed class FfmpegThumbnailService : IThumbnailService, IThumbnailBatchService
{
    private const string CacheMagic = "CTTH";
    private const int CacheVersion = 1;
    private const int CacheHeaderBytes = 4 + 4 + 4 + 4 + 8 + 8 + 8;
    private const int MinimumWidth = 8;

    /// <summary>一括生成で範囲指定に足す余白（秒）。-t の切れ目で境界フレームを落とさないため。</summary>
    private const double BatchWindowMarginSeconds = 2.0;

    private static readonly string[] ShowInfoTokens = { " pts_time:", " pts:" };

    private readonly MediaToolLocator _locator;
    private readonly string _cacheDirectory;
    private readonly TimeSpan _timeout;
    private readonly SemaphoreSlim _concurrency = new(1, 1);

    /// <summary>ハードウェア復号が使えないと分かったら以降はソフトウェアで回す。</summary>
    private bool _hardwareDecodeUnavailable;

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

    /// <summary>一括生成で使う復号方式。既定は <see cref="ThumbnailDecodeMode.Auto"/>。</summary>
    public ThumbnailDecodeMode DecodeMode { get; set; } = ThumbnailDecodeMode.Auto;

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
        var fullPath = ResolvePath(request.Path);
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

    /// <summary>
    /// 複数の要求をまとめて生成する（<see cref="IThumbnailBatchService"/>）。
    /// 返り値は要求と同じ順序・同じ件数。キャッシュにあるものは復号しない。
    /// </summary>
    public async Task<IReadOnlyList<ThumbnailBatchItem>> BatchAsync(
        IReadOnlyList<ThumbnailRequest> requests,
        IProgress<ThumbnailBatchProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(requests);
        if (requests.Count == 0) return Array.Empty<ThumbnailBatchItem>();

        var items = new ThumbnailBatchItem[requests.Count];
        var completed = 0;

        // 同じ入力・同じ出力幅の要求は 1 回の ffmpeg 起動でまとめる。
        var groups = new Dictionary<(string FullPath, int MaxWidth), List<int>>();
        var normalized = new (string FullPath, int MaxWidth)[requests.Count];
        for (var index = 0; index < requests.Count; index++)
        {
            var request = requests[index];
            ArgumentNullException.ThrowIfNull(request, nameof(requests));
            if (string.IsNullOrWhiteSpace(request.Path)) throw new ArgumentException("パスが空です", nameof(requests));

            var fullPath = ResolvePath(request.Path);
            var maxWidth = Math.Max(MinimumWidth, request.MaxWidth);
            normalized[index] = (fullPath, maxWidth);
            var key = (fullPath.ToUpperInvariant(), maxWidth);
            if (!groups.TryGetValue(key, out var indexes))
            {
                indexes = new List<int>();
                groups[key] = indexes;
            }

            indexes.Add(index);
        }

        foreach (var group in groups)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var (fullPath, maxWidth) = (normalized[group.Value[0]].FullPath, normalized[group.Value[0]].MaxWidth);

            // 1) キャッシュにあるものを先に拾う。
            var pending = new List<int>();
            foreach (var index in group.Value)
            {
                var request = requests[index];
                var cachePath = BuildCachePath(fullPath, request.VideoPts, request.VideoTimeBase, maxWidth);
                if (TryReadCache(cachePath, out var cached))
                {
                    items[index] = new ThumbnailBatchItem(request, cached, request.VideoPts, true, TimeSpan.Zero);
                    completed++;
                }
                else
                {
                    pending.Add(index);
                }
            }

            progress?.Report(new ThumbnailBatchProgress(completed, requests.Count));
            if (pending.Count == 0) continue;

            // 2) 残りをキーフレーム限定の 1 回の復号でまとめて取り出す。
            var frames = new Dictionary<long, ThumbnailResult>();
            var decodeElapsed = TimeSpan.Zero;
            await _concurrency.WaitAsync(cancellationToken).ConfigureAwait(false);
            try
            {
                // 待っている間に他が埋めた分も拾っておく。
                foreach (var index in pending.ToArray())
                {
                    var request = requests[index];
                    var cachePath = BuildCachePath(fullPath, request.VideoPts, request.VideoTimeBase, maxWidth);
                    if (!TryReadCache(cachePath, out var cached)) continue;
                    items[index] = new ThumbnailBatchItem(request, cached, request.VideoPts, true, TimeSpan.Zero);
                    completed++;
                    pending.Remove(index);
                }

                if (pending.Count > 0)
                {
                    var batchStopwatch = Stopwatch.StartNew();
                    var decoded = await GenerateKeyframesAsync(fullPath, maxWidth, pending, requests, cancellationToken).ConfigureAwait(false);
                    batchStopwatch.Stop();
                    decodeElapsed = batchStopwatch.Elapsed;
                    if (decoded is not null) frames = decoded;
                }
            }
            finally
            {
                _concurrency.Release();
            }

            // 3) 復号できたものを要求へ割り当てる。
            var remaining = new List<int>();
            foreach (var index in pending)
            {
                var request = requests[index];
                if (!frames.TryGetValue(request.VideoPts, out var result) || result.IsEmpty)
                {
                    remaining.Add(index);
                    continue;
                }

                var cachePath = BuildCachePath(fullPath, request.VideoPts, request.VideoTimeBase, maxWidth);
                TryWriteCache(cachePath, result, request.VideoPts, request.VideoTimeBase);
                items[index] = new ThumbnailBatchItem(request, result, request.VideoPts, false, decodeElapsed);
                completed++;
            }

            progress?.Report(new ThumbnailBatchProgress(completed, requests.Count));

            // 4) キーフレームでない要求だけ、従来の 1 枚経路（要求以降で最初のフレーム）へ戻す。
            foreach (var index in remaining)
            {
                cancellationToken.ThrowIfCancellationRequested();
                var request = requests[index];
                var details = await GetDetailedAsync(request, cancellationToken).ConfigureAwait(false);
                items[index] = new ThumbnailBatchItem(request, details.Result, details.ActualVideoPts, details.FromCache, details.Elapsed);
                completed++;
                progress?.Report(new ThumbnailBatchProgress(completed, requests.Count));
            }
        }

        return items;
    }

    private static string ResolvePath(string path)
    {
        var fullPath = Path.GetFullPath(path);
        if (!File.Exists(fullPath)) throw new MediaInputException($"ファイルが見つかりません: {fullPath}");
        return fullPath;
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
            "-vf", $"{ScaleExpression(maxWidth)},showinfo",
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
    /// 要求をキーフレーム限定でまとめて復号する。復号できなければ null（呼び出し側が 1 枚経路へ戻す）。
    /// 範囲は要求の最小〜最大 + 余白。1 回の起動で済ませるため、範囲内のキーフレームはすべて復号される。
    /// </summary>
    private async Task<Dictionary<long, ThumbnailResult>?> GenerateKeyframesAsync(
        string fullPath,
        int maxWidth,
        List<int> pending,
        IReadOnlyList<ThumbnailRequest> requests,
        CancellationToken cancellationToken)
    {
        var tool = await _locator.ResolveAsync(MediaToolKind.Ffmpeg, cancellationToken).ConfigureAwait(false);

        var timeBase = requests[pending[0]].VideoTimeBase;
        long minPts = long.MaxValue;
        long maxPts = long.MinValue;
        foreach (var index in pending)
        {
            var pts = requests[index].VideoPts;
            if (pts < minPts) minPts = pts;
            if (pts > maxPts) maxPts = pts;
        }

        var startSeconds = Math.Max(0, timeBase.ToSeconds(minPts));
        var endSeconds = Math.Max(startSeconds, timeBase.ToSeconds(maxPts));
        var spanSeconds = (endSeconds - startSeconds) + BatchWindowMarginSeconds;

        var useHardware = DecodeMode switch
        {
            ThumbnailDecodeMode.Hardware => true,
            ThumbnailDecodeMode.Auto => !_hardwareDecodeUnavailable,
            _ => false,
        };

        if (useHardware)
        {
            var hardware = await DecodeKeyframesAsync(tool.ExecutablePath, fullPath, maxWidth, startSeconds, spanSeconds, true, cancellationToken)
                .ConfigureAwait(false);
            if (hardware is { Count: > 0 })
            {
                _hardwareDecodeUnavailable = false;
                return hardware;
            }

            if (DecodeMode == ThumbnailDecodeMode.Auto) _hardwareDecodeUnavailable = true;
            if (DecodeMode == ThumbnailDecodeMode.Hardware) return null;
        }

        return await DecodeKeyframesAsync(tool.ExecutablePath, fullPath, maxWidth, startSeconds, spanSeconds, false, cancellationToken)
            .ConfigureAwait(false);
    }

    /// <summary>1 回の ffmpeg 起動で範囲内のキーフレームを復号し、PTS ごとの BGRA を返す。</summary>
    private async Task<Dictionary<long, ThumbnailResult>?> DecodeKeyframesAsync(
        string executablePath,
        string path,
        int maxWidth,
        double startSeconds,
        double spanSeconds,
        bool hardware,
        CancellationToken cancellationToken)
    {
        var filter = hardware
            ? $"hwdownload,format=nv12,{ScaleExpression(maxWidth)},showinfo"
            : $"{ScaleExpression(maxWidth)},showinfo";

        var arguments = new List<string>
        {
            "-hide_banner",
            "-v", "info",
            "-nostdin",
            "-copyts",
        };

        if (hardware)
        {
            // キーフレームだけを GPU で復号する。GPU が無い/非対応ならこの起動は失敗し、
            // 呼び出し側がソフトウェア経路へ切り替える（画素は表示専用で保存対象に影響しない）。
            arguments.Add("-hwaccel");
            arguments.Add("d3d11va");
            arguments.Add("-hwaccel_output_format");
            arguments.Add("d3d11");
        }

        // 全フレームを復号せず Key フレームだけを復号する。-fps_mode passthrough で重複生成を防ぐ。
        arguments.Add("-skip_frame");
        arguments.Add("nokey");
        arguments.Add("-ss");
        arguments.Add(startSeconds.ToString("0.######", CultureInfo.InvariantCulture));
        arguments.Add("-t");
        arguments.Add(spanSeconds.ToString("0.######", CultureInfo.InvariantCulture));
        arguments.Add("-i");
        arguments.Add(path);
        arguments.Add("-an");
        arguments.Add("-sn");
        arguments.Add("-dn");
        arguments.Add("-vf");
        arguments.Add(filter);
        arguments.Add("-fps_mode");
        arguments.Add("passthrough");
        arguments.Add("-f");
        arguments.Add("rawvideo");
        arguments.Add("-pix_fmt");
        arguments.Add("bgra");
        arguments.Add("-");

        var startInfo = ProcessRunner.CreateStartInfo(executablePath, arguments);
        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);
        var stderrTask = process.StandardError.ReadToEndAsync(CancellationToken.None);

        // 出力は復号したフレームの BGRA がそのまま並ぶ。MemoryStream の内部バッファを直接読み、
        // 全フレーム分を二重にコピーしない（172 枚で約 10 MB）。
        MemoryStream buffer;
        try
        {
            buffer = new MemoryStream(1024 * 256);
            await process.StandardOutput.BaseStream.CopyToAsync(buffer, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            ProcessRunner.Kill(process);
            throw;
        }

        await ProcessRunner.WaitOrKillAsync(process, executablePath, _timeout * 4, cancellationToken).ConfigureAwait(false);
        using (buffer)
        {
            var standardError = await stderrTask.ConfigureAwait(false);
            if (process.ExitCode != 0) return null;

            var parsed = ParseShowInfoFrames(standardError);
            if (parsed.Count == 0) return null;

            var width = parsed[0].Width;
            var height = parsed[0].Height;
            if (width <= 0 || height <= 0) return null;

            var frameBytes = width * height * 4;
            var pixels = buffer.GetBuffer().AsSpan(0, (int)buffer.Length);
            if (pixels.Length != parsed.Count * frameBytes) return null;

            var frames = new Dictionary<long, ThumbnailResult>(parsed.Count);
            for (var i = 0; i < parsed.Count; i++)
            {
                var frame = parsed[i];
                if (frame.Width != width || frame.Height != height) return null;
                if (frames.ContainsKey(frame.Pts)) continue;

                frames[frame.Pts] = new ThumbnailResult(pixels.Slice(i * frameBytes, frameBytes).ToArray(), width, height);
            }

            return frames;
        }
    }

    private static string ScaleExpression(int maxWidth) =>
        $"scale=w='if(gt(iw,{maxWidth.ToString(CultureInfo.InvariantCulture)}),{maxWidth.ToString(CultureInfo.InvariantCulture)},iw)':h=-2";

    /// <summary>showinfo の1行目（実際に復号された先頭フレーム）から pts と出力寸法を読む。</summary>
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

    /// <summary>
    /// showinfo が出力した復号フレームを順に読む。1 フレームにつき「n: ... pts: ... s:WxH」の行が 1 本出る。
    /// 同じフレームに対する色情報などの継続行（n: を含まない）は読み飛ばす。
    /// </summary>
    internal static List<(long Pts, int Width, int Height)> ParseShowInfoFrames(string standardError)
    {
        var frames = new List<(long Pts, int Width, int Height)>();
        if (string.IsNullOrEmpty(standardError)) return frames;

        foreach (var line in standardError.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
        {
            if (!line.Contains("Parsed_showinfo", StringComparison.Ordinal)) continue;
            if (line.IndexOf(" n:", StringComparison.Ordinal) < 0) continue;

            var ptsIndex = line.IndexOf(" pts:", StringComparison.Ordinal);
            if (ptsIndex < 0) continue;
            var ptsRest = line.AsSpan(ptsIndex + " pts:".Length).TrimStart();
            var ptsEnd = 0;
            while (ptsEnd < ptsRest.Length && !char.IsWhiteSpace(ptsRest[ptsEnd])) ptsEnd++;
            if (!long.TryParse(ptsRest[..ptsEnd], NumberStyles.Integer, CultureInfo.InvariantCulture, out var pts)) continue;

            var width = 0;
            var height = 0;
            var sizeIndex = line.IndexOf(" s:", StringComparison.Ordinal);
            if (sizeIndex >= 0)
            {
                var sizeRest = line.AsSpan(sizeIndex + 3);
                var sizeEnd = 0;
                while (sizeEnd < sizeRest.Length && !char.IsWhiteSpace(sizeRest[sizeEnd])) sizeEnd++;
                var sizeText = sizeRest[..sizeEnd];
                var x = sizeText.IndexOf('x');
                if (x > 0)
                {
                    int.TryParse(sizeText[..x], NumberStyles.Integer, CultureInfo.InvariantCulture, out width);
                    int.TryParse(sizeText[(x + 1)..], NumberStyles.Integer, CultureInfo.InvariantCulture, out height);
                }
            }

            frames.Add((pts, width, height));
        }

        return frames;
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