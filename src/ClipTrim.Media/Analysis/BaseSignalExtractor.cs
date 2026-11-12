using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;

namespace ClipTrim.Media.Analysis;

/// <summary>
/// <see cref="PacketIndex"/>（と ffmpeg で取った音声特徴）から、録画 1 本分の基礎信号
/// <see cref="BaseSignals"/> を組み立てる（docs/auto-cut-learning-plan.md §4.2）。
/// </summary>
/// <remarks>
/// <para>
/// 映像・音声のパケット統計は索引から作るので追加コストはほぼ 0。音声フレーム特徴だけが
/// ffmpeg の起動を伴う（<see cref="FfmpegAudioFeatureExtractor"/>）。
/// </para>
/// <para>
/// 画像記述子（16×9 グレー）はこのクラスでは作らない。サムネイル生成は UI 側の
/// <c>ThumbnailCoordinator</c> とキャッシュを共有する必要があり、<see cref="BaseSignals"/> にも
/// 画像用の枠が無い（共通契約を勝手に広げない。Lead と合意してから足す）。
/// </para>
/// <para>
/// 元動画は保存後に削除されるので、ここで残す信号は「加工前に近いもの」に限る。窓平均などの
/// 派生は保存せず学習時に計算する（<c>FeatureBuilder</c>）。
/// </para>
/// </remarks>
public sealed class BaseSignalExtractor
{
    private readonly FfmpegAudioFeatureExtractor _audio;
    private readonly bool _extractAudio;

    /// <param name="audio">音声特徴の抽出。null なら既定の実装。</param>
    /// <param name="extractAudio">false にすると ffmpeg を起動せずパケット統計だけを作る（テスト・CLI 用）。</param>
    public BaseSignalExtractor(FfmpegAudioFeatureExtractor? audio = null, bool extractAudio = true)
    {
        _audio = audio ?? new FfmpegAudioFeatureExtractor();
        _extractAudio = extractAudio;
    }

    /// <summary>
    /// 索引から基礎信号を作る。音声の抽出に失敗しても、映像統計だけで返す
    /// （学習は fail-open。不変条件 I5）。
    /// </summary>
    public async Task<BaseSignals> ExtractAsync(
        PacketIndex index,
        BaseSignalHeader? header = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(index);

        var grid = CreateGrid(index);
        var video = BuildVideoSignals(index, grid);
        var audio = _extractAudio
            ? await BuildAudioSignalsAsync(index, grid, cancellationToken).ConfigureAwait(false)
            : BuildAudioPacketOnlySignals(index, grid);
        return new BaseSignals(grid, header ?? CreateHeader(index), video, audio);
    }

    /// <summary>索引の安全境界からセグメント列を作る（学習の単位）。</summary>
    public static SegmentGrid CreateGrid(PacketIndex index)
    {
        ArgumentNullException.ThrowIfNull(index);
        return new SegmentGrid(index.SafeBoundaryPts, index.Video.StartPts, index.Video.EndPts);
    }

    /// <summary>録画レベルの情報を索引から組み立てる（ファイル名・フォルダー・解像度・fps）。</summary>
    public static BaseSignalHeader CreateHeader(PacketIndex index, DateTimeOffset? capturedAt = null)
    {
        ArgumentNullException.ThrowIfNull(index);
        var path = index.Source.CanonicalPath;
        var video = index.Video.Descriptor.Video;
        var (rateNumerator, rateDenominator) = ParseFrameRate(video?.AverageFrameRate);
        return new BaseSignalHeader(
            (int)index.Video.TimeBase.Numerator,
            (int)index.Video.TimeBase.Denominator,
            index.Video.EndPts,
            Path.GetFileName(path),
            Path.GetDirectoryName(path) ?? string.Empty,
            video?.Width ?? 0,
            video?.Height ?? 0,
            rateNumerator,
            rateDenominator,
            capturedAt ?? DateTimeOffset.UtcNow);
    }

    /// <summary>セグメントごとの映像パケット統計（索引から追加コスト 0 で作れる）。</summary>
    public static BaseSignalVideo BuildVideoSignals(PacketIndex index, SegmentGrid grid)
    {
        ArgumentNullException.ThrowIfNull(index);
        ArgumentNullException.ThrowIfNull(grid);

        var count = grid.Count;
        var totalBytes = new long[count];
        var keyFrameBytes = new long[count];
        var maxFrameBytes = new int[count];
        var frameCount = new int[count];
        if (count == 0) return new BaseSignalVideo(0, totalBytes, keyFrameBytes, maxFrameBytes, frameCount);

        var packets = index.Video.Packets;
        for (var i = 0; i < packets.Count; i++)
        {
            var packet = packets[i];
            var segment = ClampSegment(grid, packet.Pts);
            totalBytes[segment] += packet.Size;
            frameCount[segment]++;
            if (packet.Size > maxFrameBytes[segment]) maxFrameBytes[segment] = packet.Size;
            if (packet.IsKey) keyFrameBytes[segment] += packet.Size;
        }

        return new BaseSignalVideo(count, totalBytes, keyFrameBytes, maxFrameBytes, frameCount);
    }

    /// <summary>
    /// セグメントごとの音声パケット合計バイト。<paramref name="track"/> の PTS は音声 time_base なので、
    /// 映像 time_base の区切りへ換算してから数える（換算しないと別のセグメントに寄る）。
    /// </summary>
    public static long[] BuildAudioPacketBytes(PacketTrack track, SegmentGrid grid, TimeBase videoTimeBase)
    {
        ArgumentNullException.ThrowIfNull(track);
        ArgumentNullException.ThrowIfNull(grid);

        var bytes = new long[grid.Count];
        if (grid.Count == 0 || track.IsEmpty) return bytes;

        var audioTimeBase = track.TimeBase;
        for (var i = 0; i < track.Packets.Count; i++)
        {
            var packet = track.Packets[i];
            var pts = audioTimeBase == videoTimeBase
                ? packet.Pts
                : MediaMath.Rescale(packet.Pts, audioTimeBase, videoTimeBase);
            bytes[ClampSegment(grid, pts)] += packet.Size;
        }

        return bytes;
    }

    /// <summary>
    /// ffmpeg を起動せずに作る音声信号（パケット統計のみ、フレーム特徴は空）。
    /// 音声特徴の抽出が使えない環境でも、学習記録の形は保つ。
    /// </summary>
    public static IReadOnlyList<BaseSignalAudio> BuildAudioPacketOnlySignals(PacketIndex index, SegmentGrid grid)
    {
        ArgumentNullException.ThrowIfNull(index);
        ArgumentNullException.ThrowIfNull(grid);

        var videoTimeBase = index.Video.TimeBase;
        var tracks = new List<BaseSignalAudio>();
        foreach (var track in index.AudioTracks.Take(BaseSignals.MaximumAudioTracks))
        {
            tracks.Add(new BaseSignalAudio(
                grid.Count,
                BuildAudioPacketBytes(track, grid, videoTimeBase),
                Array.Empty<long>(),
                0,
                Array.Empty<float>(),
                Array.Empty<float>(),
                Array.Empty<float>(),
                Array.Empty<float>(),
                Array.Empty<float>()));
        }

        return tracks;
    }

    private async Task<IReadOnlyList<BaseSignalAudio>> BuildAudioSignalsAsync(
        PacketIndex index,
        SegmentGrid grid,
        CancellationToken cancellationToken)
    {
        var packetOnly = BuildAudioPacketOnlySignals(index, grid);
        if (packetOnly.Count == 0) return packetOnly;

        var audioTracks = index.AudioTracks.Take(BaseSignals.MaximumAudioTracks).ToList();
        var indices = audioTracks.Select(track => track.Descriptor.Index).ToList();
        var timeBases = audioTracks.ToDictionary(track => track.Descriptor.Index, track => track.TimeBase);

        IReadOnlyList<FfmpegAudioFeatureExtractor.TrackFeatures> extracted;
        try
        {
            extracted = await _audio
                .ExtractAsync(index.Source.CanonicalPath, indices, timeBases, index.Video.TimeBase, cancellationToken)
                .ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception)
        {
            // 音声特徴が取れなくてもパケット統計で学習は続く（I5）。
            return packetOnly;
        }

        var byStream = extracted.ToDictionary(track => track.StreamIndex);
        var result = new List<BaseSignalAudio>(packetOnly.Count);
        foreach (var track in audioTracks)
        {
            var packetBytes = BuildAudioPacketBytes(track, grid, index.Video.TimeBase);
            if (!byStream.TryGetValue(track.Descriptor.Index, out var features) || features.Frames.FrameStartPts.Length == 0)
            {
                result.Add(new BaseSignalAudio(
                    grid.Count, packetBytes, Array.Empty<long>(), 0,
                    Array.Empty<float>(), Array.Empty<float>(), Array.Empty<float>(), Array.Empty<float>(), Array.Empty<float>()));
                continue;
            }

            var frames = features.Frames;
            result.Add(new BaseSignalAudio(
                grid.Count,
                packetBytes,
                frames.FrameStartPts,
                frames.FrameLengthPts,
                frames.RmsDb,
                frames.Peak,
                frames.ZeroCrossingRate,
                frames.BandEnergyDb,
                frames.SpectralFlux));
        }

        return result;
    }

    /// <summary>
    /// PTS が属するセグメント。範囲外（映像より後ろの音声など）は端へ寄せる。
    /// </summary>
    private static int ClampSegment(SegmentGrid grid, long pts)
    {
        var index = grid.IndexContaining(pts);
        if (index >= grid.Count) return grid.Count - 1;
        return index < 0 ? 0 : index;
    }

    /// <summary>ffprobe の <c>avg_frame_rate</c>（"240/1" 形式）を分子・分母へ。読めなければ 0。</summary>
    private static (int Numerator, int Denominator) ParseFrameRate(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return (0, 0);
        var separator = text.IndexOf('/');
        if (separator <= 0 || separator == text.Length - 1) return (0, 0);
        if (!int.TryParse(text.AsSpan(0, separator), NumberStyles.Integer, CultureInfo.InvariantCulture, out var numerator)) return (0, 0);
        if (!int.TryParse(text.AsSpan(separator + 1), NumberStyles.Integer, CultureInfo.InvariantCulture, out var denominator)) return (0, 0);
        if (numerator <= 0 || denominator <= 0) return (0, 0);
        return (numerator, denominator);
    }
}
