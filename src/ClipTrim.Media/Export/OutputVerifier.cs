using System.Buffers;
using System.Diagnostics;
using System.Globalization;
using System.Security.Cryptography;
using ClipTrim.Core;
using ClipTrim.Core.Time;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;
using Microsoft.Win32.SafeHandles;

namespace ClipTrim.Media.Export;

/// <summary>
/// 保存出力の検証（technical-spec §9、design §9）。
/// <para>
/// 物理格納の照合（ffprobe -ignore_editlist 1）と提示内容の照合（ffprobe 既定 = 編集情報適用）を
/// 別経路で行い、片方だけで「保存 sample を把握した」と判断しない（technical-spec §8 末尾）。
/// </para>
/// <para>
/// 音声は plan の意味に従い、物理保存する ordinal 列（priming があれば先頭に足す）と
/// 提示対象列（FirstOrdinal から Count 件）を別々に照合する。priming の非提示は
/// 提示列の先頭 PTS が「元PTS - 共通原点」であることで確認する。
/// </para>
/// </summary>
public sealed class OutputVerifier
{
    /// <summary>Detail に出す不一致内容の最大文字数。</summary>
    public const int MaxDetailLength = 480;

    private readonly MediaToolLocator _locator;
    private readonly ExportFfprobe _ffprobe;
    private readonly Dictionary<string, Task<FfprobeDocument>> _sourceProbeCache = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, Task<SourcePacketTable>> _sourcePacketCache = new(StringComparer.OrdinalIgnoreCase);
    private readonly object _cacheLock = new();
    private readonly object _toolLock = new();
    private MediaTool? _ffmpegTool;
    private string _toolVersion = string.Empty;

    public OutputVerifier(MediaToolLocator locator)
    {
        _locator = locator ?? throw new ArgumentNullException(nameof(locator));
        _ffprobe = new ExportFfprobe(locator);
    }

    /// <summary>検証に使ったツールの表示（レポートに埋める）。</summary>
    public string ToolVersion => _toolVersion;

    /// <summary>1クリップ分の出力を検証する。</summary>
    public async Task<VerificationReport> VerifyAsync(
        ExportPlan plan,
        ExportClip clip,
        string outputPath,
        VerificationLevel level,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(clip);
        ArgumentException.ThrowIfNullOrWhiteSpace(outputPath);
        await EnsureToolsAsync(cancellationToken).ConfigureAwait(false);

        var checks = new List<VerificationCheck>();
        if (!File.Exists(outputPath))
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.OutputExists, false, $"出力ファイルがありません: {outputPath}"));
            return BuildReport(level, checks);
        }

        Win32FileIdentity? outputIdentity = null;
        try
        {
            outputIdentity = Win32FileIdentityReader.Read(outputPath);
            checks.Add(new VerificationCheck(
                VerificationCheckCode.OutputExists,
                true,
                $"存在 size={outputIdentity.Size.ToString(CultureInfo.InvariantCulture)} volume={outputIdentity.VolumeSerial} fileId={outputIdentity.FileId}"));
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or MediaInputException)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.OutputExists, false, $"出力ファイルを開けません: {exception.Message}"));
            return BuildReport(level, checks);
        }

        checks.Add(BuildOutputIdentityCheck(plan, outputPath, outputIdentity));

        FfprobeDocument sourceProbe;
        SourcePacketTable sourceTable;
        try
        {
            sourceProbe = await GetSourceProbeAsync(plan.Source.CanonicalPath, cancellationToken).ConfigureAwait(false);
            sourceTable = await GetSourcePacketsAsync(plan.Source.CanonicalPath, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.PlanMatch, false, $"元動画を解析できません: {Truncate(exception.Message)}"));
            AddUnavailable(checks, "元動画の解析失敗", VerificationCheckCode.VideoPayload, VerificationCheckCode.AudioPayload, VerificationCheckCode.VideoTimestamps, VerificationCheckCode.AudioTimestamps, VerificationCheckCode.CodecConfig, VerificationCheckCode.GeometryAndColor, VerificationCheckCode.AudioFormat, VerificationCheckCode.BoundaryDecode, VerificationCheckCode.FrameCount, VerificationCheckCode.NoResidualFiles);
            return BuildReport(level, checks);
        }

        FfprobeDocument outputProbe;
        IReadOnlyList<ExportPacket> physicalPackets;
        IReadOnlyList<ExportPacket> presentedPackets;
        try
        {
            outputProbe = await _ffprobe.GetDocumentAsync(outputPath, cancellationToken).ConfigureAwait(false);
            physicalPackets = await _ffprobe.ReadPacketsAsync(outputPath, withDataHash: true, ignoreEditList: true, cancellationToken).ConfigureAwait(false);
            presentedPackets = await _ffprobe.ReadPacketsAsync(outputPath, withDataHash: false, ignoreEditList: false, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.PlanMatch, false, $"出力を解析できません: {Truncate(exception.Message)}"));
            AddUnavailable(checks, "出力の解析失敗", VerificationCheckCode.VideoPayload, VerificationCheckCode.AudioPayload, VerificationCheckCode.VideoTimestamps, VerificationCheckCode.AudioTimestamps, VerificationCheckCode.CodecConfig, VerificationCheckCode.GeometryAndColor, VerificationCheckCode.AudioFormat, VerificationCheckCode.BoundaryDecode, VerificationCheckCode.FrameCount, VerificationCheckCode.NoResidualFiles);
            return BuildReport(level, checks);
        }

        var outputVideo = outputProbe.PrimaryVideo;
        var physicalVideo = Filter(outputVideo, physicalPackets);
        var presentedVideo = Filter(outputVideo, presentedPackets);
        var outputAudio = outputProbe.AudioStreams;
        var physicalAudio = outputAudio.Select(stream => Filter(stream, physicalPackets)).ToList();
        var presentedAudio = outputAudio.Select(stream => Filter(stream, presentedPackets)).ToList();

        using var sourceHandle = TryOpenSourceHandle(plan.Source.CanonicalPath);

        checks.Add(BuildPlanMatchCheck(plan, clip, outputPath));
        checks.Add(BuildVideoPayloadCheck(clip, sourceTable, physicalVideo, sourceHandle));
        checks.Add(BuildAudioPayloadCheck(clip, sourceTable, physicalAudio, sourceHandle));
        checks.Add(BuildVideoTimestampCheck(clip, sourceTable, presentedVideo));
        checks.Add(BuildAudioTimestampCheck(clip, sourceProbe, sourceTable, presentedAudio));
        checks.Add(BuildCodecConfigCheck(clip, sourceProbe, outputProbe, plan.Source.CanonicalPath, outputPath));
        checks.Add(BuildGeometryAndColorCheck(sourceProbe, outputProbe));
        checks.Add(BuildAudioFormatCheck(clip, sourceProbe, outputProbe));
        checks.Add(await BuildBoundaryDecodeCheckAsync(clip, physicalVideo, presentedVideo, outputPath, cancellationToken).ConfigureAwait(false));
        checks.Add(await BuildFrameCountCheckAsync(clip, presentedVideo, outputPath, level, cancellationToken).ConfigureAwait(false));
        checks.Add(BuildNoResidualFilesCheck(clip, outputPath));

        if (level == VerificationLevel.Strong)
        {
            checks.Add(await BuildFullDecodeCheckAsync(clip, outputPath, cancellationToken).ConfigureAwait(false));
        }

        return BuildReport(level, checks);
    }

    /// <summary>
    /// plan を持たない出力の構造検証（出力先だけを指定された場合）。
    /// パケット照合はできないため合格にはしない。
    /// </summary>
    public async Task<VerificationReport> VerifyStructureAsync(
        string outputPath,
        VerificationLevel level,
        CancellationToken cancellationToken = default)
    {
        await EnsureToolsAsync(cancellationToken).ConfigureAwait(false);
        var checks = new List<VerificationCheck>();
        if (!File.Exists(outputPath))
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.OutputExists, false, $"出力ファイルがありません: {outputPath}"));
            return BuildReport(level, checks);
        }

        try
        {
            var identity = Win32FileIdentityReader.Read(outputPath);
            checks.Add(new VerificationCheck(VerificationCheckCode.OutputExists, true, $"存在 size={identity.Size}"));
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or MediaInputException)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.OutputExists, false, exception.Message));
            return BuildReport(level, checks);
        }

        FfprobeDocument outputProbe;
        IReadOnlyList<ExportPacket> physicalPackets;
        IReadOnlyList<ExportPacket> presentedPackets;
        try
        {
            outputProbe = await _ffprobe.GetDocumentAsync(outputPath, cancellationToken).ConfigureAwait(false);
            physicalPackets = await _ffprobe.ReadPacketsAsync(outputPath, withDataHash: false, ignoreEditList: true, cancellationToken).ConfigureAwait(false);
            presentedPackets = await _ffprobe.ReadPacketsAsync(outputPath, withDataHash: false, ignoreEditList: false, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.BoundaryDecode, false, $"出力を解析できません: {Truncate(exception.Message)}"));
            return BuildReport(level, checks);
        }

        var video = outputProbe.PrimaryVideo;
        var physicalVideo = Filter(video, physicalPackets);
        var presentedVideo = Filter(video, presentedPackets);
        checks.Add(new VerificationCheck(VerificationCheckCode.PlanMatch, false, "plan が指定されていないため、パケット照合は未実施です"));

        var firstKey = physicalVideo.Count > 0 && physicalVideo[0].IsKey;
        var decode = await RunFfmpegAsync(new[] { "-i", outputPath, "-frames:v", "1", "-f", "null", "-" }, cancellationToken).ConfigureAwait(false);
        var decodeErrors = decode.StandardErrorLines.Count;
        checks.Add(new VerificationCheck(
            VerificationCheckCode.BoundaryDecode,
            firstKey && decode.Succeeded && decodeErrors == 0,
            $"先頭キーフレーム={firstKey}、先頭単独復号エラー={decodeErrors}、フレーム数={presentedVideo.Count}",
            firstKey && decode.Succeeded && decodeErrors == 0 ? 0 : 1));

        if (level == VerificationLevel.Strong)
        {
            var full = await RunFfmpegAsync(new[] { "-i", outputPath, "-f", "null", "-" }, cancellationToken).ConfigureAwait(false);
            var errors = full.StandardErrorLines.Count;
            checks.Add(new VerificationCheck(VerificationCheckCode.FullDecode, full.Succeeded && errors == 0, $"全復号エラー={errors}", errors));
        }

        return BuildReport(level, checks);
    }

    private async Task EnsureToolsAsync(CancellationToken cancellationToken)
    {
        if (!string.IsNullOrEmpty(_toolVersion)) return;
        MediaTool ffmpeg;
        MediaTool ffprobe;
        try
        {
            ffmpeg = await _locator.ResolveAsync(MediaToolKind.Ffmpeg, cancellationToken).ConfigureAwait(false);
            ffprobe = await _ffprobe.ResolveAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            throw new VerificationToolException($"ffmpeg/ffprobe を解決できません: {exception.Message}", string.Empty, exception);
        }

        lock (_toolLock)
        {
            _ffmpegTool = ffmpeg;
            _toolVersion = $"ffmpeg {ffmpeg.Version} / ffprobe {ffprobe.Version}";
        }
    }

    private async Task<MediaTool> GetFfmpegAsync(CancellationToken cancellationToken)
    {
        if (_ffmpegTool is not null) return _ffmpegTool;
        var tool = await _locator.ResolveAsync(MediaToolKind.Ffmpeg, cancellationToken).ConfigureAwait(false);
        lock (_toolLock) _ffmpegTool = tool;
        return tool;
    }

    private async Task<FfprobeDocument> GetSourceProbeAsync(string sourcePath, CancellationToken cancellationToken)
    {
        Task<FfprobeDocument> task;
        lock (_cacheLock)
        {
            if (!_sourceProbeCache.TryGetValue(sourcePath, out task!))
            {
                task = _ffprobe.GetDocumentAsync(sourcePath, cancellationToken);
                _sourceProbeCache[sourcePath] = task;
            }
        }

        try
        {
            return await task.ConfigureAwait(false);
        }
        catch
        {
            lock (_cacheLock) _sourceProbeCache.Remove(sourcePath);
            throw;
        }
    }

    private async Task<SourcePacketTable> GetSourcePacketsAsync(string sourcePath, CancellationToken cancellationToken)
    {
        Task<SourcePacketTable> task;
        lock (_cacheLock)
        {
            if (!_sourcePacketCache.TryGetValue(sourcePath, out task!))
            {
                task = ReadSourcePacketsAsync(sourcePath, cancellationToken);
                _sourcePacketCache[sourcePath] = task;
            }
        }

        try
        {
            return await task.ConfigureAwait(false);
        }
        catch
        {
            lock (_cacheLock) _sourcePacketCache.Remove(sourcePath);
            throw;
        }
    }

    private async Task<SourcePacketTable> ReadSourcePacketsAsync(string sourcePath, CancellationToken cancellationToken)
    {
        var packets = await _ffprobe.ReadPacketsAsync(sourcePath, withDataHash: false, ignoreEditList: false, cancellationToken).ConfigureAwait(false);
        return new SourcePacketTable(packets);
    }

    private static List<ExportPacket> Filter(FfprobeStreamInfo? stream, IReadOnlyList<ExportPacket> packets) =>
        stream is null
            ? new List<ExportPacket>()
            : packets.Where(packet => packet.StreamIndex == stream.Index).ToList();

    private VerificationReport BuildReport(VerificationLevel level, List<VerificationCheck> checks) =>
        new(
            DateTimeOffset.Now,
            level,
            checks.Count > 0 && checks.All(check => check.Passed),
            checks,
            "ffmpeg/ffprobe",
            _toolVersion);

    private static void AddUnavailable(List<VerificationCheck> checks, string reason, params VerificationCheckCode[] codes)
    {
        foreach (var code in codes) checks.Add(new VerificationCheck(code, false, reason + "のため未実施"));
    }

    private static VerificationCheck BuildOutputIdentityCheck(ExportPlan plan, string outputPath, Win32FileIdentity? outputIdentity)
    {
        if (outputIdentity is null)
        {
            return new VerificationCheck(VerificationCheckCode.OutputIdentity, false, "出力のファイル実体を取得できません");
        }

        var samePath = string.Equals(
            Path.GetFullPath(outputPath),
            Path.GetFullPath(plan.Source.CanonicalPath),
            StringComparison.OrdinalIgnoreCase);
        var sameFile = string.Equals(outputIdentity.VolumeSerial, plan.Source.VolumeSerial, StringComparison.OrdinalIgnoreCase)
                       && string.Equals(outputIdentity.FileId, plan.Source.FileId, StringComparison.OrdinalIgnoreCase);
        var passed = !samePath && !sameFile;
        return new VerificationCheck(
            VerificationCheckCode.OutputIdentity,
            passed,
            passed
                ? $"出力と元動画は別実体 volume={outputIdentity.VolumeSerial} fileId={outputIdentity.FileId}"
                : "出力が元動画と同じ実体です");
    }

    private static VerificationCheck BuildPlanMatchCheck(ExportPlan plan, ExportClip clip, string outputPath)
    {
        var problems = new List<string>();
        if (clip.Video.Count != clip.VideoFrameCount)
        {
            problems.Add($"plan のフレーム数不一致 Video.Count={clip.Video.Count} VideoFrameCount={clip.VideoFrameCount}");
        }

        if (clip.VideoOutPtsExclusive <= clip.VideoInPts) problems.Add("plan の映像区間が空です");
        if (!string.IsNullOrEmpty(plan.PlanId) && !Guid.TryParse(plan.PlanId, out _)) problems.Add("PlanId が Guid ではありません");

        var fileName = Path.GetFileName(outputPath);
        var isPartial = fileName.Contains(".cliptrim-partial", StringComparison.OrdinalIgnoreCase);
        if (!isPartial && !string.Equals(fileName, clip.OutputFileName, StringComparison.OrdinalIgnoreCase))
        {
            problems.Add($"保存名が plan と一致しません plan={clip.OutputFileName} actual={fileName}");
        }

        foreach (var audio in clip.Audio)
        {
            if (audio.Count <= 0) problems.Add($"音声選択が空です stream={audio.StreamIndex}");
            if (audio.PrimingIsPresented) problems.Add("priming が提示対象になっています");
            if (audio.PrimingOrdinal >= 0 && audio.PrimingOrdinal != audio.FirstOrdinal - 1)
            {
                problems.Add($"priming ordinal が直前ではありません priming={audio.PrimingOrdinal} first={audio.FirstOrdinal}");
            }
        }

        return problems.Count == 0
            ? new VerificationCheck(VerificationCheckCode.PlanMatch, true, $"plan と出力の前提が一致 (映像{clip.VideoFrameCount}フレーム、音声{clip.Audio.Count}トラック)")
            : new VerificationCheck(VerificationCheckCode.PlanMatch, false, Truncate(string.Join(" / ", problems)), problems.Count);
    }

    private static VerificationCheck BuildVideoPayloadCheck(
        ExportClip clip,
        SourcePacketTable sourceTable,
        IReadOnlyList<ExportPacket> physicalVideo,
        SafeFileHandle? sourceHandle)
    {
        var expectedCount = clip.Video.Count;
        var mismatches = 0;
        var detail = new List<string>();
        if (physicalVideo.Count != expectedCount)
        {
            mismatches += Math.Abs(physicalVideo.Count - expectedCount);
            detail.Add($"パケット数不一致 期待={expectedCount} 出力={physicalVideo.Count}");
        }

        if (sourceHandle is null)
        {
            return new VerificationCheck(VerificationCheckCode.VideoPayload, false, "元動画を開けないため payload 照合ができません", 1);
        }

        var compared = Math.Min(physicalVideo.Count, expectedCount);
        for (var index = 0; index < compared; index++)
        {
            var source = sourceTable.TryGet(clip.Video.StreamIndex, clip.Video.FirstOrdinal + index);
            if (source is null)
            {
                mismatches++;
                if (detail.Count < 4) detail.Add($"source ordinal 欠落 ordinal={clip.Video.FirstOrdinal + index}");
                continue;
            }

            var output = physicalVideo[index];
            if (output.Size != source.Size || source.Position < 0)
            {
                mismatches++;
                if (detail.Count < 4) detail.Add($"不一致 ordinal={clip.Video.FirstOrdinal + index} 期待size={source.Size} 出力size={output.Size} pos={source.Position}");
                continue;
            }

            var expectedHash = TryHashPayload(sourceHandle, source);
            var actualHash = output.Sha256;
            if (expectedHash is null || !string.Equals(expectedHash, actualHash, StringComparison.OrdinalIgnoreCase))
            {
                mismatches++;
                if (detail.Count < 4) detail.Add($"hash不一致 ordinal={clip.Video.FirstOrdinal + index} 期待={ShortHash(expectedHash)} 出力={ShortHash(actualHash)}");
            }
        }

        return mismatches == 0
            ? new VerificationCheck(
                VerificationCheckCode.VideoPayload,
                true,
                $"映像 {compared} パケットの size/SHA-256 が元 ordinal {clip.Video.FirstOrdinal}..{clip.Video.FirstOrdinal + compared - 1} と一致（不一致0）")
            : new VerificationCheck(
                VerificationCheckCode.VideoPayload,
                false,
                Truncate($"映像 payload 不一致 {mismatches}件: " + string.Join(" / ", detail)),
                mismatches);
    }

    private static VerificationCheck BuildAudioPayloadCheck(
        ExportClip clip,
        SourcePacketTable sourceTable,
        IReadOnlyList<IReadOnlyList<ExportPacket>> physicalAudio,
        SafeFileHandle? sourceHandle)
    {
        if (clip.Audio.Count == 0)
        {
            return new VerificationCheck(VerificationCheckCode.AudioPayload, true, "音声トラックは保存対象に含まれていません");
        }

        if (sourceHandle is null)
        {
            return new VerificationCheck(VerificationCheckCode.AudioPayload, false, "元動画を開けないため payload 照合ができません", 1);
        }

        var mismatches = 0;
        var details = new List<string>();
        var comparedTotal = 0;
        for (var index = 0; index < clip.Audio.Count; index++)
        {
            var selection = clip.Audio[index];
            var outputPackets = index < physicalAudio.Count ? physicalAudio[index] : Array.Empty<ExportPacket>();
            var expectedOrdinals = new List<int>(selection.Count + 1);
            if (selection.PrimingOrdinal >= 0) expectedOrdinals.Add(selection.PrimingOrdinal);
            for (var i = 0; i < selection.Count; i++) expectedOrdinals.Add(selection.FirstOrdinal + i);

            var streamMismatches = 0;
            if (outputPackets.Count != expectedOrdinals.Count)
            {
                streamMismatches += Math.Abs(outputPackets.Count - expectedOrdinals.Count);
                details.Add($"stream{selection.StreamIndex} パケット数不一致 期待={expectedOrdinals.Count} 出力={outputPackets.Count}（priming={selection.PrimingOrdinal}）");
            }

            var compared = Math.Min(outputPackets.Count, expectedOrdinals.Count);
            for (var i = 0; i < compared; i++)
            {
                var ordinal = expectedOrdinals[i];
                var source = sourceTable.TryGet(selection.StreamIndex, ordinal);
                var output = outputPackets[i];
                if (source is null || source.Position < 0 || output.Size != source.Size)
                {
                    streamMismatches++;
                    if (details.Count < 4) details.Add($"stream{selection.StreamIndex} ordinal={ordinal} size不一致 期待={(source?.Size)} 出力={output.Size}");
                    continue;
                }

                var expectedHash = TryHashPayload(sourceHandle, source);
                if (expectedHash is null || !string.Equals(expectedHash, output.Sha256, StringComparison.OrdinalIgnoreCase))
                {
                    streamMismatches++;
                    if (details.Count < 4) details.Add($"stream{selection.StreamIndex} ordinal={ordinal} hash不一致");
                }
            }

            comparedTotal += compared;
            mismatches += streamMismatches;
            if (streamMismatches == 0)
            {
                details.Add($"stream{selection.StreamIndex} {expectedOrdinals.Count}件一致（提示{selection.Count}件 + priming{(selection.PrimingOrdinal >= 0 ? 1 : 0)}件）");
            }
        }

        return new VerificationCheck(
            VerificationCheckCode.AudioPayload,
            mismatches == 0,
            mismatches == 0
                ? Truncate($"音声 {comparedTotal} パケットの size/SHA-256 が保存対象 ordinal 列と一致（不一致0）: " + string.Join(" / ", details))
                : Truncate($"音声 payload 不一致 {mismatches}件: " + string.Join(" / ", details)),
            mismatches);
    }

    private static VerificationCheck BuildVideoTimestampCheck(
        ExportClip clip,
        SourcePacketTable sourceTable,
        IReadOnlyList<ExportPacket> presentedVideo)
    {
        if (presentedVideo.Count != clip.VideoFrameCount)
        {
            return new VerificationCheck(
                VerificationCheckCode.VideoTimestamps,
                false,
                $"映像パケット数不一致 期待={clip.VideoFrameCount} 出力={presentedVideo.Count}",
                Math.Abs(presentedVideo.Count - clip.VideoFrameCount));
        }

        var mismatches = 0;
        string? firstMismatch = null;
        for (var index = 0; index < presentedVideo.Count; index++)
        {
            var source = sourceTable.TryGet(clip.Video.StreamIndex, clip.Video.FirstOrdinal + index);
            if (source is null)
            {
                mismatches++;
                firstMismatch ??= $"source ordinal 欠落 ordinal={clip.Video.FirstOrdinal + index}";
                continue;
            }

            var expected = source.Pts - clip.VideoInPts;
            if (presentedVideo[index].Pts == expected) continue;
            mismatches++;
            firstMismatch ??= $"index={index} ordinal={clip.Video.FirstOrdinal + index} 期待PTS={expected} 出力PTS={presentedVideo[index].Pts} (元PTS={source.Pts}, 原点={clip.VideoInPts})";
        }

        var firstPts = presentedVideo.Count > 0 ? presentedVideo[0].Pts : 0;
        var lastEnd = presentedVideo.Count > 0 ? presentedVideo[^1].EndPts : 0;
        var expectedLength = clip.VideoOutPtsExclusive - clip.VideoInPts;
        var endMatches = lastEnd == expectedLength;
        if (!endMatches)
        {
            mismatches++;
            firstMismatch ??= $"終端が Sout と一致しません 期待={expectedLength} 出力={lastEnd}（終了境界フレームを含む可能性）";
        }

        return mismatches == 0
            ? new VerificationCheck(
                VerificationCheckCode.VideoTimestamps,
                true,
                $"映像 {presentedVideo.Count} フレームの PTS = 元PTS - {clip.VideoInPts}（不一致0、先頭={firstPts}、終端={lastEnd}=Sout-Sin、間隔維持）")
            : new VerificationCheck(
                VerificationCheckCode.VideoTimestamps,
                false,
                Truncate($"映像 PTS 不一致 {mismatches}件: {firstMismatch}"),
                mismatches);
    }

    private static VerificationCheck BuildAudioTimestampCheck(
        ExportClip clip,
        FfprobeDocument sourceProbe,
        SourcePacketTable sourceTable,
        IReadOnlyList<IReadOnlyList<ExportPacket>> presentedAudio)
    {
        if (clip.Audio.Count == 0)
        {
            return new VerificationCheck(VerificationCheckCode.AudioTimestamps, true, "音声トラックは保存対象に含まれていません");
        }

        var videoTimeBase = sourceProbe.PrimaryVideo!.TimeBase;
        var mismatches = 0;
        var details = new List<string>();
        var allPassed = true;
        for (var trackIndex = 0; trackIndex < clip.Audio.Count; trackIndex++)
        {
            var selection = clip.Audio[trackIndex];
            var sourceStream = sourceProbe.Streams.FirstOrDefault(stream => stream.Index == selection.StreamIndex);
            if (sourceStream is null)
            {
                allPassed = false;
                details.Add($"元動画に stream {selection.StreamIndex} がありません");
                mismatches++;
                continue;
            }

            var origin = MediaMath.Rescale(clip.VideoInPts, videoTimeBase, sourceStream.TimeBase);
            var packets = trackIndex < presentedAudio.Count ? presentedAudio[trackIndex] : Array.Empty<ExportPacket>();
            if (packets.Count != selection.Count)
            {
                allPassed = false;
                mismatches += Math.Abs(packets.Count - selection.Count);
                details.Add($"stream{selection.StreamIndex} 提示パケット数不一致 期待={selection.Count} 出力={packets.Count}");
                continue;
            }

            var streamMismatches = 0;
            string? firstMismatch = null;
            for (var index = 0; index < packets.Count; index++)
            {
                var source = sourceTable.TryGet(selection.StreamIndex, selection.FirstOrdinal + index);
                if (source is null)
                {
                    streamMismatches++;
                    firstMismatch ??= $"source ordinal 欠落 ordinal={selection.FirstOrdinal + index}";
                    continue;
                }

                var expected = source.Pts - origin;
                if (packets[index].Pts != expected)
                {
                    streamMismatches++;
                    firstMismatch ??= $"index={index} ordinal={selection.FirstOrdinal + index} 期待PTS={expected} 出力PTS={packets[index].Pts}";
                }
            }

            var videoEndInAudio = MediaMath.Rescale(clip.VideoOutPtsExclusive - clip.VideoInPts, videoTimeBase, sourceStream.TimeBase);
            var lastEnd = packets.Count > 0 ? packets[^1].EndPts : 0;
            var trailing = lastEnd - videoEndInAudio;
            var leadingHidden = 0;
            var firstSource = sourceTable.TryGet(selection.StreamIndex, selection.FirstOrdinal);
            if (firstSource is not null) leadingHidden = (int)(origin - firstSource.Pts);

            if (trailing >= 1024)
            {
                streamMismatches++;
                allPassed = false;
                details.Add($"stream{selection.StreamIndex} 末尾追加が許容超過 trailing={trailing} samples");
            }

            if (streamMismatches == 0)
            {
                details.Add($"stream{selection.StreamIndex} 提示PTS=元PTS-{origin}（不一致0、先頭={packets[0].Pts}、先行サンプル非提示={leadingHidden}、末尾追加={trailing}<1024）");
            }
            else
            {
                allPassed = false;
                details.Add($"stream{selection.StreamIndex} PTS不一致 {streamMismatches}件: {firstMismatch}");
            }

            mismatches += streamMismatches;
        }

        return new VerificationCheck(
            VerificationCheckCode.AudioTimestamps,
            allPassed,
            allPassed
                ? Truncate("音声の提示PTSが共通原点で一致、A/V相対差維持、累積ずれ0、AAC先行サンプルは非提示: " + string.Join(" / ", details))
                : Truncate("音声 PTS 不一致: " + string.Join(" / ", details)),
            mismatches);
    }

    private static VerificationCheck BuildCodecConfigCheck(
        ExportClip clip,
        FfprobeDocument sourceProbe,
        FfprobeDocument outputProbe,
        string sourcePath,
        string outputPath)
    {
        var mismatches = 0;
        var details = new List<string>();
        var sourceVideo = sourceProbe.PrimaryVideo;
        var outputVideo = outputProbe.PrimaryVideo;
        if (sourceVideo is null || outputVideo is null)
        {
            return new VerificationCheck(VerificationCheckCode.CodecConfig, false, "映像ストリームが見つかりません", 1);
        }

        CompareText("video codec", sourceVideo.CodecName, outputVideo.CodecName);
        CompareText("video codec_tag", sourceVideo.CodecTagString, outputVideo.CodecTagString);
        CompareText("video profile", sourceVideo.Profile, outputVideo.Profile);
        CompareText("video level", sourceVideo.Level?.ToString(CultureInfo.InvariantCulture) ?? string.Empty, outputVideo.Level?.ToString(CultureInfo.InvariantCulture) ?? string.Empty);
        CompareText("video extradata_size", sourceVideo.ExtradataSize.ToString(CultureInfo.InvariantCulture), outputVideo.ExtradataSize.ToString(CultureInfo.InvariantCulture));

        var outputAudio = outputProbe.AudioStreams;
        for (var index = 0; index < clip.Audio.Count && index < outputAudio.Count; index++)
        {
            var selection = clip.Audio[index];
            var sourceAudio = sourceProbe.Streams.FirstOrDefault(stream => stream.Index == selection.StreamIndex);
            if (sourceAudio is null)
            {
                mismatches++;
                details.Add($"音声 stream {selection.StreamIndex} が元動画にありません");
                continue;
            }

            CompareText($"audio{selection.StreamIndex} codec", sourceAudio.CodecName, outputAudio[index].CodecName);
            CompareText($"audio{selection.StreamIndex} codec_tag", sourceAudio.CodecTagString, outputAudio[index].CodecTagString);
            CompareText($"audio{selection.StreamIndex} profile", sourceAudio.Profile, outputAudio[index].Profile);
            CompareText($"audio{selection.StreamIndex} extradata_size", sourceAudio.ExtradataSize.ToString(CultureInfo.InvariantCulture), outputAudio[index].ExtradataSize.ToString(CultureInfo.InvariantCulture));
        }

        CompareCodecConfigBoxes(sourcePath, outputPath);

        return mismatches == 0
            ? new VerificationCheck(VerificationCheckCode.CodecConfig, true, "codec・codec_tag・profile・extradata、および hvcC / esds の実バイト列を維持")
            : new VerificationCheck(VerificationCheckCode.CodecConfig, false, Truncate(string.Join(" / ", details)), mismatches);

        void CompareText(string name, string expected, string actual)
        {
            if (string.Equals(expected, actual, StringComparison.Ordinal)) return;
            mismatches++;
            details.Add($"{name}: 元={expected} 出力={actual}");
        }

        // ffprobe では extradata のバイト列を取得できないため、MP4 の stsd から直接読んで比較する
        // （technical-spec §6「codec config を維持」の最終確認）。
        void CompareCodecConfigBoxes(string source, string output)
        {
            var sourceConfig = Mp4CodecConfigReader.TryRead(source);
            var outputConfig = Mp4CodecConfigReader.TryRead(output);
            if (sourceConfig is null || outputConfig is null)
            {
                mismatches++;
                details.Add("MP4 の codec config ボックスを読めません");
                return;
            }

            var before = mismatches;
            CompareConfig("video", sourceConfig.Videos.FirstOrDefault(), outputConfig.Videos.FirstOrDefault());
            for (var index = 0; index < clip.Audio.Count; index++)
            {
                CompareConfig(
                    $"audio{clip.Audio[index].StreamIndex}",
                    index < sourceConfig.Audios.Count ? sourceConfig.Audios[index] : null,
                    index < outputConfig.Audios.Count ? outputConfig.Audios[index] : null);
            }

            if (mismatches == before)
            {
                var videoBytes = sourceConfig.Videos.FirstOrDefault()?.ConfigSize ?? 0;
                var audioBytes = sourceConfig.Audios.FirstOrDefault()?.ConfigSize ?? 0;
                details.Add($"codec config ボックス一致（video {videoBytes} bytes / audio {audioBytes} bytes）");
            }
        }

        void CompareConfig(string name, Mp4CodecConfig? expected, Mp4CodecConfig? actual)
        {
            if (expected is null || actual is null)
            {
                mismatches++;
                details.Add($"{name} codec config がありません（元={(expected is null ? "なし" : expected.Format)} 出力={(actual is null ? "なし" : actual.Format)}）");
                return;
            }

            if (!string.Equals(expected.Format, actual.Format, StringComparison.Ordinal))
            {
                mismatches++;
                details.Add($"{name} 形式: 元={expected.Format} 出力={actual.Format}");
            }

            if (!expected.ConfigBytes.AsSpan().SequenceEqual(actual.ConfigBytes))
            {
                mismatches++;
                details.Add($"{name} config バイト不一致 元={expected.ConfigSize} bytes 出力={actual.ConfigSize} bytes");
            }
        }
    }

    private static VerificationCheck BuildGeometryAndColorCheck(FfprobeDocument sourceProbe, FfprobeDocument outputProbe)
    {
        var sourceVideo = sourceProbe.PrimaryVideo;
        var outputVideo = outputProbe.PrimaryVideo;
        if (sourceVideo is null || outputVideo is null)
        {
            return new VerificationCheck(VerificationCheckCode.GeometryAndColor, false, "映像ストリームが見つかりません", 1);
        }

        var mismatches = 0;
        var details = new List<string>();
        CompareText("width", sourceVideo.Width.ToString(CultureInfo.InvariantCulture), outputVideo.Width.ToString(CultureInfo.InvariantCulture));
        CompareText("height", sourceVideo.Height.ToString(CultureInfo.InvariantCulture), outputVideo.Height.ToString(CultureInfo.InvariantCulture));
        CompareText("coded_width", sourceVideo.CodedWidth.ToString(CultureInfo.InvariantCulture), outputVideo.CodedWidth.ToString(CultureInfo.InvariantCulture));
        CompareText("coded_height", sourceVideo.CodedHeight.ToString(CultureInfo.InvariantCulture), outputVideo.CodedHeight.ToString(CultureInfo.InvariantCulture));
        CompareText("pix_fmt", sourceVideo.PixelFormat, outputVideo.PixelFormat);
        CompareText("color_range", sourceVideo.ColorRange, outputVideo.ColorRange);
        CompareText("color_space", sourceVideo.ColorSpace, outputVideo.ColorSpace);
        CompareText("color_transfer", sourceVideo.ColorTransfer, outputVideo.ColorTransfer);
        CompareText("color_primaries", sourceVideo.ColorPrimaries, outputVideo.ColorPrimaries);
        CompareText("sar", sourceVideo.SampleAspectRatio, outputVideo.SampleAspectRatio);
        CompareText("dar", sourceVideo.DisplayAspectRatio, outputVideo.DisplayAspectRatio);
        if (!string.IsNullOrEmpty(sourceVideo.AverageFrameRate))
        {
            CompareText("avg_frame_rate", sourceVideo.AverageFrameRate, outputVideo.AverageFrameRate);
        }

        return mismatches == 0
            ? new VerificationCheck(VerificationCheckCode.GeometryAndColor, true, $"{outputVideo.Width}x{outputVideo.Height} {outputVideo.PixelFormat} {outputVideo.ColorSpace}/{outputVideo.ColorPrimaries}/{outputVideo.ColorRange} sar={outputVideo.SampleAspectRatio} を維持")
            : new VerificationCheck(VerificationCheckCode.GeometryAndColor, false, Truncate(string.Join(" / ", details)), mismatches);

        void CompareText(string name, string expected, string actual)
        {
            if (string.Equals(expected, actual, StringComparison.Ordinal)) return;
            mismatches++;
            details.Add($"{name}: 元={expected} 出力={actual}");
        }
    }

    private static VerificationCheck BuildAudioFormatCheck(ExportClip clip, FfprobeDocument sourceProbe, FfprobeDocument outputProbe)
    {
        if (clip.Audio.Count == 0)
        {
            return new VerificationCheck(VerificationCheckCode.AudioFormat, true, "音声トラックは保存対象に含まれていません");
        }

        var outputAudio = outputProbe.AudioStreams;
        var mismatches = 0;
        var details = new List<string>();
        for (var index = 0; index < clip.Audio.Count; index++)
        {
            var selection = clip.Audio[index];
            var sourceAudio = sourceProbe.Streams.FirstOrDefault(stream => stream.Index == selection.StreamIndex);
            if (sourceAudio is null || index >= outputAudio.Count)
            {
                mismatches++;
                details.Add($"音声 stream {selection.StreamIndex} の対応が取れません");
                continue;
            }

            CompareInt("sample_rate", sourceAudio.SampleRate, outputAudio[index].SampleRate);
            CompareInt("channels", sourceAudio.Channels, outputAudio[index].Channels);
            CompareText("channel_layout", sourceAudio.ChannelLayout, outputAudio[index].ChannelLayout);
        }

        return mismatches == 0
            ? new VerificationCheck(VerificationCheckCode.AudioFormat, true, "音声の sample_rate・channels・channel_layout を維持")
            : new VerificationCheck(VerificationCheckCode.AudioFormat, false, Truncate(string.Join(" / ", details)), mismatches);

        void CompareInt(string name, int expected, int actual)
        {
            if (expected == actual) return;
            mismatches++;
            details.Add($"{name}: 元={expected} 出力={actual}");
        }

        void CompareText(string name, string expected, string actual)
        {
            if (string.Equals(expected, actual, StringComparison.Ordinal)) return;
            mismatches++;
            details.Add($"{name}: 元={expected} 出力={actual}");
        }
    }

    private async Task<VerificationCheck> BuildBoundaryDecodeCheckAsync(
        ExportClip clip,
        IReadOnlyList<ExportPacket> physicalVideo,
        IReadOnlyList<ExportPacket> presentedVideo,
        string outputPath,
        CancellationToken cancellationToken)
    {
        var firstKey = physicalVideo.Count > 0 && physicalVideo[0].IsKey;
        var timer = Stopwatch.StartNew();
        ExportProcessResult? decode = null;
        try
        {
            decode = await RunFfmpegAsync(new[] { "-i", outputPath, "-frames:v", "1", "-f", "null", "-" }, cancellationToken).ConfigureAwait(false);
        }
        catch (VerificationToolException exception)
        {
            return new VerificationCheck(VerificationCheckCode.BoundaryDecode, false, Truncate($"先頭単独復号を実行できません: {exception.Message}"), 1);
        }

        timer.Stop();
        var decodeErrors = decode?.StandardErrorLines.Count ?? 1;
        var expectedLength = clip.VideoOutPtsExclusive - clip.VideoInPts;
        var lastEnd = presentedVideo.Count > 0 ? presentedVideo[^1].EndPts : 0;
        var endMatches = lastEnd == expectedLength;
        var passed = firstKey && decode is { Succeeded: true } && decodeErrors == 0 && endMatches;
        return new VerificationCheck(
            VerificationCheckCode.BoundaryDecode,
            passed,
            $"先頭キーフレーム={firstKey}、先頭単独復号={decodeErrors}エラー（{timer.ElapsedMilliseconds}ms）、終端={lastEnd}ticks（期待={expectedLength}、終了境界フレームを含まない={endMatches}）",
            passed ? 0 : 1);
    }

    private async Task<VerificationCheck> BuildFrameCountCheckAsync(
        ExportClip clip,
        IReadOnlyList<ExportPacket> presentedVideo,
        string outputPath,
        VerificationLevel level,
        CancellationToken cancellationToken)
    {
        var expected = clip.VideoFrameCount;
        if (level == VerificationLevel.Strong)
        {
            try
            {
                var decoded = await _ffprobe.CountDecodedVideoFramesAsync(outputPath, cancellationToken).ConfigureAwait(false);
                var passed = decoded == expected;
                return new VerificationCheck(
                    VerificationCheckCode.FrameCount,
                    passed,
                    passed ? $"復号フレーム数={decoded}（期待{expected}）" : $"復号フレーム数不一致 期待={expected} 実際={decoded}",
                    passed ? 0 : Math.Abs(decoded - expected));
            }
            catch (OperationCanceledException)
            {
                throw;
            }
            catch (Exception exception)
            {
                return new VerificationCheck(VerificationCheckCode.FrameCount, false, Truncate($"復号フレーム数を計測できません: {exception.Message}"), 1);
            }
        }

        var count = presentedVideo.Count;
        var passedStandard = count == expected;
        return new VerificationCheck(
            VerificationCheckCode.FrameCount,
            passedStandard,
            passedStandard ? $"映像パケット数={count}（期待{expected}）" : $"映像パケット数不一致 期待={expected} 実際={count}",
            passedStandard ? 0 : Math.Abs(count - expected));
    }

    private async Task<VerificationCheck> BuildFullDecodeCheckAsync(
        ExportClip clip,
        string outputPath,
        CancellationToken cancellationToken)
    {
        var timer = Stopwatch.StartNew();
        ExportProcessResult result;
        try
        {
            result = await RunFfmpegAsync(new[] { "-i", outputPath, "-f", "null", "-" }, cancellationToken).ConfigureAwait(false);
        }
        catch (VerificationToolException exception)
        {
            return new VerificationCheck(VerificationCheckCode.FullDecode, false, Truncate($"全復号を実行できません: {exception.Message}"), 1);
        }

        timer.Stop();
        var errors = result.StandardErrorLines.Count;
        var passed = result.Succeeded && errors == 0;
        var detail = passed
            ? $"全復号 {clip.VideoFrameCount} フレーム、エラー0（{timer.Elapsed.TotalSeconds:F2}秒）"
            : $"全復号エラー {errors}件 exit={result.ExitCode}: " + Truncate(string.Join(" / ", result.StandardErrorLines.Take(3)));
        return new VerificationCheck(VerificationCheckCode.FullDecode, passed, detail, errors);
    }

    private static VerificationCheck BuildNoResidualFilesCheck(ExportClip clip, string outputPath)
    {
        try
        {
            var directory = Path.GetDirectoryName(Path.GetFullPath(outputPath));
            if (string.IsNullOrEmpty(directory) || !Directory.Exists(directory))
            {
                return new VerificationCheck(VerificationCheckCode.NoResidualFiles, true, "出力先に残骸はありません");
            }

            var rangeTag = clip.RangeId.ToString("N");
            var residuals = Directory.EnumerateFiles(directory, "*cliptrim-partial*")
                .Where(path => !string.Equals(Path.GetFullPath(path), Path.GetFullPath(outputPath), StringComparison.OrdinalIgnoreCase))
                .Where(path => Path.GetFileName(path).Contains(rangeTag, StringComparison.OrdinalIgnoreCase))
                .ToList();
            return residuals.Count == 0
                ? new VerificationCheck(VerificationCheckCode.NoResidualFiles, true, "同じ範囲の残骸 partial はありません")
                : new VerificationCheck(VerificationCheckCode.NoResidualFiles, false, Truncate("残骸 partial: " + string.Join(", ", residuals.Select(Path.GetFileName))), residuals.Count);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return new VerificationCheck(VerificationCheckCode.NoResidualFiles, false, $"残骸を確認できません: {exception.Message}", 1);
        }
    }

    private async Task<ExportProcessResult> RunFfmpegAsync(IReadOnlyList<string> tailArguments, CancellationToken cancellationToken)
    {
        var ffmpeg = await GetFfmpegAsync(cancellationToken).ConfigureAwait(false);
        var arguments = new List<string> { "-hide_banner", "-nostdin", "-v", "error" };
        arguments.AddRange(tailArguments);
        try
        {
            var result = await ExportProcess.RunAsync(ffmpeg.ExecutablePath, arguments, cancellationToken: cancellationToken).ConfigureAwait(false);
            if (result.Canceled) throw new OperationCanceledException(cancellationToken);
            return result;
        }
        catch (MediaToolException exception)
        {
            throw new VerificationToolException(exception.Message, exception.StandardError ?? string.Empty, exception);
        }
    }

    private static SafeFileHandle? TryOpenSourceHandle(string path)
    {
        try
        {
            return File.OpenHandle(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    private static string? TryHashPayload(SafeFileHandle handle, ExportPacket packet)
    {
        if (packet.Position < 0 || packet.Size <= 0) return null;
        var buffer = ArrayPool<byte>.Shared.Rent(packet.Size);
        try
        {
            var filled = 0;
            while (filled < packet.Size)
            {
                var read = RandomAccess.Read(handle, buffer.AsSpan(filled, packet.Size - filled), packet.Position + filled);
                if (read <= 0) return null;
                filled += read;
            }

            return Convert.ToHexString(SHA256.HashData(buffer.AsSpan(0, packet.Size))).ToLowerInvariant();
        }
        catch (IOException)
        {
            return null;
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }

    private static string ShortHash(string? hash) =>
        string.IsNullOrEmpty(hash) ? "(なし)" : hash.Length <= 16 ? hash : hash[..16] + "...";

    private static string Truncate(string text) =>
        text.Length <= MaxDetailLength ? text : text[..MaxDetailLength] + "...";
}
