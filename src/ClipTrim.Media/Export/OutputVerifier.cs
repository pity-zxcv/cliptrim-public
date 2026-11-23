using System.Diagnostics;
using System.Globalization;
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

    /// <summary>
    /// 元動画の probe 結果の控え。パスだけで鍵にすると、同じパスに別録画が上書きされたときに
    /// 古い結果を照合してしまうので、ファイル実体（volume serial / file id / サイズ / 更新時刻）も鍵にする。
    /// 上限を超えると最も古いものから外す（録画キューで何十本も連続保存しても永遠に保持しない）。
    /// </summary>
    private readonly SourceEntityCache<FfprobeDocument> _sourceProbeCache = new();

    /// <inheritdoc cref="_sourceProbeCache"/>
    private readonly SourceEntityCache<SourcePacketTable> _sourcePacketCache = new();

    private readonly object _cacheLock = new();
    private readonly object _toolLock = new();
    private MediaTool? _ffmpegTool;
    private string _toolVersion = string.Empty;
    private IReadOnlyList<VerificationPhaseTiming> _lastTimings = Array.Empty<VerificationPhaseTiming>();
    private long _lastElapsedMilliseconds;

    public OutputVerifier(MediaToolLocator locator)
        : this(locator, forceFfprobePacketRead: false)
    {
    }

    /// <summary>
    /// <paramref name="forceFfprobePacketRead"/> を true にすると、元動画のパケット列を
    /// moov のサンプル表から読む高速経路を使わず ffprobe -show_packets で読む。
    /// 2 つの経路が同じ判定になることを試験で確認するために公開している。
    /// </summary>
    public OutputVerifier(MediaToolLocator locator, bool forceFfprobePacketRead)
    {
        _locator = locator ?? throw new ArgumentNullException(nameof(locator));
        _ffprobe = new ExportFfprobe(locator);
        ForceFfprobePacketRead = forceFfprobePacketRead;
    }

    /// <summary>元動画のパケット列を ffprobe 経路で読む設定か。</summary>
    public bool ForceFfprobePacketRead { get; }

    /// <summary>検証に使ったツールの表示（レポートに埋める）。</summary>
    public string ToolVersion => _toolVersion;

    /// <summary>
    /// 直近の <see cref="VerifyAsync"/> の段階別所要（ミリ秒）。合否の判定には使わない。
    /// 保存・検証の時間を別計測して記録するための実測値で、並列に走った段階は
    /// それぞれの開始から完了までを測るため合計は壁時計と一致しない（"合計" を別に持つ）。
    /// </summary>
    public IReadOnlyList<VerificationPhaseTiming> LastPhaseTimings => _lastTimings;

    /// <summary>直近の <see cref="VerifyAsync"/> の壁時計（ミリ秒）。</summary>
    public long LastElapsedMilliseconds => _lastElapsedMilliseconds;

    /// <summary>
    /// 直近に元動画のパケット列をどこから読んだか（診断用）。
    /// "mp4-sample-table" は moov のサンプル表、"ffprobe" は ffprobe -show_packets 経路。
    /// </summary>
    public string LastSourcePacketSource { get; private set; } = string.Empty;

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
        var timings = new VerificationTimings();
        var checks = new List<VerificationCheck>();
        var totalTimer = Stopwatch.StartNew();
        try
        {
            return await VerifyCoreAsync(plan, clip, outputPath, level, checks, timings, cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            totalTimer.Stop();
            _lastElapsedMilliseconds = totalTimer.ElapsedMilliseconds;
            var items = timings.Items.ToList();
            items.Add(new VerificationPhaseTiming("合計", _lastElapsedMilliseconds));
            _lastTimings = items;
        }
    }

    /// <summary>
    /// 検証の本体。段階別の所要を測るため <see cref="VerifyAsync"/> から分けている。
    /// <para>
    /// 独立的な解析（元動画の probe とパケット列、出力の probe、物理パケット、提示パケット）は
    /// 同時に走らせる。プロセス起動と ffprobe の待ち時間が直列に積み上がっていたため。
    /// payload の照合（重い）と先頭単独復号 / 全復号も同時に走らせる。
    /// </para>
    /// </summary>
    private async Task<VerificationReport> VerifyCoreAsync(
        ExportPlan plan,
        ExportClip clip,
        string outputPath,
        VerificationLevel level,
        List<VerificationCheck> checks,
        VerificationTimings timings,
        CancellationToken cancellationToken)
    {
        await timings.MeasureAsync("ツール解決", () => EnsureToolsAsync(cancellationToken)).ConfigureAwait(false);

        if (!File.Exists(outputPath))
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.OutputExists, false, $"出力ファイルがありません: {outputPath}"));
            return BuildReport(level, checks);
        }

        Win32FileIdentity? outputIdentity = null;
        try
        {
            outputIdentity = timings.Measure("出力のファイル実体", () => Win32FileIdentityReader.Read(outputPath));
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

        // 元動画と出力の解析は互いに独立なので同時に走らせる。
        var sourceProbeTask = timings.MeasureAsync("元動画の解析", () => GetSourceProbeAsync(plan.Source.CanonicalPath, cancellationToken));
        var sourcePacketsTask = timings.MeasureAsync("元動画のパケット列", async () =>
        {
            // サンプル表の採用可否を probe（nb_frames / time_base）と突き合わせて決める
            var probe = await sourceProbeTask.ConfigureAwait(false);
            return await GetSourcePacketsAsync(plan.Source.CanonicalPath, probe, cancellationToken).ConfigureAwait(false);
        });
        var outputProbeTask = timings.MeasureAsync("出力の解析", () => _ffprobe.GetDocumentAsync(outputPath, cancellationToken));
        var outputPhysicalTask = timings.MeasureAsync("出力の物理パケット", () => _ffprobe.ReadPacketsAsync(outputPath, withDataHash: false, ignoreEditList: true, cancellationToken));
        var outputPresentedTask = timings.MeasureAsync("出力の提示パケット", () => _ffprobe.ReadPacketsAsync(outputPath, withDataHash: false, ignoreEditList: false, cancellationToken));

        FfprobeDocument? sourceProbe = null;
        SourcePacketTable? sourceTable = null;
        Exception? sourceFailure = null;
        try
        {
            sourceProbe = await sourceProbeTask.ConfigureAwait(false);
            sourceTable = await sourcePacketsTask.ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            sourceFailure = exception;
        }

        FfprobeDocument? outputProbe = null;
        IReadOnlyList<ExportPacket>? physicalPackets = null;
        IReadOnlyList<ExportPacket>? presentedPackets = null;
        Exception? outputFailure = null;
        try
        {
            outputProbe = await outputProbeTask.ConfigureAwait(false);
            physicalPackets = await outputPhysicalTask.ConfigureAwait(false);
            presentedPackets = await outputPresentedTask.ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception exception)
        {
            outputFailure = exception;
        }

        if (sourceFailure is not null)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.PlanMatch, false, $"元動画を解析できません: {Truncate(sourceFailure.Message)}"));
            AddUnavailable(checks, "元動画の解析失敗", VerificationCheckCode.VideoPayload, VerificationCheckCode.AudioPayload, VerificationCheckCode.VideoTimestamps, VerificationCheckCode.AudioTimestamps, VerificationCheckCode.CodecConfig, VerificationCheckCode.GeometryAndColor, VerificationCheckCode.AudioFormat, VerificationCheckCode.BoundaryDecode, VerificationCheckCode.FrameCount, VerificationCheckCode.NoResidualFiles);
            return BuildReport(level, checks);
        }

        if (outputFailure is not null)
        {
            checks.Add(new VerificationCheck(VerificationCheckCode.PlanMatch, false, $"出力を解析できません: {Truncate(outputFailure.Message)}"));
            AddUnavailable(checks, "出力の解析失敗", VerificationCheckCode.VideoPayload, VerificationCheckCode.AudioPayload, VerificationCheckCode.VideoTimestamps, VerificationCheckCode.AudioTimestamps, VerificationCheckCode.CodecConfig, VerificationCheckCode.GeometryAndColor, VerificationCheckCode.AudioFormat, VerificationCheckCode.BoundaryDecode, VerificationCheckCode.FrameCount, VerificationCheckCode.NoResidualFiles);
            return BuildReport(level, checks);
        }

        var outputVideo = outputProbe!.PrimaryVideo;
        var physicalVideo = Filter(outputVideo, physicalPackets!);
        var presentedVideo = Filter(outputVideo, presentedPackets!);
        var outputAudio = outputProbe.AudioStreams;
        var physicalAudio = outputAudio.Select(stream => Filter(stream, physicalPackets!)).ToList();
        var presentedAudio = outputAudio.Select(stream => Filter(stream, presentedPackets!)).ToList();

        using var sourceHandle = TryOpenReadHandle(plan.Source.CanonicalPath);
        using var outputHandle = TryOpenReadHandle(outputPath);

        // 復号は出力だけに依存するので先に始め、payload 照合の待ち時間に重ねる。
        // Strong は全復号 1 回で「エラー0」「フレーム数」「先頭単独復号」をまとめて判定する
        // （フレーム数のために ffprobe -count_frames でもう一度全復号していたのを廃止）。
        Task<DecodeRunOutcome>? decodeTask = null;
        if (level == VerificationLevel.Strong)
        {
            decodeTask = timings.MeasureAsync("全復号", () => RunFullDecodeAsync(outputPath, cancellationToken));
        }
        else
        {
            decodeTask = timings.MeasureAsync("先頭単独復号", () => RunFfmpegRawAsync(new[] { "-i", outputPath, "-frames:v", "1", "-f", "null", "-" }, cancellationToken));
        }

        checks.Add(BuildPlanMatchCheck(plan, clip, outputPath));

        var videoPayloadTask = timings.MeasureAsync(
            "映像 payload 照合",
            () => BuildVideoPayloadCheckAsync(clip, sourceTable!, physicalVideo, sourceHandle, outputHandle));
        var audioPayloadTask = timings.MeasureAsync(
            "音声 payload 照合",
            () => BuildAudioPayloadCheckAsync(clip, sourceTable!, physicalAudio, sourceHandle, outputHandle));

        // payload 照合（重い）を走らせている間に、時刻・設定の照合（軽い）を済ませる。
        var structuralTimer = Stopwatch.StartNew();
        var structural = new List<VerificationCheck>
        {
            BuildVideoTimestampCheck(clip, sourceTable!, presentedVideo),
            BuildAudioTimestampCheck(clip, sourceProbe!, sourceTable!, presentedAudio),
            BuildCodecConfigCheck(clip, sourceProbe!, outputProbe, plan.Source.CanonicalPath, outputPath),
            BuildGeometryAndColorCheck(sourceProbe!, outputProbe),
            BuildAudioFormatCheck(clip, sourceProbe!, outputProbe),
        };
        timings.Record("時刻・設定の照合", structuralTimer.Elapsed.TotalMilliseconds);

        checks.Add(await videoPayloadTask.ConfigureAwait(false));
        checks.Add(await audioPayloadTask.ConfigureAwait(false));
        checks.AddRange(structural);

        var decode = await decodeTask.ConfigureAwait(false);
        checks.Add(BuildBoundaryDecodeCheck(clip, physicalVideo, presentedVideo, decode, level));
        checks.Add(BuildFrameCountCheck(clip, presentedVideo, level, decode));
        checks.Add(BuildNoResidualFilesCheck(clip, outputPath));
        if (level == VerificationLevel.Strong)
        {
            checks.Add(BuildFullDecodeCheck(clip, decode));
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
        var identity = Win32FileIdentityReader.TryRead(sourcePath);
        Task<FfprobeDocument> task;
        lock (_cacheLock)
        {
            if (identity is not null && _sourceProbeCache.TryGet(sourcePath, identity, out var cached))
            {
                task = cached;
            }
            else
            {
                task = _ffprobe.GetDocumentAsync(sourcePath, cancellationToken);
                if (identity is not null) _sourceProbeCache.Set(sourcePath, identity, task);
                else _sourceProbeCache.Remove(sourcePath);
            }
        }

        try
        {
            return await task.ConfigureAwait(false);
        }
        catch
        {
            lock (_cacheLock) _sourceProbeCache.RemoveIfCurrent(sourcePath, task);
            throw;
        }
    }

    private async Task<SourcePacketTable> GetSourcePacketsAsync(string sourcePath, FfprobeDocument probe, CancellationToken cancellationToken)
    {
        var identity = Win32FileIdentityReader.TryRead(sourcePath);
        Task<SourcePacketTable> task;
        lock (_cacheLock)
        {
            if (identity is not null && _sourcePacketCache.TryGet(sourcePath, identity, out var cached))
            {
                task = cached;
            }
            else
            {
                task = ReadSourcePacketsAsync(sourcePath, probe, cancellationToken);
                if (identity is not null) _sourcePacketCache.Set(sourcePath, identity, task);
                else _sourcePacketCache.Remove(sourcePath);
            }
        }

        try
        {
            return await task.ConfigureAwait(false);
        }
        catch
        {
            lock (_cacheLock) _sourcePacketCache.RemoveIfCurrent(sourcePath, task);
            throw;
        }
    }

    /// <summary>
    /// 元動画のパケット列。MP4 は moov のサンプル表から直接読む（ffprobe -show_packets は
    /// 全 payload を read するため 2.38GB の素材で 1 秒近くかかる）。
    /// サンプル表を使えない・probe と整合しない場合は ffprobe 経路へ戻す。
    /// </summary>
    private async Task<SourcePacketTable> ReadSourcePacketsAsync(string sourcePath, FfprobeDocument probe, CancellationToken cancellationToken)
    {
        var fromMp4 = ForceFfprobePacketRead
            ? null
            : await Task.Run(() => TryReadSourcePacketsFromMp4(sourcePath, probe), cancellationToken).ConfigureAwait(false);
        if (fromMp4 is not null)
        {
            LastSourcePacketSource = "mp4-sample-table";
            return fromMp4;
        }

        LastSourcePacketSource = "ffprobe";
        var packets = await _ffprobe.ReadPacketsAsync(sourcePath, withDataHash: false, ignoreEditList: false, cancellationToken).ConfigureAwait(false);
        return new SourcePacketTable(packets);
    }

    /// <summary>
    /// moov のサンプル表から元動画のパケット列を作る。probe の nb_frames・time_base・duration と
    /// 一致したときだけ使う（一致しなければ ffprobe 経路へ戻す）。
    /// </summary>
    internal static SourcePacketTable? TryReadSourcePacketsFromMp4(string sourcePath, FfprobeDocument probe)
    {
        var table = Mp4SampleTableReader.TryRead(sourcePath);
        if (table is null) return null;

        var videoStreams = probe.VideoStreams;
        var audioStreams = probe.AudioStreams;
        if (table.VideoTracks.Count != videoStreams.Count || table.AudioTracks.Count != audioStreams.Count) return null;

        // パケット列を実体化せず、サンプル表を直接参照する（メモリを二重に使わない）。
        var mapping = new Dictionary<int, Mp4SampleTrack>();
        if (!MapTracks(videoStreams, table.VideoTracks, table, mapping)) return null;
        if (!MapTracks(audioStreams, table.AudioTracks, table, mapping)) return null;
        return new SourcePacketTable(mapping);
    }

    private static bool MapTracks(
        IReadOnlyList<FfprobeStreamInfo> streams,
        IReadOnlyList<Mp4SampleTrack> tracks,
        Mp4SampleTable table,
        Dictionary<int, Mp4SampleTrack> mapping)
    {
        for (var index = 0; index < streams.Count; index++)
        {
            var stream = streams[index];
            var track = tracks[index];
            // 編集情報が提示範囲を変える場合は ffprobe のパケット列と一致しないので高速経路を使わない
            if (!table.HasNoOpEditList(track)) return false;
            if (track.SampleCount == 0) return false;
            if (stream.TimeBase.Numerator != 1 || stream.TimeBase.Denominator != track.TimeScale) return false;
            if (stream.FrameCount is { } frameCount && frameCount != track.SampleCount) return false;
            if (stream.StartPts is { } startPts && startPts != 0) return false;
            var last = track.LastSample;
            if (stream.DurationTicks is { } durationTicks && durationTicks != last.Dts + last.Duration) return false;

            mapping[stream.Index] = track;
        }

        return true;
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

        // commit 時の名前衝突で一意な別名へ変わることがある。実際の出力パスは receipt が固定し、
        // ここでは内容・時刻・plan の区間と照合する。表示名との不一致だけを失敗にしない。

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

    /// <summary>
    /// 映像 payload の照合。size を先に比べて読み出す範囲を確定し、元動画と出力の範囲を
    /// まとめて読んで並列に SHA-256 を取る（パケットごとの read と ffprobe の -show_data_hash を廃止）。
    /// </summary>
    private static async Task<VerificationCheck> BuildVideoPayloadCheckAsync(
        ExportClip clip,
        SourcePacketTable sourceTable,
        IReadOnlyList<ExportPacket> physicalVideo,
        SafeFileHandle? sourceHandle,
        SafeFileHandle? outputHandle)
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

        if (outputHandle is null)
        {
            return new VerificationCheck(VerificationCheckCode.VideoPayload, false, "出力を開けないため payload 照合ができません", 1);
        }

        var compared = Math.Min(physicalVideo.Count, expectedCount);
        var sourceRanges = new PayloadRange[compared];
        var outputRanges = new PayloadRange[compared];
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

            if (output.Position < 0 || output.Size <= 0)
            {
                mismatches++;
                if (detail.Count < 4) detail.Add($"出力の格納位置が不明 ordinal={clip.Video.FirstOrdinal + index} pos={output.Position}");
                continue;
            }

            sourceRanges[index] = new PayloadRange(source.Position, source.Size);
            outputRanges[index] = new PayloadRange(output.Position, output.Size);
        }

        var degree = PayloadHashing.DefaultDegreeOfParallelism;
        var sourceHashesTask = Task.Run(() => PayloadHashing.Hash(sourceHandle, sourceRanges, degree));
        var outputHashesTask = Task.Run(() => PayloadHashing.Hash(outputHandle, outputRanges, degree));
        var sourceHashes = await sourceHashesTask.ConfigureAwait(false);
        var outputHashes = await outputHashesTask.ConfigureAwait(false);

        for (var index = 0; index < compared; index++)
        {
            if (sourceRanges[index].Size <= 0) continue;
            var expectedHash = sourceHashes[index];
            var actualHash = outputHashes[index];
            if (expectedHash is not null && actualHash is not null && string.Equals(expectedHash, actualHash, StringComparison.Ordinal)) continue;
            mismatches++;
            if (detail.Count < 4) detail.Add($"hash不一致 ordinal={clip.Video.FirstOrdinal + index} 期待={ShortHash(expectedHash)} 出力={ShortHash(actualHash)}");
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

    /// <summary>音声 payload の照合。考え方は <see cref="BuildVideoPayloadCheckAsync"/> と同じ。</summary>
    private static async Task<VerificationCheck> BuildAudioPayloadCheckAsync(
        ExportClip clip,
        SourcePacketTable sourceTable,
        IReadOnlyList<IReadOnlyList<ExportPacket>> physicalAudio,
        SafeFileHandle? sourceHandle,
        SafeFileHandle? outputHandle)
    {
        if (clip.Audio.Count == 0)
        {
            return new VerificationCheck(VerificationCheckCode.AudioPayload, true, "音声トラックは保存対象に含まれていません");
        }

        if (sourceHandle is null)
        {
            return new VerificationCheck(VerificationCheckCode.AudioPayload, false, "元動画を開けないため payload 照合ができません", 1);
        }

        if (outputHandle is null)
        {
            return new VerificationCheck(VerificationCheckCode.AudioPayload, false, "出力を開けないため payload 照合ができません", 1);
        }

        var degree = PayloadHashing.DefaultDegreeOfParallelism;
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
            var sourceRanges = new PayloadRange[compared];
            var outputRanges = new PayloadRange[compared];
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

                if (output.Position < 0 || output.Size <= 0)
                {
                    streamMismatches++;
                    if (details.Count < 4) details.Add($"stream{selection.StreamIndex} ordinal={ordinal} 出力の格納位置が不明 pos={output.Position}");
                    continue;
                }

                sourceRanges[i] = new PayloadRange(source.Position, source.Size);
                outputRanges[i] = new PayloadRange(output.Position, output.Size);
            }

            var sourceHashesTask = Task.Run(() => PayloadHashing.Hash(sourceHandle, sourceRanges, degree));
            var outputHashesTask = Task.Run(() => PayloadHashing.Hash(outputHandle, outputRanges, degree));
            var sourceHashes = await sourceHashesTask.ConfigureAwait(false);
            var outputHashes = await outputHashesTask.ConfigureAwait(false);
            for (var i = 0; i < compared; i++)
            {
                if (sourceRanges[i].Size <= 0) continue;
                var expectedHash = sourceHashes[i];
                var actualHash = outputHashes[i];
                if (expectedHash is not null && actualHash is not null && string.Equals(expectedHash, actualHash, StringComparison.Ordinal)) continue;
                streamMismatches++;
                if (details.Count < 4) details.Add($"stream{selection.StreamIndex} ordinal={expectedOrdinals[i]} hash不一致");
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

            // AAC の直前 access unit を物理保持した出力（technical-spec §7-2）では、提示列の先頭に
            // 「丸ごと非提示」のパケットが現れる。ffprobe は編集情報を skip_samples として返すので、
            // 先頭が priming の ordinal と PTS で一致するときだけ 1 件分を読み飛ばして照合する。
            var leadingPriming = false;
            if (selection.PrimingOrdinal >= 0 && packets.Count == selection.Count + 1)
            {
                var primingSource = sourceTable.TryGet(selection.StreamIndex, selection.PrimingOrdinal);
                if (primingSource is not null && packets[0].Pts == primingSource.Pts - origin) leadingPriming = true;
            }

            var firstIndex = leadingPriming ? 1 : 0;
            if (packets.Count - firstIndex != selection.Count)
            {
                allPassed = false;
                mismatches += Math.Abs(packets.Count - firstIndex - selection.Count);
                details.Add($"stream{selection.StreamIndex} 提示パケット数不一致 期待={selection.Count} 出力={packets.Count}（priming={(leadingPriming ? "物理保持" : "なし")}）");
                continue;
            }

            var streamMismatches = 0;
            string? firstMismatch = null;

            // 提示原点: 先頭パケットの PTS + 非提示サンプル数が 0（= 共通原点）であること。
            // これで「先頭サンプルが非提示」と「提示時刻が正しい」を同時に確認する。
            if (packets.Count > 0 && packets[0].Pts + packets[0].SkipSamples != 0)
            {
                streamMismatches++;
                firstMismatch = $"提示原点が0ではありません 先頭PTS={packets[0].Pts} 非提示サンプル={packets[0].SkipSamples}";
            }

            for (var index = 0; index < selection.Count; index++)
            {
                var source = sourceTable.TryGet(selection.StreamIndex, selection.FirstOrdinal + index);
                if (source is null)
                {
                    streamMismatches++;
                    firstMismatch ??= $"source ordinal 欠落 ordinal={selection.FirstOrdinal + index}";
                    continue;
                }

                var expected = source.Pts - origin;
                var actual = packets[firstIndex + index].Pts;
                if (actual != expected)
                {
                    streamMismatches++;
                    firstMismatch ??= $"index={index} ordinal={selection.FirstOrdinal + index} 期待PTS={expected} 出力PTS={actual}";
                }
            }

            var videoEndInAudio = MediaMath.Rescale(clip.VideoOutPtsExclusive - clip.VideoInPts, videoTimeBase, sourceStream.TimeBase);
            var lastEnd = packets.Count > 0 ? packets[^1].EndPts : 0;
            var trailing = lastEnd - videoEndInAudio;
            var leadingHidden = packets.Count > 0 && packets[0].Pts < 0 ? (int)Math.Min(-packets[0].Pts, int.MaxValue) : 0;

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
            ? new VerificationCheck(VerificationCheckCode.CodecConfig, true, "codec・codec_tag・profile・extradata、および hvcC / AAC AudioSpecificConfig の実バイト列を維持")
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
                // 元動画の音声は「stream index から逆算した音声トラック番号」で突き合わせる。
                // 選択順の添字で照合すると、選択されなかった音声トラックがある場合に
                // 別トラックの config と比べて不合格になる。
                var sourceOrdinal = AudioOrdinalOf(sourceProbe, clip.Audio[index].StreamIndex);
                CompareConfig(
                    $"audio{clip.Audio[index].StreamIndex}",
                    sourceOrdinal >= 0 && sourceOrdinal < sourceConfig.Audios.Count ? sourceConfig.Audios[sourceOrdinal] : null,
                    index < outputConfig.Audios.Count ? outputConfig.Audios[index] : null);
            }

            if (mismatches == before)
            {
                var videoBytes = sourceConfig.Videos.FirstOrDefault()?.ConfigSize ?? 0;
                var audioBytes = sourceConfig.Audios.FirstOrDefault()?.ConfigSize ?? 0;
                details.Add($"codec config ボックス一致（hvcC {videoBytes} bytes / AudioSpecificConfig {audioBytes} bytes）");
            }
        }

        /// <summary>
        /// 元動画の音声トラック番号（0 始まり）。stream index から逆算する。
        /// </summary>
        static int AudioOrdinalOf(FfprobeDocument probe, int streamIndex)
        {
            var ordinal = 0;
            foreach (var stream in probe.AudioStreams)
            {
                if (stream.Index == streamIndex) return ordinal;
                ordinal++;
            }

            return -1;
        }

        void CompareConfig(string name, Mp4CodecConfig? expected, Mp4CodecConfig? actual)
        {
            if (expected is null || actual is null)
            {
                mismatches++;
                details.Add($"{name} codec config がありません（元={(expected is null ? "なし" : expected.Format)} 出力={(actual is null ? "なし" : actual.Format)}）");
                return;
            }

            // 実バイトを取り出せなかった場合は「一致」とは扱わない（空 vs 空で通 Pampaтобыしない）。
            if (!expected.Parsed || !actual.Parsed)
            {
                mismatches++;
                details.Add($"{name} codec config を読み取れません（元={DescribeConfig(expected)} 出力={DescribeConfig(actual)}）");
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

        /// <summary>比較対象の実バイトの説明（hvcC / AudioSpecificConfig）。</summary>
        static string DescribeConfig(Mp4CodecConfig config) =>
            config.Format + "/" + (config.Format == "mp4a" ? "AudioSpecificConfig" : "hvcC")
            + "/" + config.ConfigSize.ToString(CultureInfo.InvariantCulture) + "bytes";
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

    /// <summary>
    /// 境界復号の判定。Standard は先頭 1 フレームだけを復号した結果を、
    /// Strong は全復号の結果を「先頭からの単独復号」として使う（先頭 IDR に先行データが要らないことの確認で、
    /// 全復号は 0 から状態なしで復号するため同等以上）。
    /// </summary>
    private static VerificationCheck BuildBoundaryDecodeCheck(
        ExportClip clip,
        IReadOnlyList<ExportPacket> physicalVideo,
        IReadOnlyList<ExportPacket> presentedVideo,
        DecodeRunOutcome decode,
        VerificationLevel level)
    {
        var firstKey = physicalVideo.Count > 0 && physicalVideo[0].IsKey;
        var expectedLength = clip.VideoOutPtsExclusive - clip.VideoInPts;
        var lastEnd = presentedVideo.Count > 0 ? presentedVideo[^1].EndPts : 0;
        var endMatches = lastEnd == expectedLength;
        if (decode.Error is not null)
        {
            return new VerificationCheck(VerificationCheckCode.BoundaryDecode, false, Truncate($"先頭単独復号を実行できません: {decode.Error}"), 1);
        }

        var decodeErrors = decode.Result?.StandardErrorLines.Count ?? 1;
        var passed = firstKey && decode.Result is { Succeeded: true } && decodeErrors == 0 && endMatches;
        var source = level == VerificationLevel.Strong ? "全復号の先頭フレーム" : "先頭単独復号";
        return new VerificationCheck(
            VerificationCheckCode.BoundaryDecode,
            passed,
            $"先頭キーフレーム={firstKey}、{source}={decodeErrors}エラー（{decode.ElapsedMilliseconds}ms）、終端={lastEnd}ticks（期待={expectedLength}、終了境界フレームを含まない={endMatches}）",
            passed ? 0 : 1);
    }

    /// <summary>
    /// フレーム数の判定。Standard は提示パケット数、Strong は全復号の実フレーム数で判定する
    /// （ffprobe -count_frames による 2 回目の全復号は廃止し、同じ全復号の進捗から数える）。
    /// </summary>
    private static VerificationCheck BuildFrameCountCheck(
        ExportClip clip,
        IReadOnlyList<ExportPacket> presentedVideo,
        VerificationLevel level,
        DecodeRunOutcome decode)
    {
        var expected = clip.VideoFrameCount;
        if (level == VerificationLevel.Strong)
        {
            if (decode.Error is not null)
            {
                return new VerificationCheck(VerificationCheckCode.FrameCount, false, Truncate($"復号フレーム数を計測できません: {decode.Error}"), 1);
            }

            var decoded = decode.FrameCount;
            var passed = decoded == expected;
            return new VerificationCheck(
                VerificationCheckCode.FrameCount,
                passed,
                passed ? $"復号フレーム数={decoded}（期待{expected}）" : $"復号フレーム数不一致 期待={expected} 実際={decoded}",
                passed ? 0 : Math.Abs(decoded - expected));
        }

        var count = presentedVideo.Count;
        var passedStandard = count == expected;
        return new VerificationCheck(
            VerificationCheckCode.FrameCount,
            passedStandard,
            passedStandard ? $"映像パケット数={count}（期待{expected}）" : $"映像パケット数不一致 期待={expected} 実際={count}",
            passedStandard ? 0 : Math.Abs(count - expected));
    }

    private static VerificationCheck BuildFullDecodeCheck(ExportClip clip, DecodeRunOutcome decode)
    {
        if (decode.Error is not null)
        {
            return new VerificationCheck(VerificationCheckCode.FullDecode, false, Truncate($"全復号を実行できません: {decode.Error}"), 1);
        }

        var result = decode.Result!;
        var errors = result.StandardErrorLines.Count;
        var passed = result.Succeeded && errors == 0;
        var detail = passed
            ? $"全復号 {decode.FrameCount} フレーム、エラー0（{decode.ElapsedMilliseconds / 1000d:F2}秒）"
            : $"全復号エラー {errors}件 exit={result.ExitCode}: " + Truncate(string.Join(" / ", result.StandardErrorLines.Take(3)));
        return new VerificationCheck(VerificationCheckCode.FullDecode, passed, detail, errors);
    }

    /// <summary>復号 1 回分の結果。フレーム数は -progress の frame= から取る。</summary>
    private sealed record DecodeRunOutcome(ExportProcessResult? Result, long FrameCount, long ElapsedMilliseconds, string? Error);

    /// <summary>全復号。エラー行とフレーム数を 1 回の復号で同時に得る。</summary>
    private async Task<DecodeRunOutcome> RunFullDecodeAsync(string outputPath, CancellationToken cancellationToken)
    {
        var timer = Stopwatch.StartNew();
        try
        {
            var result = await RunFfmpegAsync(new[] { "-i", outputPath, "-f", "null", "-", "-progress", "pipe:1" }, cancellationToken).ConfigureAwait(false);
            timer.Stop();
            return new DecodeRunOutcome(result, ParseProgressFrameCount(result.StandardOutput), timer.ElapsedMilliseconds, null);
        }
        catch (VerificationToolException exception)
        {
            timer.Stop();
            return new DecodeRunOutcome(null, -1, timer.ElapsedMilliseconds, exception.Message);
        }
    }

    /// <summary>先頭 1 フレームだけの復号（Standard の境界確認）。</summary>
    private async Task<DecodeRunOutcome> RunFfmpegRawAsync(IReadOnlyList<string> tailArguments, CancellationToken cancellationToken)
    {
        var timer = Stopwatch.StartNew();
        try
        {
            var result = await RunFfmpegAsync(tailArguments, cancellationToken).ConfigureAwait(false);
            timer.Stop();
            return new DecodeRunOutcome(result, -1, timer.ElapsedMilliseconds, null);
        }
        catch (VerificationToolException exception)
        {
            timer.Stop();
            return new DecodeRunOutcome(null, -1, timer.ElapsedMilliseconds, exception.Message);
        }
    }

    /// <summary>ffmpeg の -progress 出力から最後の frame= を読む。読めなければ -1。</summary>
    private static long ParseProgressFrameCount(string standardOutput)
    {
        var frames = -1L;
        foreach (var rawLine in standardOutput.Split('\n'))
        {
            var line = rawLine.AsSpan().Trim();
            if (!line.StartsWith("frame=", StringComparison.Ordinal)) continue;
            if (long.TryParse(line[6..].Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out var value)) frames = value;
        }

        return frames;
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
            var result = await ExportProcess.RunAsync(
                ffmpeg.ExecutablePath,
                arguments,
                timeout: ExportProcess.DefaultVerifyTimeout,
                cancellationToken: cancellationToken).ConfigureAwait(false);
            if (result.Canceled) throw new OperationCanceledException(cancellationToken);
            if (result.TimedOut)
            {
                throw new VerificationToolException(
                    $"ffmpeg が {ExportProcess.DefaultVerifyTimeout.TotalMinutes:0} 分以内に終了しませんでした（検証対象が壊れている可能性があります）",
                    result.StandardError);
            }

            return result;
        }
        catch (MediaToolException exception)
        {
            throw new VerificationToolException(exception.Message, exception.StandardError ?? string.Empty, exception);
        }
    }

    /// <summary>
    /// payload 照合用の読み取りハンドル。位置指定 read を並列に行うので、
    /// 順次読みのヒント（SequentialScan）は付けない（複数範囲を同時に読むと逆効果になりうる）。
    /// </summary>
    private static SafeFileHandle? TryOpenReadHandle(string path)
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

    private static string ShortHash(string? hash) =>
        string.IsNullOrEmpty(hash) ? "(なし)" : hash.Length <= 16 ? hash : hash[..16] + "...";

    private static string Truncate(string text) =>
        text.Length <= MaxDetailLength ? text : text[..MaxDetailLength] + "...";
}

/// <summary>
/// 元動画の解析結果をファイル実体つきで保持する上限付き LRU。
/// <para>
/// 鍵はパス＋ファイル実体（<see cref="Win32FileIdentity"/>）。同じパスでも実体が変われば
/// ヒットしない（差し替えた録画の古い結果を照合に使わない）。失敗・中止したタスクは
/// 残さず、次の要求で読み直す。上限を超えると最後に使った時点が最も古いものから外す。
/// </para>
/// <para>すべての操作は呼び出し側のロック（<see cref="OutputVerifier._cacheLock"/>）の中で行う。</para>
/// </summary>
internal sealed class SourceEntityCache<T>
{
    /// <summary>既定の保持件数。録画キューの連続保存でも直近の録画だけを保持する。</summary>
    internal const int DefaultCapacity = 4;

    private readonly int _capacity;
    private readonly LinkedList<Entry> _order = new();
    private readonly Dictionary<string, LinkedListNode<Entry>> _map;

    internal SourceEntityCache(int capacity = DefaultCapacity)
    {
        if (capacity <= 0) throw new ArgumentOutOfRangeException(nameof(capacity));
        _capacity = capacity;
        _map = new Dictionary<string, LinkedListNode<Entry>>(capacity, StringComparer.OrdinalIgnoreCase);
    }

    /// <summary>現在の保持件数（試験用）。</summary>
    internal int Count => _map.Count;

    /// <summary>最後に使った順（先頭が最新）のキー列（試験用）。</summary>
    internal IReadOnlyList<string> KeysByRecency => _order.Select(entry => entry.Key).ToList();

    /// <summary>
    /// 同じ実体の控えがあれば取り出す（最後に使った時点を更新する）。
    /// 実体が違う・失敗/中止で終わっているエントリはヒットせず、その場で取り除く。
    /// </summary>
    internal bool TryGet(string key, Win32FileIdentity identity, out Task<T> task)
    {
        if (_map.TryGetValue(key, out var node))
        {
            var cached = node.Value.Task;
            if (cached.IsCompleted && cached.Status != TaskStatus.RanToCompletion)
            {
                // 失敗・中止した結果は残さない（次の要求で読み直す）。
                Remove(key);
            }
            else if (SameEntity(node.Value.Identity, identity))
            {
                _order.Remove(node);
                _order.AddFirst(node);
                task = cached;
                return true;
            }
        }

        task = null!;
        return false;
    }

    /// <summary>控えを登録する。同じキーの古い実体は置き換え、上限を超えると最古から外す。</summary>
    internal void Set(string key, Win32FileIdentity identity, Task<T> task)
    {
        if (task.IsCompleted && task.Status != TaskStatus.RanToCompletion) return;
        Remove(key);
        _map[key] = _order.AddFirst(new Entry(key, identity, task));
        while (_order.Count > _capacity)
        {
            var last = _order.Last!;
            _order.RemoveLast();
            _map.Remove(last.Value.Key);
        }
    }

    /// <summary>キーの控えを捨てる。</summary>
    internal void Remove(string key)
    {
        if (_map.TryGetValue(key, out var node))
        {
            _map.Remove(key);
            _order.Remove(node);
        }
    }

    /// <summary>登録されているタスクが <paramref name="task"/> と同じものなら捨てる。</summary>
    internal bool RemoveIfCurrent(string key, Task<T> task)
    {
        if (_map.TryGetValue(key, out var node) && ReferenceEquals(node.Value.Task, task))
        {
            Remove(key);
            return true;
        }

        return false;
    }

    /// <summary>
    /// 同じファイル実体か（ボリューム通し番号・ファイル ID・サイズ・更新時刻）。
    /// パスが同じでも中身が別物なら、控えを使ってはいけない。
    /// </summary>
    internal static bool SameEntity(Win32FileIdentity left, Win32FileIdentity right) =>
        string.Equals(left.VolumeSerial, right.VolumeSerial, StringComparison.OrdinalIgnoreCase)
        && string.Equals(left.FileId, right.FileId, StringComparison.OrdinalIgnoreCase)
        && left.Size == right.Size
        && left.LastWriteTimeUtc == right.LastWriteTimeUtc;

    private sealed record Entry(string Key, Win32FileIdentity Identity, Task<T> Task);
}
