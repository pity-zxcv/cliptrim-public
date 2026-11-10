using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Naming;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;
using ClipTrim.Media.Export;
using ClipTrim.Media.Index;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 保存契約の結合試験。実素材と ffmpeg を使うため、環境変数 CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。
/// 実素材のパスは CLIPTRIM_REAL_SOURCE で差し替えられる（既定 D:\obs\Replay 2026-11-07 15-13-25.mp4）。
/// </summary>
public sealed class ExportContractTests
{
    private const string GateVariable = "CLIPTRIM_MEDIA_TESTS";
    private const string RealSourceVariable = "CLIPTRIM_REAL_SOURCE";
    private const string DefaultRealSource = @"D:\obs\Replay 2026-11-07 15-13-25.mp4";

    private static bool Enabled => string.Equals(Environment.GetEnvironmentVariable(GateVariable), "1", StringComparison.Ordinal);

    [Fact]
    public async Task SyntheticWithAudio_ExportsAndPassesStandardVerification()
    {
        if (!Enabled) return;
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));
        var run = await ExportAsync(locator, workspace, plan);

        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();
        Assert.True(clip.Verification is { Passed: true }, clip.Verification?.Summary);
        Assert.True(File.Exists(clip.OutputPath));
        Assert.True(clip.Size > 0);

        var videoPayload = Check(clip, VerificationCheckCode.VideoPayload);
        Assert.True(videoPayload.Passed, videoPayload.Detail);
        Assert.Equal(0L, videoPayload.MismatchCount);
        var audioPayload = Check(clip, VerificationCheckCode.AudioPayload);
        Assert.True(audioPayload.Passed, audioPayload.Detail);
        Assert.Equal(0L, audioPayload.MismatchCount);
        Assert.Contains("不一致0", videoPayload.Detail, StringComparison.Ordinal);

        var receipt = await new OutputReceiptStore(workspace.Paths).TryLoadAsync(plan.PlanId, clip.RangeId);
        Assert.NotNull(receipt);
        Assert.Equal(clip.Size, receipt!.Size);
        Assert.Equal(VerificationLevel.Standard, receipt.VerifiedLevel);
        Assert.Equal(FileFingerprint.ComputeSha256(clip.OutputPath), receipt.Sha256, ignoreCase: true);
        Assert.Empty(Directory.GetFiles(workspace.OutputDirectory, "*cliptrim-partial*"));
        Assert.Empty(new ExportJournal(workspace.Paths).Load());
    }

    [Fact]
    public async Task SyntheticNoAudio_ExportsAndPassesVerification()
    {
        if (!Enabled) return;
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.NoAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));
        var run = await ExportAsync(locator, workspace, plan);

        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();
        Assert.True(clip.Verification!.Passed);
        var audioPayload = Check(clip, VerificationCheckCode.AudioPayload);
        Assert.True(audioPayload.Passed);
        Assert.Contains("保存対象に含まれていません", audioPayload.Detail, StringComparison.Ordinal);
        Assert.True(Check(clip, VerificationCheckCode.VideoPayload).Passed);
    }

    [Fact]
    public async Task MultipleRanges_AreSavedSeriallyWithUniqueNames()
    {
        if (!Enabled) return;
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (0m, 1.0m), (2.0m, 3.5m));
        Assert.Equal(2, plan.Clips.Count);

        var run = await ExportAsync(locator, workspace, plan);
        Assert.True(run.AllSucceeded, FailureText(run));
        Assert.Equal(2, run.Succeeded.Count);
        var names = run.Succeeded.Select(clip => Path.GetFileName(clip.OutputPath)).ToList();
        Assert.Equal(2, names.Distinct(StringComparer.OrdinalIgnoreCase).Count());
        foreach (var clip in run.Succeeded)
        {
            Assert.True(clip.Verification!.Passed);
        }
    }

    [Fact]
    public async Task Verifier_DetectsCorruptedPayload()
    {
        if (!Enabled) return;
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 3.0m));
        var run = await ExportAsync(locator, workspace, plan);
        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();

        // 中央の1バイトを反転して改変を模擬する。
        using (var stream = new FileStream(clip.OutputPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            var position = stream.Length / 2;
            stream.Position = position;
            var value = stream.ReadByte();
            stream.Position = position;
            stream.WriteByte((byte)((value + 1) % 256));
        }

        var verifier = new OutputVerifier(locator);
        var report = await verifier.VerifyAsync(plan, plan.Clips.Single(), clip.OutputPath, VerificationLevel.Standard);
        Assert.False(report.Passed);
        var payload = report.Checks.Single(check => check.Code == VerificationCheckCode.VideoPayload);
        Assert.False(payload.Passed);
        Assert.True(payload.MismatchCount >= 1, payload.Detail);
    }

    [Fact]
    public async Task PreCancelledToken_LeavesNoCommittedOutput()
    {
        if (!Enabled) return;
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));
        using var cancellation = new CancellationTokenSource();
        cancellation.Cancel();

        var run = await ExportAsync(locator, workspace, plan, cancellation.Token);
        Assert.True(run.Cancelled);
        Assert.All(run.Clips, clip => Assert.False(clip.Succeeded));
        Assert.Empty(Directory.GetFiles(workspace.OutputDirectory, "*.mp4"));
        Assert.Empty(Directory.GetFiles(workspace.OutputDirectory, "*cliptrim-partial*"));
        Assert.Empty(new ExportJournal(workspace.Paths).Load());
    }

    [Fact]
    public async Task SourceFingerprintMismatch_FailsWithoutWritingOutput()
    {
        if (!Enabled) return;
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));

        var tampered = plan with { Source = plan.Source with { Sha256 = new string('0', 64) } };
        var run = await ExportAsync(locator, workspace, tampered);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.SourceChanged, clip.ErrorCode));
        Assert.Empty(Directory.GetFiles(workspace.OutputDirectory, "*.mp4"));
        Assert.Empty(Directory.GetFiles(workspace.OutputDirectory, "*cliptrim-partial*"));
    }

    [Fact]
    public async Task RealMaterial_10_20To20_10_PassesStandardVerification()
    {
        if (!Enabled) return;
        var sourcePath = Environment.GetEnvironmentVariable(RealSourceVariable);
        if (string.IsNullOrWhiteSpace(sourcePath)) sourcePath = DefaultRealSource;
        if (!File.Exists(sourcePath)) return;

        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await PlanHelper.BuildAsync(locator, sourcePath, workspace.OutputDirectory, (10.20m, 20.10m));
        var clip = plan.Clips.Single();
        Assert.Equal(144000L, clip.VideoInPts);
        Assert.Equal(320000L, clip.VideoOutPtsExclusive);
        Assert.Equal(2750, clip.VideoFrameCount);
        Assert.Equal(2250, clip.Video.FirstOrdinal);
        var audio = clip.Audio.Single();
        Assert.Equal(439, audio.FirstOrdinal);
        Assert.Equal(538, audio.Count);
        Assert.Equal(-1, audio.PrimingOrdinal);

        var run = await ExportAsync(locator, workspace, plan);
        Assert.True(run.AllSucceeded, FailureText(run));
        var result = run.Clips.Single();
        Assert.True(result.Verification is { Passed: true }, result.Verification?.Summary);
        Assert.Equal(153920473L, result.Size);

        var videoPayload = Check(result, VerificationCheckCode.VideoPayload);
        Assert.True(videoPayload.Passed);
        Assert.Contains("2750", videoPayload.Detail, StringComparison.Ordinal);
        Assert.Contains("2250..4999", videoPayload.Detail, StringComparison.Ordinal);
        var audioPayload = Check(result, VerificationCheckCode.AudioPayload);
        Assert.True(audioPayload.Passed);
        Assert.Contains("538", audioPayload.Detail, StringComparison.Ordinal);
        var audioTimestamps = Check(result, VerificationCheckCode.AudioTimestamps);
        Assert.True(audioTimestamps.Passed);
        Assert.Contains("先行サンプル非提示=464", audioTimestamps.Detail, StringComparison.Ordinal);
        Assert.Contains("末尾追加=448", audioTimestamps.Detail, StringComparison.Ordinal);
        Assert.True(Check(result, VerificationCheckCode.BoundaryDecode).Passed);

        // 元動画は変更されていない。
        var identity = Media.Win32.Win32FileIdentityReader.Read(sourcePath);
        Assert.Equal(2378388311L, identity.Size);
    }

    private static async Task<ExportRunResult> ExportAsync(
        MediaToolLocator locator,
        TestWorkspace workspace,
        ExportPlan plan,
        CancellationToken cancellationToken = default)
    {
        var verifier = new OutputVerifier(locator);
        var journal = new ExportJournal(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            verifier,
            new ExportTransactionFactory(journal),
            new OutputReceiptStore(workspace.Paths));
        return await exporter.RunAsync(plan, progress: null, cancellationToken);
    }

    private static VerificationCheck Check(ExportClipResult clip, VerificationCheckCode code)
    {
        Assert.NotNull(clip.Verification);
        return clip.Verification!.Checks.Single(check => check.Code == code);
    }

    private static string FailureText(ExportRunResult run) =>
        string.Join(" / ", run.Clips.Select(clip => $"{clip.ErrorCode}:{clip.ErrorMessage}"));
}

/// <summary>試験用の一時領域。終了時に出力を削除する。</summary>
internal sealed class TestWorkspace : IDisposable
{
    public TestWorkspace()
    {
        Root = Path.Combine(Path.GetTempPath(), "cliptrim-it-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(Root);
        Paths = new ClipTrimPaths(Path.Combine(Root, "appdata"));
        Paths.EnsureDirectories();
        OutputDirectory = Path.Combine(Root, "out");
    }

    public string Root { get; }

    public ClipTrimPaths Paths { get; }

    public string OutputDirectory { get; }

    public void Dispose()
    {
        try
        {
            Directory.Delete(Root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }
}

/// <summary>保存計画の組み立て（CLI と同じ経路を試験から使う）。</summary>
internal static class PlanHelper
{
    public static async Task<ExportPlan> BuildAsync(
        MediaToolLocator locator,
        string sourcePath,
        string outputDirectory,
        params (decimal Start, decimal End)[] ranges) =>
        await BuildAsync(locator, sourcePath, outputDirectory, includeAudioPriming: false, ranges);

    public static async Task<ExportPlan> BuildAsync(
        MediaToolLocator locator,
        string sourcePath,
        string outputDirectory,
        bool includeAudioPriming,
        params (decimal Start, decimal End)[] ranges)
    {
        var probe = new FfprobeProbe(locator);
        var indexer = new FfprobePacketIndexer(locator, probe);
        var build = await indexer.BuildDetailedAsync(sourcePath);
        Assert.True(build.Eligibility.IsSupported, string.Join(" / ", build.Eligibility.Issues.Select(issue => issue.Message)));
        var timeBase = build.Index.Video.TimeBase;
        var planner = new CutPlanner(build.Index);
        var clips = new List<CutRange>(ranges.Length);
        foreach (var (start, end) in ranges)
        {
            var requestedIn = ToTicks(start, timeBase);
            var requestedOut = ToTicks(end, timeBase);
            clips.Add(new CutRange(
                Guid.NewGuid(),
                null,
                requestedIn,
                requestedOut,
                planner.SnapStartPts(requestedIn),
                planner.SnapEndPts(requestedOut, frameDuration: 0),
                timeBase));
        }

        Directory.CreateDirectory(outputDirectory);
        return ExportPlanBuilder.Build(
            build.Index,
            new ClipSet(clips, null, 1),
            Path.GetFileName(sourcePath),
            outputDirectory,
            ClipNaming.ReadExistingNames(outputDirectory),
            DateTimeOffset.Now,
            new ExportPlanOptions { IncludeAudioPriming = includeAudioPriming });
    }

    private static long ToTicks(decimal seconds, TimeBase timeBase) =>
        (long)decimal.Round(seconds * timeBase.Denominator / timeBase.Numerator, 0, MidpointRounding.AwayFromZero);
}

internal enum FixtureKind
{
    WithAudio,
    NoAudio,
}

/// <summary>試験用の短い HEVC/AAC 素材。1プロセスで1回だけ生成する。</summary>
internal static class Fixtures
{
    private static readonly Lazy<Task<string>> WithAudio = new(() => CreateAsync(FixtureKind.WithAudio), LazyThreadSafetyMode.ExecutionAndPublication);
    private static readonly Lazy<Task<string>> NoAudio = new(() => CreateAsync(FixtureKind.NoAudio), LazyThreadSafetyMode.ExecutionAndPublication);

    public static Task<string> GetAsync(FixtureKind kind) => kind == FixtureKind.WithAudio ? WithAudio.Value : NoAudio.Value;

    private static async Task<string> CreateAsync(FixtureKind kind)
    {
        var directory = Path.Combine(Path.GetTempPath(), "cliptrim-fixtures-" + Environment.ProcessId);
        Directory.CreateDirectory(directory);
        var path = Path.Combine(directory, kind == FixtureKind.WithAudio ? "fixture_audio.mp4" : "fixture_noaudio.mp4");
        if (File.Exists(path) && new FileInfo(path).Length > 0) return path;

        var locator = MediaToolLocator.CreateDefault();
        var ffmpeg = await locator.ResolveAsync(MediaToolKind.Ffmpeg);
        var arguments = new List<string>
        {
            "-hide_banner", "-v", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=240:duration=6",
        };
        if (kind == FixtureKind.WithAudio)
        {
            arguments.AddRange(new[] { "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=6" });
        }

        arguments.AddRange(new[]
        {
            "-c:v", "libx265", "-preset", "ultrafast",
            "-x265-params", "keyint=250:min-keyint=250:scenecut=0:bframes=0",
            "-pix_fmt", "yuv420p", "-tag:v", "hev1",
            "-video_track_timescale", "15360", "-fps_mode", "cfr",
        });
        if (kind == FixtureKind.WithAudio)
        {
            arguments.AddRange(new[] { "-c:a", "aac", "-b:a", "128k", "-ac", "2", "-shortest" });
        }

        arguments.Add(path);

        var startInfo = new ProcessStartInfo(ffmpeg.ExecutablePath)
        {
            UseShellExecute = false,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        foreach (var argument in arguments) startInfo.ArgumentList.Add(argument);
        using var process = Process.Start(startInfo) ?? throw new InvalidOperationException("fixture 生成の ffmpeg を起動できません");
        var stderr = await process.StandardError.ReadToEndAsync();
        await process.WaitForExitAsync();
        if (process.ExitCode != 0 || !File.Exists(path))
        {
            throw new InvalidOperationException("fixture を生成できません: " + stderr);
        }

        return path;
    }
}
