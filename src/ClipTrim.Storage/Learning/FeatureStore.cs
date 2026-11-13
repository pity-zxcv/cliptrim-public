using System.Globalization;
using System.Text.Json;
using ClipTrim.Core.Learning;

namespace ClipTrim.Storage.Learning;

/// <summary>
/// 基礎信号の保存（<c>learning/features/{sha256}.json</c> ＋ <c>.f32</c>）
/// （docs/auto-cut-learning-plan.md §4.1・§4.2）。
/// </summary>
/// <remarks>
/// <para>
/// メタ情報（境界・セグメント数・トラック構成・件数）を JSON に、大きな数値配列を
/// float32 リトルエンディアンの生配列（.f32）に分けて置く。JSON に数値を並べると
/// 1 録画あたり数 MB になり、読み書きも遅くなる。
/// </para>
/// <para>
/// 元動画は保存後に削除されるので、この記録は「後から特徴を作り直す」ための唯一の根拠になる。
/// 壊れた記録は例外にせず「無いもの」として扱う（I5: 学習は fail-open）。
/// </para>
/// <para>
/// 一時ファイルは同じディレクトリへ作ってから置換する。<c>.json</c> は <see cref="AtomicJsonFile"/> 経由、
/// <c>.f32</c> は書き込み後に <see cref="File.Move(string, string, bool)"/> で置換する（読めない途中状態を残さない）。
/// </para>
/// </remarks>
public sealed class FeatureStore
{
    private const int CurrentSchemaVersion = BaseSignals.SchemaVersion;

    private readonly ClipTrimPaths _paths;
    private readonly object _gate = new();

    public FeatureStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.FeaturesDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    public static string GetMetaPath(ClipTrimPaths paths, string sourceSha256) =>
        Path.Combine(paths.FeaturesDirectory, NormalizeKey(sourceSha256) + ".json");

    public static string GetArrayPath(ClipTrimPaths paths, string sourceSha256) =>
        Path.Combine(paths.FeaturesDirectory, NormalizeKey(sourceSha256) + ".f32");

    public string? GetMetaPath(string sourceSha256) =>
        LearningExampleStore.IsUsableKey(sourceSha256) ? GetMetaPath(_paths, sourceSha256) : null;

    public bool Exists(string sourceSha256)
    {
        var meta = GetMetaPath(sourceSha256);
        return meta is not null && File.Exists(meta) && File.Exists(Path.ChangeExtension(meta, ".f32"));
    }

    /// <summary>基礎信号を書く。存在すれば置き換える。</summary>
    public void Save(string sourceSha256, BaseSignals signals)
    {
        ArgumentNullException.ThrowIfNull(signals);
        if (!LearningExampleStore.IsUsableKey(sourceSha256))
        {
            throw new ArgumentException("保存先を決める SHA-256 が不正です", nameof(sourceSha256));
        }

        var metaPath = GetMetaPath(_paths, sourceSha256);
        var arrayPath = GetArrayPath(_paths, sourceSha256);
        var rows = Flatten(signals);

        lock (_gate)
        {
            WriteArrays(arrayPath, rows);
            AtomicJsonFile.Write(metaPath, ToFile(signals, rows));
        }
    }

    /// <summary>基礎信号を読む。壊れている・欠けている場合は null（削除はしない）。</summary>
    public BaseSignals? TryLoad(string sourceSha256)
    {
        var metaPath = GetMetaPath(sourceSha256);
        if (metaPath is null) return null;
        var arrayPath = GetArrayPath(_paths, sourceSha256);

        lock (_gate)
        {
            try
            {
                if (!File.Exists(metaPath) || !File.Exists(arrayPath)) return null;
                var file = AtomicJsonFile.Read<BaseSignalsFile>(metaPath);
                if (file is null || file.SchemaVersion != CurrentSchemaVersion) return null;
                return TryBuild(file, arrayPath);
            }
            catch (Exception exception) when (exception is IOException or JsonException or UnauthorizedAccessException or FormatException or ArgumentException)
            {
                return null;
            }
        }
    }

    /// <summary>この録画の特徴を消す（学習パネルの除外・全消去）。</summary>
    public bool Delete(string sourceSha256)
    {
        var metaPath = GetMetaPath(sourceSha256);
        if (metaPath is null) return false;
        var arrayPath = GetArrayPath(_paths, sourceSha256);
        lock (_gate)
        {
            var removed = false;
            foreach (var path in new[] { metaPath, arrayPath })
            {
                try
                {
                    if (!File.Exists(path)) continue;
                    File.Delete(path);
                    removed = true;
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    // 次回の整理に任せる（学習は続けられる）。
                }
            }

            return removed;
        }
    }

    /// <summary>
    /// 特徴をすべて消す（学習パネルの「学習データを消去」）。
    /// 学習専用のディレクトリだけを対象にする（I7）。
    /// </summary>
    public void ForgetAll()
    {
        lock (_gate)
        {
            if (!Directory.Exists(_paths.FeaturesDirectory)) return;
            foreach (var path in Directory.EnumerateFiles(_paths.FeaturesDirectory))
            {
                try
                {
                    File.Delete(path);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                }
            }
        }
    }

    /// <summary>特徴の総量（バイト）。学習パネルのディスク使用量に出す。</summary>
    public long GetTotalBytes()
    {
        if (!Directory.Exists(_paths.FeaturesDirectory)) return 0;
        var total = 0L;
        foreach (var path in Directory.EnumerateFiles(_paths.FeaturesDirectory))
        {
            try
            {
                total += new FileInfo(path).Length;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
            }
        }

        return total;
    }

    /// <summary>
    /// 配列の並び。1 本の .f32 に連結して置くので、読む側はこの順で切り出す。
    /// 順序を変えたら <see cref="BaseSignals.SchemaVersion"/> を上げる。
    /// </summary>
    private static IReadOnlyList<float[]> Flatten(BaseSignals signals)
    {
        var rows = new List<float[]>
        {
            signals.Grid.Points.Select(point => (float)point).ToArray(),
            signals.Video.TotalBytes.Select(value => (float)value).ToArray(),
            signals.Video.KeyFrameBytes.Select(value => (float)value).ToArray(),
            signals.Video.MaxFrameBytes.Select(value => (float)value).ToArray(),
            signals.Video.FrameCount.Select(value => (float)value).ToArray(),
        };

        foreach (var track in signals.Audio)
        {
            rows.Add(track.PacketBytes.Select(value => (float)value).ToArray());
            rows.Add(track.FrameStartPts.Select(value => (float)value).ToArray());
            rows.Add(track.RmsDb);
            rows.Add(track.Peak);
            rows.Add(track.ZeroCrossingRate);
            rows.Add(track.BandEnergyDb);
            rows.Add(track.SpectralFlux);
        }

        return rows;
    }

    private static void WriteArrays(string path, IReadOnlyList<float[]> rows)
    {
        var directory = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(directory)) Directory.CreateDirectory(directory);

        var tempPath = path + ".tmp-" + Guid.NewGuid().ToString("N");
        try
        {
            using (var stream = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                var buffer = new byte[4];
                foreach (var row in rows)
                {
                    foreach (var value in row)
                    {
                        System.Buffers.Binary.BinaryPrimitives.WriteSingleLittleEndian(buffer, value);
                        stream.Write(buffer, 0, 4);
                    }
                }

                stream.Flush(flushToDisk: true);
            }

            File.Move(tempPath, path, overwrite: true);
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
                }
            }
        }
    }

    private static BaseSignalsFile ToFile(BaseSignals signals, IReadOnlyList<float[]> rows)
    {
        var header = signals.Header;
        var counts = new List<int>(rows.Count);
        foreach (var row in rows) counts.Add(row.Length);

        return new BaseSignalsFile(
            CurrentSchemaVersion,
            BaseSignals.FeatureSchemaVersion,
            new GridFile(signals.Grid.Points.Count, signals.Grid.Count),
            new HeaderFile(
                header.VideoTimeBaseNumerator,
                header.VideoTimeBaseDenominator,
                header.VideoEndPts.ToString(CultureInfo.InvariantCulture),
                header.FileName,
                header.Directory,
                header.Width,
                header.Height,
                header.FrameRateNumerator,
                header.FrameRateDenominator,
                header.CapturedAt.ToString("O", CultureInfo.InvariantCulture)),
            new VideoFile(signals.Video.SegmentCount),
            signals.Audio.Select(track => new AudioFile(
                track.SegmentCount,
                track.FrameCount,
                track.FrameLengthPts.ToString(CultureInfo.InvariantCulture))).ToList(),
            counts);
    }

    private static BaseSignals? TryBuild(BaseSignalsFile file, string arrayPath)
    {
        if (file.Grid is null || file.Header is null || file.Video is null || file.Counts is null) return null;
        var counts = file.Counts;
        var total = 0;
        foreach (var count in counts)
        {
            if (count < 0) return null;
            total = checked(total + count);
        }

        var all = new float[total];
        using (var stream = new FileStream(arrayPath, FileMode.Open, FileAccess.Read, FileShare.Read, 1 << 16))
        {
            if (stream.Length != (long)total * 4) return null;
            var buffer = new byte[total * 4];
            var read = 0;
            while (read < buffer.Length)
            {
                var chunk = stream.Read(buffer, read, buffer.Length - read);
                if (chunk <= 0) return null;
                read += chunk;
            }

            for (var i = 0; i < all.Length; i++)
            {
                all[i] = System.Buffers.Binary.BinaryPrimitives.ReadSingleLittleEndian(buffer.AsSpan(i * 4, 4));
            }
        }

        var cursor = 0;
        float[] Take()
        {
            var slice = new float[counts[cursor]];
            Array.Copy(all, OffsetOf(counts, cursor), slice, 0, slice.Length);
            cursor++;
            return slice;
        }

        var points = Take().Select(value => (long)value).ToArray();
        var videoTotal = Take().Select(value => (long)value).ToArray();
        var videoKey = Take().Select(value => (long)value).ToArray();
        var videoMax = Take().Select(value => (int)value).ToArray();
        var videoFrames = Take().Select(value => (int)value).ToArray();
        var audioFiles = file.Audio ?? new List<AudioFile>();
        var audio = new List<BaseSignalAudio>(audioFiles.Count);
        for (var trackIndex = 0; trackIndex < audioFiles.Count; trackIndex++)
        {
            var track = audioFiles[trackIndex];
            if (track is null) return null;
            var packetBytes = Take().Select(value => (long)value).ToArray();
            var framePts = Take().Select(value => (long)value).ToArray();
            var rms = Take();
            var peak = Take();
            var zcr = Take();
            var bands = Take();
            var flux = Take();
            audio.Add(new BaseSignalAudio(
                track.SegmentCount,
                packetBytes,
                framePts,
                ParseLong(track.FrameLengthPts),
                rms,
                peak,
                zcr,
                bands,
                flux));
        }

        // グリッドは点列（点数 = セグメント数 + 1）から作り直す。端点は点列の両端。
        if (points.Length < 2) return null;
        var grid = new SegmentGrid(points.Skip(1).Take(points.Length - 2), points[0], points[^1]);
        var header = new BaseSignalHeader(
            file.Header.VideoTimeBaseNumerator,
            file.Header.VideoTimeBaseDenominator,
            ParseLong(file.Header.VideoEndPts),
            file.Header.FileName ?? string.Empty,
            file.Header.Directory ?? string.Empty,
            file.Header.Width,
            file.Header.Height,
            file.Header.FrameRateNumerator,
            file.Header.FrameRateDenominator,
            ParseTimestamp(file.Header.CapturedAt) ?? DateTimeOffset.MinValue);
        var video = new BaseSignalVideo(file.Video.SegmentCount, videoTotal, videoKey, videoMax, videoFrames);
        return new BaseSignals(grid, header, video, audio);
    }

    private static int OffsetOf(IReadOnlyList<int> counts, int index)
    {
        var offset = 0;
        for (var i = 0; i < index; i++) offset += counts[i];
        return offset;
    }

    private static string NormalizeKey(string sourceSha256) =>
        string.IsNullOrWhiteSpace(sourceSha256) ? "unknown" : sourceSha256.ToLowerInvariant();

    private static long ParseLong(string? text) =>
        long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value) ? value : 0;

    private static DateTimeOffset? ParseTimestamp(string? text) =>
        DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var value) ? value : null;

    private sealed record GridFile(int PointCount, int SegmentCount);

    private sealed record HeaderFile(
        int VideoTimeBaseNumerator,
        int VideoTimeBaseDenominator,
        string VideoEndPts,
        string? FileName,
        string? Directory,
        int Width,
        int Height,
        int FrameRateNumerator,
        int FrameRateDenominator,
        string? CapturedAt);

    private sealed record VideoFile(int SegmentCount);

    private sealed record AudioFile(int SegmentCount, int FrameCount, string FrameLengthPts);

    /// <summary>features/*.json の保存形式（メタのみ。数値は .f32 側）。</summary>
    private sealed record BaseSignalsFile(
        int SchemaVersion,
        int FeatureSchemaVersion,
        GridFile? Grid,
        HeaderFile? Header,
        VideoFile? Video,
        List<AudioFile>? Audio,
        List<int>? Counts);
}
