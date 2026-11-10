using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Capacity;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Naming;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;
using ClipTrim.Media.Export;
using ClipTrim.Media.Index;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Storage;

namespace ClipTrim.Cli;

/// <summary>結果 JSON の出力。機械可読なので stdout だけに出す。</summary>
internal static class CliJson
{
    private static readonly JsonSerializerOptions Options = new()
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        DefaultIgnoreCondition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull,
    };

    public static void Write(object value) => Console.Out.WriteLine(JsonSerializer.Serialize(value, Options));

    /// <summary>64bit 整数は文字列で出す（technical-spec §4）。</summary>
    public static string S(long value) => value.ToString(CultureInfo.InvariantCulture);

    public static string? S(long? value) => value?.ToString(CultureInfo.InvariantCulture);

    public static object? Check(VerificationCheck check) => new
    {
        code = check.Code.ToString(),
        passed = check.Passed,
        mismatchCount = S(check.MismatchCount),
        detail = check.Detail,
    };

    public static object Report(VerificationReport report) => new
    {
        passed = report.Passed,
        level = report.Level.ToString(),
        summary = report.Summary,
        completedAt = report.CompletedAt.ToString("O", CultureInfo.InvariantCulture),
        tool = report.ToolName,
        toolVersion = report.ToolVersion,
        checks = report.Checks.Select(Check).ToList(),
    };

    public static object Eligibility(EligibilityResult eligibility) => new
    {
        isSupported = eligibility.IsSupported,
        issues = eligibility.Issues.Select(issue => new
        {
            code = issue.Code,
            severity = issue.Severity.ToString(),
            message = issue.Message,
        }).ToList(),
    };

    public static object Stream(FfprobeStreamInfo stream) => new
    {
        index = stream.Index,
        codecType = stream.CodecType,
        codecName = stream.CodecName,
        codecTag = stream.CodecTagString,
        timeBase = PlanFile.FormatTimeBase(stream.TimeBase),
        startPts = S(stream.StartPts),
        durationTicks = S(stream.DurationTicks),
        width = stream.Width,
        height = stream.Height,
        codedWidth = stream.CodedWidth,
        codedHeight = stream.CodedHeight,
        pixelFormat = stream.PixelFormat,
        colorRange = stream.ColorRange,
        colorSpace = stream.ColorSpace,
        colorTransfer = stream.ColorTransfer,
        colorPrimaries = stream.ColorPrimaries,
        sampleAspectRatio = stream.SampleAspectRatio,
        displayAspectRatio = stream.DisplayAspectRatio,
        profile = stream.Profile,
        level = stream.Level,
        hasBFrames = stream.HasBFrames,
        extradataSize = stream.ExtradataSize,
        sampleRate = stream.SampleRate,
        channels = stream.Channels,
        channelLayout = stream.ChannelLayout,
        initialPadding = stream.InitialPadding,
        averageFrameRate = stream.AverageFrameRate,
    };
}

/// <summary>人間向けの進捗。stderr に出す。</summary>
internal static class CliProgress
{
    public static void Info(string message) => Console.Error.WriteLine(message);

    public static IProgress<long> ByteProgress(string label, long totalBytes)
    {
        var lastPercent = -1;
        return new Progress<long>(bytes =>
        {
            if (totalBytes <= 0) return;
            var percent = (int)Math.Clamp(bytes * 100L / totalBytes, 0, 100);
            if (percent == lastPercent) return;
            lastPercent = percent;
            if (percent % 10 == 0) Console.Error.WriteLine($"{label} {percent}%");
        });
    }
}

/// <summary>保存進捗の表示。段階とクリップ番号が変わったときだけ行を出す。</summary>
internal sealed class ExportProgressReporter : IProgress<ExportProgress>
{
    private ExportStage? _lastStage;
    private int _lastOrdinal = -1;
    private int _lastPercent = -1;

    public void Report(ExportProgress value)
    {
        if (!string.IsNullOrEmpty(value.Message)) Console.Error.WriteLine("  " + value.Message);
        var clip = value.Clip;
        if (clip is null) return;
        var percent = clip.Fraction is { } fraction ? (int)Math.Clamp(fraction * 100, 0, 99) : -1;
        var stageChanged = _lastStage != value.Stage || _lastOrdinal != clip.Ordinal;
        if (stageChanged)
        {
            Console.Error.WriteLine($"[{StageName(value.Stage)}] {clip.Ordinal}/{clip.Total} {clip.OutputFileName}" + (percent >= 0 ? $" {percent}%" : string.Empty));
            _lastStage = value.Stage;
            _lastOrdinal = clip.Ordinal;
            _lastPercent = percent / 10;
            return;
        }

        if (value.Stage == ExportStage.Writing && percent >= 0 && percent / 10 != _lastPercent)
        {
            _lastPercent = percent / 10;
            Console.Error.WriteLine($"[書き出し] {clip.Ordinal}/{clip.Total} {clip.OutputFileName} {percent}%");
        }
    }

    private static string StageName(ExportStage stage) => stage switch
    {
        ExportStage.Preparing => "準備",
        ExportStage.Writing => "書き出し",
        ExportStage.Verifying => "データ確認",
        ExportStage.Committing => "完了処理",
        ExportStage.Completed => "完了",
        ExportStage.Failed => "失敗",
        ExportStage.Cancelled => "キャンセル",
        _ => stage.ToString(),
    };
}

/// <summary>probe: 入力の形式・ストリーム・同一性を表示する。</summary>
internal static class ProbeCommand
{
    public static async Task<int> RunAsync(CommandLine line)
    {
        if (line.Positionals.Count != 1)
        {
            throw new CliUsageException("probe には元動画のパスが1つ必要です。");
        }

        var sourcePath = ResolveInputPath(line.Positionals[0]);
        var locator = MediaToolLocator.CreateDefault();
        var ffmpeg = await locator.ResolveAsync(MediaToolKind.Ffmpeg).ConfigureAwait(false);
        var ffprobe = await locator.ResolveAsync(MediaToolKind.Ffprobe).ConfigureAwait(false);
        CliProgress.Info($"ffmpeg: {ffmpeg.Version} / ffprobe: {ffprobe.Version}");

        var probe = new FfprobeProbe(locator);
        CliProgress.Info("ffprobe で解析しています...");
        var outcome = await probe.ProbeDocumentAsync(sourcePath).ConfigureAwait(false);

        var sha256 = string.Empty;
        if (!line.Flag("no-sha256"))
        {
            var total = new FileInfo(sourcePath).Length;
            CliProgress.Info("SHA-256 を計算しています...");
            sha256 = await FileFingerprint
                .ComputeSha256Async(sourcePath, CliProgress.ByteProgress("SHA-256", total))
                .ConfigureAwait(false);
        }

        var identity = outcome.Result.Identity with { Sha256 = sha256 };
        CliJson.Write(new
        {
            command = "probe",
            path = identity.CanonicalPath,
            size = CliJson.S(identity.Size),
            sha256,
            volumeSerial = identity.VolumeSerial,
            fileId = identity.FileId,
            lastWriteTime = identity.LastWriteTime.ToString("O", CultureInfo.InvariantCulture),
            capturedAt = identity.CapturedAt.ToString("O", CultureInfo.InvariantCulture),
            format = outcome.Document.Format.FormatName,
            duration = outcome.Document.Format.Duration,
            movieTimeBase = PlanFile.FormatTimeBase(outcome.Result.MovieTimeBase),
            tools = new { ffmpeg = ffmpeg.Version, ffprobe = ffprobe.Version },
            streams = outcome.Document.Streams.Select(CliJson.Stream).ToList(),
            eligibility = CliJson.Eligibility(outcome.Result.Eligibility),
        });
        return Program.ExitSuccess;
    }

    internal static string ResolveInputPath(string path)
    {
        var fullPath = Path.GetFullPath(path);
        if (!File.Exists(fullPath)) throw new CliUsageException($"元動画が見つかりません: {fullPath}");
        return fullPath;
    }
}

/// <summary>index: パケット索引の概要を表示する。</summary>
internal static class IndexCommand
{
    public static async Task<int> RunAsync(CommandLine line)
    {
        if (line.Positionals.Count != 1)
        {
            throw new CliUsageException("index には元動画のパスが1つ必要です。");
        }

        var sourcePath = ProbeCommand.ResolveInputPath(line.Positionals[0]);
        var locator = MediaToolLocator.CreateDefault();
        var probe = new FfprobeProbe(locator);
        var indexer = new FfprobePacketIndexer(locator, probe);
        CliProgress.Info("パケット索引を構築しています...");
        var result = await indexer.BuildDetailedAsync(sourcePath).ConfigureAwait(false);
        var index = result.Index;
        var sha256 = string.Empty;
        if (line.Flag("sha256"))
        {
            var total = new FileInfo(sourcePath).Length;
            CliProgress.Info("SHA-256 を計算しています...");
            sha256 = await FileFingerprint
                .ComputeSha256Async(sourcePath, CliProgress.ByteProgress("SHA-256", total))
                .ConfigureAwait(false);
        }

        var video = index.Video;
        CliJson.Write(new
        {
            command = "index",
            path = sourcePath,
            sha256,
            movieTimeBase = PlanFile.FormatTimeBase(index.MovieTimeBase),
            elapsedMs = CliJson.S((long)result.Elapsed.TotalMilliseconds),
            packetsRead = CliJson.S(result.PacketsRead),
            payloadBytes = CliJson.S(result.PacketPayloadBytes),
            video = new
            {
                streamIndex = video.Descriptor.Index,
                timeBase = PlanFile.FormatTimeBase(video.TimeBase),
                packetCount = CliJson.S(video.Count),
                totalBytes = CliJson.S(video.TotalBytes),
                firstPts = CliJson.S(video.StartPts),
                lastEndPts = CliJson.S(video.EndPts),
                frameCount = CliJson.S(video.Count),
                nominalFrameDuration = CliJson.S(index.NominalFrameDuration),
                safeBoundaryCount = CliJson.S(index.SafeBoundaryPts.Count),
                safeBoundaryFirst = CliJson.S(index.SafeBoundaryPts.Count > 0 ? index.SafeBoundaryPts[0] : (long?)null),
                safeBoundaryLast = CliJson.S(index.SafeBoundaryPts.Count > 0 ? index.SafeBoundaryPts[^1] : (long?)null),
            },
            audio = index.AudioTracks.Select(track => new
            {
                streamIndex = track.Descriptor.Index,
                timeBase = PlanFile.FormatTimeBase(track.TimeBase),
                packetCount = CliJson.S(track.Count),
                totalBytes = CliJson.S(track.TotalBytes),
                firstPts = CliJson.S(track.StartPts),
                lastEndPts = CliJson.S(track.EndPts),
            }).ToList(),
            eligibility = CliJson.Eligibility(result.Eligibility),
            diagnostics = result.Diagnostics,
        });
        CliProgress.Info($"索引: {result.PacketsRead} パケット、{result.Elapsed.TotalSeconds:F2}秒");
        return Program.ExitSuccess;
    }
}

/// <summary>export: 区間ごとに無劣化保存し、検証する。</summary>
internal static class ExportCommand
{
    public static async Task<int> RunAsync(CommandLine line)
    {
        var verifyLevel = ParseVerificationLevel(line.Value("verify"));
        var paths = new ClipTrimPaths(line.Value("data-dir"));
        var locator = MediaToolLocator.CreateDefault();

        ExportPlan plan;
        if (line.Value("plan") is { } planPath)
        {
            plan = PlanFile.Load(Path.GetFullPath(planPath));
            if (line.Value("source") is { } explicitSource
                && !string.Equals(Path.GetFullPath(explicitSource), Path.GetFullPath(plan.Source.CanonicalPath), StringComparison.OrdinalIgnoreCase))
            {
                throw new CliUsageException("--plan の元動画と --source が一致しません。");
            }

            if (line.Value("out") is { } overriddenOut) plan = plan with { OutputDirectory = Path.GetFullPath(overriddenOut) };
            CliProgress.Info($"plan を読み込みました: {plan.Clips.Count} クリップ planId={plan.PlanId}");
        }
        else
        {
            plan = await BuildPlanAsync(line, locator).ConfigureAwait(false);
        }

        // 既定は priming を物理保持する（technical-spec §7-2）。--no-include-priming で無効化できる。
        var includePriming = plan.Clips.Any(clip => clip.Audio.Any(audio => audio.PrimingOrdinal >= 0));
        var estimateWorking = Math.Max(CapacityEstimator.WorkingMinimum, (long)Math.Ceiling(plan.TotalEstimatedBytes * CapacityEstimator.WorkingRatio));
        var requiredBytes = checked(plan.TotalEstimatedBytes + estimateWorking);
        var journal = new ExportJournal(paths);
        var inspector = new StorageInspector(journal);
        var status = await inspector.InspectAsync(plan.OutputDirectory, requiredBytes).ConfigureAwait(false);
        CliProgress.Info($"保存先: {status.Directory} 空き={status.FreeBytes} 必要={requiredBytes} 書込可否={status.CanWrite}");
        if (!status.IsUsable)
        {
            CliJson.Write(new
            {
                command = "export",
                ok = false,
                errorCode = "storage-not-usable",
                errorMessage = status.Problem ?? "保存先の空き容量が足りません",
                outputDirectory = plan.OutputDirectory,
                requiredBytes = CliJson.S(requiredBytes),
                freeBytes = CliJson.S(status.FreeBytes),
            });
            CliProgress.Info("保存を開始できません: " + (status.Problem ?? "空き容量不足"));
            return Program.ExitError;
        }

        PrintPlan(plan);
        if (includePriming)
        {
            CliProgress.Info("AAC の直前 access unit（priming）を物理保存します。音声のみの MP4 を一時作成して 2 入力で保存し、保持できない素材では自動で単一入力へ戻します（--no-include-priming で無効化）。");
        }

        var verifier = new OutputVerifier(locator);
        var exporter = new FfmpegExportService(locator, verifier, new ExportTransactionFactory(journal), new OutputReceiptStore(paths));
        using var cancellation = new CancellationTokenSource();
        ConsoleCancelEventHandler handler = (_, eventArgs) =>
        {
            eventArgs.Cancel = true;
            cancellation.Cancel();
            CliProgress.Info("キャンセルを要求しました。");
        };
        Console.CancelKeyPress += handler;
        var timer = Stopwatch.StartNew();
        ExportRunResult run;
        try
        {
            run = await exporter.RunAsync(plan, new ExportProgressReporter(), cancellation.Token).ConfigureAwait(false);
        }
        finally
        {
            Console.CancelKeyPress -= handler;
            timer.Stop();
        }

        var strongReports = new Dictionary<Guid, VerificationReport>();
        if (verifyLevel == VerificationLevel.Strong)
        {
            var planClips = plan.Clips.ToDictionary(clip => clip.RangeId);
            foreach (var clipResult in run.Clips.Where(clip => clip.Succeeded))
            {
                if (!planClips.TryGetValue(clipResult.RangeId, out var clip)) continue;
                CliProgress.Info($"[強検証] {clip.OutputFileName}");
                var report = await verifier
                    .VerifyAsync(plan, clip, clipResult.OutputPath, VerificationLevel.Strong, cancellation.Token)
                    .ConfigureAwait(false);
                strongReports[clip.RangeId] = report;
            }
        }

        if (line.Value("plan-out") is { } planOut)
        {
            PlanFile.Save(planOut, plan);
            CliProgress.Info($"plan を保存しました: {Path.GetFullPath(planOut)}");
        }

        var clipResults = run.Clips.Select(clipResult =>
        {
            strongReports.TryGetValue(clipResult.RangeId, out var strong);
            return new
            {
                rangeId = clipResult.RangeId.ToString("D"),
                outputFileName = plan.Clips.FirstOrDefault(clip => clip.RangeId == clipResult.RangeId)?.OutputFileName,
                outputPath = clipResult.OutputPath,
                size = CliJson.S(clipResult.Size),
                succeeded = clipResult.Succeeded && (strong?.Passed ?? true),
                errorCode = clipResult.Succeeded ? (strong is { Passed: false } ? "strong-verification-failed" : null) : clipResult.ErrorCode,
                errorMessage = clipResult.Succeeded ? (strong is { Passed: false } ? strong.Summary : null) : clipResult.ErrorMessage,
                verification = clipResult.Verification is null ? null : CliJson.Report(clipResult.Verification),
                strongVerification = strong is null ? null : CliJson.Report(strong),
                audioPrimingMode = clipResult.AudioPrimingMode,
            };
        }).ToList();

        var exit = ComputeExitCode(run, verifyLevel, strongReports);
        CliJson.Write(new
        {
            command = "export",
            ok = exit == Program.ExitSuccess,
            planId = plan.PlanId,
            source = plan.Source.CanonicalPath,
            outputDirectory = plan.OutputDirectory,
            verifyLevel = verifyLevel.ToString(),
            elapsedMs = CliJson.S(timer.ElapsedMilliseconds),
            cancelled = run.Cancelled,
            totalEstimatedBytes = CliJson.S(plan.TotalEstimatedBytes),
            totalSampleBytes = CliJson.S(plan.TotalSampleBytes),
            clips = clipResults,
            totals = new
            {
                clips = run.Clips.Count,
                succeeded = run.Clips.Count(clip => clip.Succeeded),
                failed = run.Clips.Count(clip => !clip.Succeeded),
            },
        });

        foreach (var clipResult in run.Clips)
        {
            var planClip = plan.Clips.FirstOrDefault(clip => clip.RangeId == clipResult.RangeId);
            if (clipResult.Succeeded)
            {
                CliProgress.Info($"[保存済み] {planClip?.OutputFileName ?? clipResult.RangeId.ToString("D")} size={clipResult.Size} 検証={clipResult.Verification?.Summary}");
            }
            else
            {
                CliProgress.Info($"[失敗] {planClip?.OutputFileName ?? clipResult.RangeId.ToString("D")} {clipResult.ErrorCode}: {clipResult.ErrorMessage}");
            }
        }

        CliProgress.Info($"合計 {timer.Elapsed.TotalSeconds:F2} 秒、成功 {run.Clips.Count(clip => clip.Succeeded)}/{run.Clips.Count}");
        return exit;
    }

    private static int ComputeExitCode(ExportRunResult run, VerificationLevel level, IReadOnlyDictionary<Guid, VerificationReport> strongReports)
    {
        if (run.Cancelled) return Program.ExitError;
        var exit = Program.ExitSuccess;
        foreach (var clip in run.Clips)
        {
            if (clip.Succeeded) continue;
            if (string.Equals(clip.ErrorCode, ExportErrorCodes.VerificationFailed, StringComparison.Ordinal))
            {
                if (exit == Program.ExitSuccess) exit = Program.ExitVerificationFailed;
            }
            else
            {
                exit = Program.ExitError;
            }
        }

        if (level == VerificationLevel.Strong && strongReports.Values.Any(report => !report.Passed) && exit == Program.ExitSuccess)
        {
            exit = Program.ExitVerificationFailed;
        }

        return exit;
    }

    private static async Task<ExportPlan> BuildPlanAsync(CommandLine line, MediaToolLocator locator)
    {
        var sourceOption = line.Value("source") ?? throw new CliUsageException("export には --source <元動画> が必要です。");
        var outOption = line.Value("out") ?? throw new CliUsageException("export には --out <保存先> が必要です。");
        var rangeValues = line.Values("range");
        if (rangeValues.Count == 0) throw new CliUsageException("export には --range <開始秒>-<終了秒> が1つ以上必要です。");

        var sourcePath = ProbeCommand.ResolveInputPath(sourceOption);
        var outputDirectory = Path.GetFullPath(outOption);
        var probe = new FfprobeProbe(locator);
        var indexer = new FfprobePacketIndexer(locator, probe);
        CliProgress.Info("入力の解析とパケット索引の構築をしています...");
        var build = await indexer.BuildDetailedAsync(sourcePath).ConfigureAwait(false);
        if (!build.Eligibility.IsSupported)
        {
            var issues = string.Join(" / ", build.Eligibility.Issues.Where(issue => issue.Severity == EligibilitySeverity.Blocking).Select(issue => issue.Message));
            throw new CliUsageException("この動画は現在の無劣化カット方式に対応していません。 " + issues);
        }

        var totalBytes = new FileInfo(sourcePath).Length;
        CliProgress.Info("元動画の内容指紋を計算しています...");
        var sha256 = await FileFingerprint
            .ComputeSha256Async(sourcePath, CliProgress.ByteProgress("SHA-256", totalBytes))
            .ConfigureAwait(false);
        var identity = build.Index.Source with { Sha256 = sha256 };
        var index = new PacketIndex(identity, build.Index.Tracks, build.Index.SafeBoundaryPts, build.Index.MovieTimeBase, build.Index.Version);

        var videoTimeBase = index.Video.TimeBase;
        var planner = new CutPlanner(index);
        var names = line.Values("name");
        var clips = new List<CutRange>(rangeValues.Count);
        for (var i = 0; i < rangeValues.Count; i++)
        {
            var (requestedIn, requestedOut) = ParseRange(rangeValues[i], videoTimeBase);
            var start = planner.SnapStartPts(requestedIn);
            var end = planner.SnapEndPts(requestedOut, frameDuration: 0);
            if (end <= start)
            {
                throw new CliUsageException($"区間が空または逆転しています: {rangeValues[i]}");
            }

            var name = i < names.Count ? names[i] : null;
            clips.Add(new CutRange(Guid.NewGuid(), name, requestedIn, requestedOut, start, end, videoTimeBase));
        }

        var clipSet = new ClipSet(clips, null, 1);
        var existing = ClipNaming.ReadExistingNames(outputDirectory);
        var plan = ExportPlanBuilder.Build(
            index,
            clipSet,
            Path.GetFileName(sourcePath),
            outputDirectory,
            existing,
            DateTimeOffset.Now,
            new ExportPlanOptions { IncludeAudioPriming = !line.Flag("no-include-priming") });
        if (plan.Clips.Count != clips.Count)
        {
            throw new CliUsageException("保存できないクリップが含まれています（開始/終了が未設定、空、または映像0フレーム）。");
        }

        return plan;
    }

    private static (long RequestedIn, long RequestedOut) ParseRange(string text, TimeBase videoTimeBase)
    {
        var separator = text.IndexOf('-');
        if (separator <= 0 || separator == text.Length - 1)
        {
            throw new CliUsageException($"範囲の形式が不正です（開始秒-終了秒で指定）: {text}");
        }

        var start = SecondsToTicks(text[..separator], videoTimeBase);
        var end = SecondsToTicks(text[(separator + 1)..], videoTimeBase);
        if (end <= start) throw new CliUsageException($"範囲が逆転しています: {text}");
        return (start, end);
    }

    private static long SecondsToTicks(string text, TimeBase timeBase)
    {
        if (!decimal.TryParse(text, NumberStyles.Float, CultureInfo.InvariantCulture, out var seconds) || seconds < 0)
        {
            throw new CliUsageException($"秒として読めません: {text}");
        }

        var ticks = seconds * timeBase.Denominator / timeBase.Numerator;
        var rounded = decimal.Round(ticks, 0, MidpointRounding.AwayFromZero);
        return (long)rounded;
    }

    private static void PrintPlan(ExportPlan plan)
    {
        CliProgress.Info($"保存計画: {plan.Clips.Count} クリップ / 見積 {plan.TotalEstimatedBytes} bytes / 元動画 {plan.Source.CanonicalPath}");
        foreach (var clip in plan.Clips)
        {
            var length = MediaMath.FormatClock((clip.VideoOutPtsExclusive - clip.VideoInPts) / 15360d);
            var audio = string.Join(", ", clip.Audio.Select(selection =>
                $"stream{selection.StreamIndex} ord{selection.FirstOrdinal}..{selection.FirstOrdinal + selection.Count - 1} ({selection.Count}件)" + (selection.PrimingOrdinal >= 0 ? $"+priming{selection.PrimingOrdinal}" : string.Empty)));
            CliProgress.Info($"  #{clip.OrdinalInList} {clip.OutputFileName} in={clip.VideoInPts} out={clip.VideoOutPtsExclusive} 長さ={length} 映像{clip.VideoFrameCount}フレーム 音声[{audio}] sample={clip.SampleBytes}");
        }
    }

    internal static VerificationLevel ParseVerificationLevel(string? text) => text switch
    {
        null => VerificationLevel.Standard,
        "standard" or "Standard" => VerificationLevel.Standard,
        "strong" or "Strong" => VerificationLevel.Strong,
        _ => throw new CliUsageException("--verify は standard または strong を指定してください。"),
    };
}

/// <summary>verify: plan または出力フォルダーを再検証する。</summary>
internal static class VerifyCommand
{
    public static async Task<int> RunAsync(CommandLine line)
    {
        if (line.Positionals.Count != 1)
        {
            throw new CliUsageException("verify には plan.json または出力フォルダーが必要です。");
        }

        var level = ExportCommand.ParseVerificationLevel(line.Value("verify"));
        var locator = MediaToolLocator.CreateDefault();
        var verifier = new OutputVerifier(locator);
        var target = line.Positionals[0];
        var clips = new List<object>();
        var passed = true;
        var baseOutputDirectory = line.Value("out") is { } outOption ? Path.GetFullPath(outOption) : null;

        if (File.Exists(target) && string.Equals(Path.GetExtension(target), ".json", StringComparison.OrdinalIgnoreCase))
        {
            var plan = PlanFile.Load(Path.GetFullPath(target));
            if (baseOutputDirectory is null) baseOutputDirectory = plan.OutputDirectory;
            foreach (var clip in plan.Clips)
            {
                var outputPath = Path.Combine(baseOutputDirectory, clip.OutputFileName);
                CliProgress.Info($"[検証] {clip.OutputFileName}");
                var report = await verifier.VerifyAsync(plan, clip, outputPath, level).ConfigureAwait(false);
                passed &= report.Passed;
                clips.Add(new
                {
                    rangeId = clip.RangeId.ToString("D"),
                    outputFileName = clip.OutputFileName,
                    outputPath,
                    exists = File.Exists(outputPath),
                    verification = CliJson.Report(report),
                });
            }
        }
        else if (Directory.Exists(target))
        {
            var directory = Path.GetFullPath(target);
            if (baseOutputDirectory is null) baseOutputDirectory = directory;
            var planFile = Directory.EnumerateFiles(directory, "*.cliptrim-plan.json").FirstOrDefault();
            if (planFile is not null)
            {
                return await VerifyPlanFileAsync(verifier, planFile, level, baseOutputDirectory, clips, passed).ConfigureAwait(false);
            }

            var files = Directory.EnumerateFiles(directory, "*.mp4").OrderBy(path => path, StringComparer.OrdinalIgnoreCase).ToList();
            if (files.Count == 0) throw new CliUsageException($"検証対象の MP4 がありません: {directory}");
            CliProgress.Info("plan が見つからないため構造検証のみ行います（パケット照合は未実施。合格にしません）。");
            foreach (var file in files)
            {
                CliProgress.Info($"[構造検証] {Path.GetFileName(file)}");
                var report = await verifier.VerifyStructureAsync(file, level).ConfigureAwait(false);
                passed &= report.Passed;
                clips.Add(new
                {
                    outputFileName = Path.GetFileName(file),
                    outputPath = file,
                    exists = File.Exists(file),
                    verification = CliJson.Report(report),
                });
            }
        }
        else
        {
            throw new CliUsageException($"plan.json またはフォルダーが見つかりません: {target}");
        }

        CliJson.Write(new
        {
            command = "verify",
            target = Path.GetFullPath(target),
            verifyLevel = level.ToString(),
            passed,
            clips,
        });
        CliProgress.Info(passed ? "検証に合格しました。" : "検証に失敗した出力があります。");
        return passed ? Program.ExitSuccess : Program.ExitVerificationFailed;
    }

    private static async Task<int> VerifyPlanFileAsync(
        OutputVerifier verifier,
        string planFile,
        VerificationLevel level,
        string baseOutputDirectory,
        List<object> clips,
        bool passed)
    {
        var plan = PlanFile.Load(planFile);
        foreach (var clip in plan.Clips)
        {
            var outputPath = Path.Combine(baseOutputDirectory, clip.OutputFileName);
            CliProgress.Info($"[検証] {clip.OutputFileName}");
            var report = await verifier.VerifyAsync(plan, clip, outputPath, level).ConfigureAwait(false);
            passed &= report.Passed;
            clips.Add(new
            {
                rangeId = clip.RangeId.ToString("D"),
                outputFileName = clip.OutputFileName,
                outputPath,
                exists = File.Exists(outputPath),
                verification = CliJson.Report(report),
            });
        }

        CliJson.Write(new
        {
            command = "verify",
            target = planFile,
            planId = plan.PlanId,
            verifyLevel = level.ToString(),
            passed,
            clips,
        });
        CliProgress.Info(passed ? "検証に合格しました。" : "検証に失敗した出力があります。");
        return passed ? Program.ExitSuccess : Program.ExitVerificationFailed;
    }
}
