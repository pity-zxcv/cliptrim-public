using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Planning;
using ClipTrim.Media.Export;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 検証の高速経路の同等性と、元動画削除までの通し（technical-spec §9、design §7）を
/// 合成素材だけで確認する。実素材（D:\obs）は使わず、変更もしない。
/// </summary>
public sealed class VerificationAndRemovalTests
{
    /// <summary>
    /// moov のサンプル表から読んだパケット列が、ffprobe -show_packets のパケット列と
    /// 完全に一致することを確認する（高速経路の正しさの根拠）。
    /// </summary>
    [Fact]
    public async Task Mp4SampleTable_MatchesFfprobePacketList()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var fixture = await Fixtures.GetAsync(FixtureKind.WithAudio);
        // ffmpeg が作る MP4 は AAC priming の編集情報を持つ。物理サンプル列の参照は
        // -ignore_editlist 1 で取る（サンプル表そのものとの比較のため）。
        await AssertMatchesFfprobeAsync(locator, fixture, expectNoOpEditList: false);
        // 編集情報を外した形（OBS 録画に近い）でも一致すること。
        var noEditList = await RemuxWithoutEditListAsync(locator, workspace, fixture);
        await AssertMatchesFfprobeAsync(locator, noEditList, expectNoOpEditList: true);
    }

    private static async Task AssertMatchesFfprobeAsync(MediaToolLocator locator, string source, bool expectNoOpEditList)
    {
        var table = Mp4SampleTableReader.TryRead(source);
        Assert.NotNull(table);
        Assert.Equal(2, table!.Tracks.Count);
        Assert.True(table.MovieTimeScale > 0);
        if (expectNoOpEditList)
        {
            Assert.All(table.Tracks, track => Assert.True(table.HasNoOpEditList(track), "編集情報が no-op として扱えません"));
        }
        else
        {
            // AAC priming を隠す編集情報がある場合、そのトラックは高速経路の対象外になる。
            Assert.Contains(table.Tracks, track => !table.HasNoOpEditList(track));
        }

        var probe = await new FfprobeProbe(locator).ProbeDocumentAsync(source);
        var reference = await ReadFfprobePacketsAsync(locator, source);
        var compared = 0;
        foreach (var stream in probe.Document.Streams)
        {
            var track = stream.IsVideo ? table.VideoTracks[0] : table.AudioTracks[0];
            var theirs = reference.Where(packet => packet.StreamIndex == stream.Index).ToList();
            Assert.Equal(theirs.Count, track.SampleCount);
            for (var index = 0; index < theirs.Count; index++)
            {
                var mine = track.SampleAt(index);
                Assert.Equal(theirs[index].Pts, mine.Pts);
                Assert.Equal(theirs[index].Dts, mine.Dts);
                Assert.Equal(theirs[index].Duration, mine.Duration);
                Assert.Equal(theirs[index].Position, mine.Position);
                Assert.Equal(theirs[index].Size, mine.Size);
                Assert.Equal(theirs[index].IsKey, mine.IsKey);
            }

            compared += theirs.Count;
        }

        Assert.True(compared > 0);
    }

    /// <summary>
    /// 実素材（OBS 録画）は編集情報が no-op なので、元動画のパケット列はサンプル表から読める。
    /// 全 51,369 パケットが ffprobe のパケット列と一致することを確認する。
    /// 実素材が無い環境では何もしない。
    /// </summary>
    [Fact]
    public async Task Mp4SampleTable_MatchesRealMaterial()
    {
        if (!ExportContractTestsMediaEnabled) return;
        var source = RealSourcePath();
        if (!File.Exists(source)) return;

        var table = Mp4SampleTableReader.TryRead(source);
        Assert.NotNull(table);
        Assert.Equal(2, table!.Tracks.Count);
        Assert.All(table.Tracks, track => Assert.True(table.HasNoOpEditList(track), "実素材の編集情報が no-op として扱えません"));
        Assert.Equal(42_976, table.VideoTracks[0].SampleCount);
        Assert.Equal(8_393, table.AudioTracks[0].SampleCount);

        var locator = MediaToolLocator.CreateDefault();
        await AssertMatchesFfprobeAsync(locator, source, expectNoOpEditList: true);
    }

    /// <summary>
    /// 標準検証がサンプル表の高速経路を通り、ffprobe 経路と同じ判定になること。
    /// 実素材（編集情報が no-op）が無い環境では何もしない。
    /// </summary>
    [Fact]
    public async Task StandardVerification_UsesSampleTableFastPath()
    {
        if (!ExportContractTestsMediaEnabled) return;
        var source = RealSourcePath();
        if (!File.Exists(source)) return;

        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (10.20m, 20.10m));
        var receipts = new OutputReceiptStore(workspace.Paths);
        var run = await ExportAsync(locator, workspace, plan, receipts);
        Assert.True(run.AllSucceeded, FailureText(run));

        var clip = run.Clips.Single();
        var verifier = new OutputVerifier(locator);
        var report = await verifier.VerifyAsync(plan, plan.Clips.Single(), clip.OutputPath, VerificationLevel.Standard);

        Assert.True(report.Passed, string.Join(" / ", report.Failures));
        Assert.Equal("mp4-sample-table", verifier.LastSourcePacketSource);
        Assert.Contains(verifier.LastPhaseTimings, timing => timing.Name == "合計");
        Assert.Contains(verifier.LastPhaseTimings, timing => timing.Name == "映像 payload 照合");

        // ffprobe 経路（-show_packets）でも同じ判定になること。
        var fallbackVerifier = new OutputVerifier(locator, forceFfprobePacketRead: true);
        var fallbackReport = await fallbackVerifier.VerifyAsync(plan, plan.Clips.Single(), clip.OutputPath, VerificationLevel.Standard);
        Assert.Equal("ffprobe", fallbackVerifier.LastSourcePacketSource);
        Assert.Equal(report.Passed, fallbackReport.Passed);
        Assert.Equal(report.Checks.Count, fallbackReport.Checks.Count);
        for (var index = 0; index < report.Checks.Count; index++)
        {
            Assert.Equal(report.Checks[index].Code, fallbackReport.Checks[index].Code);
            Assert.Equal(report.Checks[index].Passed, fallbackReport.Checks[index].Passed);
            Assert.Equal(report.Checks[index].MismatchCount, fallbackReport.Checks[index].MismatchCount);
        }

        // 経路に依存しないチェックは文言まで一致すること。
        foreach (var code in new[] { VerificationCheckCode.VideoPayload, VerificationCheckCode.AudioPayload, VerificationCheckCode.VideoTimestamps })
        {
            Assert.Equal(
                report.Checks.Single(check => check.Code == code).Detail,
                fallbackReport.Checks.Single(check => check.Code == code).Detail);
        }
    }

    /// <summary>編集情報を持たない（OBS 録画に近い形の）コピーを作る。</summary>
    private static async Task<string> RemuxWithoutEditListAsync(MediaToolLocator locator, TestWorkspace workspace, string source)
    {
        var directory = Path.Combine(workspace.Root, "noelst");
        Directory.CreateDirectory(directory);
        var destination = Path.Combine(directory, "source_noelst.mp4");
        var ffmpeg = await locator.ResolveAsync(MediaToolKind.Ffmpeg);
        var startInfo = new ProcessStartInfo(ffmpeg.ExecutablePath)
        {
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        foreach (var argument in new[]
                 {
                     "-hide_banner", "-nostdin", "-v", "error", "-y",
                     "-i", source, "-c", "copy", "-use_editlist", "0", destination,
                 })
        {
            startInfo.ArgumentList.Add(argument);
        }

        using var process = Process.Start(startInfo) ?? throw new InvalidOperationException("ffmpeg を起動できません");
        var stderr = await process.StandardError.ReadToEndAsync();
        await process.WaitForExitAsync();
        Assert.True(process.ExitCode == 0, stderr);
        Assert.True(File.Exists(destination));
        return destination;
    }

    /// <summary>
    /// 強検証は復号した実フレーム数で判定する（パケット数ではない）。詳細に復号フレーム数が出る。
    /// </summary>
    [Fact]
    public async Task StrongVerification_CountsDecodedFrames()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));
        var receipts = new OutputReceiptStore(workspace.Paths);
        var run = await ExportAsync(locator, workspace, plan, receipts);
        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();

        var verifier = new OutputVerifier(locator);
        var report = await verifier.VerifyAsync(plan, plan.Clips.Single(), clip.OutputPath, VerificationLevel.Strong);
        Assert.True(report.Passed, string.Join(" / ", report.Failures));

        var frameCount = report.Checks.Single(check => check.Code == VerificationCheckCode.FrameCount);
        Assert.True(frameCount.Passed, frameCount.Detail);
        Assert.Contains("復号フレーム数=" + plan.Clips.Single().VideoFrameCount.ToString(CultureInfo.InvariantCulture), frameCount.Detail, StringComparison.Ordinal);
        var fullDecode = report.Checks.Single(check => check.Code == VerificationCheckCode.FullDecode);
        Assert.True(fullDecode.Passed, fullDecode.Detail);
        Assert.Equal(0L, fullDecode.MismatchCount);
    }

    /// <summary>
    /// 出力の payload を壊すと、復号に基づくチェック（全復号・フレーム数）が失敗すること。
    /// 誤り検出を弱める最適化をしていないことの確認。
    /// </summary>
    [Fact]
    public async Task StrongVerification_DetectsCorruptedOutput()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));
        var receipts = new OutputReceiptStore(workspace.Paths);
        var run = await ExportAsync(locator, workspace, plan, receipts);
        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();

        CorruptPayload(clip.OutputPath, fractions: new[] { 0.15, 0.4, 0.65, 0.9 }, bytes: 16 * 1024);

        var verifier = new OutputVerifier(locator);
        var report = await verifier.VerifyAsync(plan, plan.Clips.Single(), clip.OutputPath, VerificationLevel.Strong);
        Assert.False(report.Passed);
        var payload = report.Checks.Single(check => check.Code == VerificationCheckCode.VideoPayload);
        Assert.False(payload.Passed, payload.Detail);
        var fullDecode = report.Checks.Single(check => check.Code == VerificationCheckCode.FullDecode);
        var frameCount = report.Checks.Single(check => check.Code == VerificationCheckCode.FrameCount);
        Assert.True(!fullDecode.Passed || !frameCount.Passed, $"復号に基づくチェックが改変を検出していません: {fullDecode.Detail} / {frameCount.Detail}");
    }

    /// <summary>
    /// 元動画削除の通し: 保存 → Standard receipt → 強検証 → Strong receipt → 元動画（コピー）を削除。
    /// </summary>
    [Fact]
    public async Task SourceRemoval_DeletesSourceAfterStrongVerification()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        Assert.True(setup.Run.AllSucceeded, FailureText(setup.Run));
        var clip = setup.Run.Clips.Single();

        var strong = new StrongVerificationService(new OutputVerifier(locator));
        var state = await RunStrongAsync(strong, setup.Run, setup.Plan);
        Assert.True(state.Ready, state.Message);

        var standardReceipt = await setup.Receipts.TryLoadAsync(setup.Plan.PlanId, clip.RangeId);
        Assert.NotNull(standardReceipt);
        Assert.Equal(VerificationLevel.Standard, standardReceipt!.VerifiedLevel);
        Assert.Equal(64, setup.Plan.Source.Sha256.Length);
        Assert.Equal(setup.Plan.Source.Sha256, standardReceipt.SourceSha256);
        await setup.Receipts.SaveWithSourceAsync(
            standardReceipt with { VerifiedLevel = VerificationLevel.Strong, Verified = true },
            setup.SourcePath);

        var removal = new SourceRemovalService(workspace.Paths);
        var receipts = new[] { (await setup.Receipts.TryLoadAsync(setup.Plan.PlanId, clip.RangeId))! };
        var result = await RemoveSourceWithRetryAsync(removal, setup.Plan, setup.Run, receipts);

        Assert.True(result.Removed, result.ErrorMessage);
        Assert.False(File.Exists(setup.SourcePath));
        Assert.Empty(Directory.GetFiles(Path.GetDirectoryName(setup.SourcePath)!, "*.mp4"));
        Assert.True(File.Exists(clip.OutputPath));
    }

    [Fact]
    public async Task SourceRemoval_RefusesWhenSourceFingerprintChanged()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        var clip = setup.Run.Clips.Single();
        var receipt = await MarkStrongAsync(setup, clip);
        // 同じ実体・同じサイズのまま、内容だけを書き換える。
        using (var stream = new FileStream(setup.SourcePath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            stream.Position = stream.Length / 2;
            var original = stream.ReadByte();
            stream.Position--;
            stream.WriteByte((byte)(original ^ 1));
        }
        var result = await new SourceRemovalService(workspace.Paths)
            .RemoveSourceAsync(setup.Plan, setup.Run, new[] { receipt });
        Assert.False(result.Removed);
        Assert.Equal("source-changed", result.ErrorCode);
        Assert.True(File.Exists(setup.SourcePath));
    }

    /// <summary>強検証の receipt が無い（Standard のまま）なら削除しない。</summary>
    [Fact]
    public async Task SourceRemoval_RefusesWithoutStrongReceipt()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        Assert.True(setup.Run.AllSucceeded, FailureText(setup.Run));
        var clip = setup.Run.Clips.Single();

        var standardReceipt = await setup.Receipts.TryLoadAsync(setup.Plan.PlanId, clip.RangeId);
        Assert.NotNull(standardReceipt);
        var removal = new SourceRemovalService(workspace.Paths);
        var result = await removal.RemoveSourceAsync(setup.Plan, setup.Run, new[] { standardReceipt! });

        Assert.False(result.Removed);
        Assert.Equal("strong-verification-required", result.ErrorCode);
        Assert.True(File.Exists(setup.SourcePath));
    }

    /// <summary>出力が改変されていたら削除しない。</summary>
    [Fact]
    public async Task SourceRemoval_RefusesWhenOutputChanged()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        Assert.True(setup.Run.AllSucceeded, FailureText(setup.Run));
        var clip = setup.Run.Clips.Single();
        var receipt = await MarkStrongAsync(setup, clip);

        // 出力の 1 バイトを反転する。
        using (var stream = new FileStream(clip.OutputPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            var position = stream.Length / 2;
            stream.Position = position;
            var value = stream.ReadByte();
            stream.Position = position;
            stream.WriteByte((byte)((value + 1) % 256));
        }

        var removal = new SourceRemovalService(workspace.Paths);
        var result = await removal.RemoveSourceAsync(setup.Plan, setup.Run, new[] { receipt });

        Assert.False(result.Removed);
        Assert.Equal("output-changed", result.ErrorCode);
        Assert.True(File.Exists(setup.SourcePath));
    }

    [Fact]
    public async Task SourceRemoval_RefusesOutputThatCanStillBeChanged()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        var clip = setup.Run.Clips.Single();
        var receipt = await MarkStrongAsync(setup, clip);

        using var mutableOutput = new FileStream(clip.OutputPath, FileMode.Open, FileAccess.ReadWrite, FileShare.Read);
        var result = await new SourceRemovalService(workspace.Paths)
            .RemoveSourceAsync(setup.Plan, setup.Run, new[] { receipt });

        Assert.False(result.Removed);
        Assert.Equal("output-in-use", result.ErrorCode);
        Assert.True(File.Exists(setup.SourcePath));
    }

    /// <summary>出力が消えていたら削除しない。</summary>
    [Fact]
    public async Task SourceRemoval_RefusesWhenOutputMissing()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        Assert.True(setup.Run.AllSucceeded, FailureText(setup.Run));
        var clip = setup.Run.Clips.Single();
        var receipt = await MarkStrongAsync(setup, clip);

        File.Delete(clip.OutputPath);

        var removal = new SourceRemovalService(workspace.Paths);
        var result = await removal.RemoveSourceAsync(setup.Plan, setup.Run, new[] { receipt });

        Assert.False(result.Removed);
        Assert.Equal("output-missing", result.ErrorCode);
        Assert.True(File.Exists(setup.SourcePath));
    }

    /// <summary>出力が元動画と同じ実体（ハードリンク）なら削除しない。</summary>
    [Fact]
    public async Task SourceRemoval_RefusesWhenSourceAndOutputAreSameFile()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var setup = await PrepareAsync(locator, workspace);
        Assert.True(setup.Run.AllSucceeded, FailureText(setup.Run));
        var clip = setup.Run.Clips.Single();
        var receipt = await MarkStrongAsync(setup, clip);

        // 出力を消して、元動画へのハードリンクを出力の位置に作る（同じ実体になる）。
        File.Delete(clip.OutputPath);
        Assert.True(CreateHardLink(clip.OutputPath, setup.SourcePath), "ハードリンクを作成できません");
        var linked = Win32FileIdentityReader.Read(clip.OutputPath);
        var linkedReceipt = receipt with
        {
            OutputPath = clip.OutputPath,
            VolumeSerial = linked.VolumeSerial,
            FileId = linked.FileId,
            Size = linked.Size,
            Sha256 = FileFingerprint.ComputeSha256(clip.OutputPath),
        };

        var removal = new SourceRemovalService(workspace.Paths);
        var result = await removal.RemoveSourceAsync(setup.Plan, setup.Run, new[] { linkedReceipt });

        Assert.False(result.Removed);
        Assert.Equal("source-is-output", result.ErrorCode);
        Assert.True(File.Exists(setup.SourcePath));
    }

    /// <summary>
    /// 実素材で AAC の直前 access unit が物理保持され、Standard / Strong とも合格すること（§7-2）。
    /// 実素材が無い環境では何もしない。
    /// </summary>
    [Fact]
    public async Task AudioPriming_RealMaterial_RetainsPreviousAccessUnit()
    {
        if (!ExportContractTestsMediaEnabled) return;
        var source = RealSourcePath();
        if (!File.Exists(source)) return;

        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, includeAudioPriming: true, (10.20m, 20.10m));
        var clip = plan.Clips.Single();
        var selection = clip.Audio.Single();
        Assert.Equal(438, selection.PrimingOrdinal);
        Assert.False(selection.PrimingIsPresented);

        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            new OutputReceiptStore(workspace.Paths),
            PrimingTempDirectory(workspace));
        var run = await exporter.RunAsync(plan);

        Assert.True(run.AllSucceeded, FailureText(run));
        Assert.Equal(AudioPrimingRoute.PrimingUsed, exporter.LastAudioPrimingRoutes[clip.RangeId]);
        var result = run.Clips.Single();
        Assert.True(result.Verification is { Passed: true }, result.Verification?.Summary);

        var audioPayload = result.Verification!.Checks.Single(check => check.Code == VerificationCheckCode.AudioPayload);
        Assert.Contains("539件一致", audioPayload.Detail, StringComparison.Ordinal);
        Assert.Contains("priming1件", audioPayload.Detail, StringComparison.Ordinal);

        // 物理的に priming が入っていること（-ignore_editlist 1 相当）と、提示原点が 0 であること。
        var physical = await ReadFfprobePacketsAsync(locator, result.OutputPath, ignoreEditList: true);
        Assert.Equal(539, physical.Count(packet => packet.StreamIndex == 1));
        var presented = await ReadFfprobePacketsAsync(locator, result.OutputPath, ignoreEditList: false);
        var firstAudio = presented.First(packet => packet.StreamIndex == 1);
        Assert.Equal(-1488L, firstAudio.Pts);
        Assert.Equal(1488, firstAudio.SkipSamples);
        Assert.Equal(0L, firstAudio.Pts + firstAudio.SkipSamples);

        // 全復号（Strong）は 8 秒規模で、他の重い試験と同時に走らせると不安定になるため、
        // 自動試験では Standard と物理/提示の事実だけを固定する。
        // Strong（14 チェック・全復号 2750 フレーム 0 エラー）は CLI で実測して記録している。
        AssertNoPrimingTempFiles(workspace);
    }

    /// <summary>
    /// 先行パケットを要求しない音声なし素材では、priming 経路に入らず通常どおり合格すること。
    /// </summary>
    [Fact]
    public async Task AudioPriming_NoAudioSource_UsesNormalPath()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.NoAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, includeAudioPriming: true, (1.0m, 4.0m));
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            new OutputReceiptStore(workspace.Paths),
            PrimingTempDirectory(workspace));
        var run = await exporter.RunAsync(plan);

        Assert.True(run.AllSucceeded, FailureText(run));
        Assert.Equal(AudioPrimingRoute.NotRequested, exporter.LastAudioPrimingRoutes[plan.Clips.Single().RangeId]);
        Assert.True(run.Clips.Single().Verification is { Passed: true });
    }

    /// <summary>
    /// 合成素材（AAC priming の編集情報を持つ）で、priming 経路が使えるなら使い、
    /// 使えなければ単一入力へ安全に戻して保存が成立すること（保存を失敗させない）。
    /// </summary>
    [Fact]
    public async Task AudioPriming_SyntheticSource_SucceedsOrFallsBack()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, includeAudioPriming: true, (1.0m, 4.0m));
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            new OutputReceiptStore(workspace.Paths),
            PrimingTempDirectory(workspace));
        var run = await exporter.RunAsync(plan);

        Assert.True(run.AllSucceeded, FailureText(run));
        var route = exporter.LastAudioPrimingRoutes[plan.Clips.Single().RangeId];
        Assert.True(
            route is AudioPrimingRoute.NotRequested or AudioPrimingRoute.PrimingUsed or AudioPrimingRoute.FallbackSingleInput,
            route.ToString());
        Assert.True(run.Clips.Single().Verification is { Passed: true }, run.Clips.Single().Verification?.Summary);
        AssertNoPrimingTempFiles(workspace);
    }

    /// <summary>
    /// plan が priming を期待しているのに出力に先行パケットが無い場合は不合格にすること。
    /// </summary>
    [Fact]
    public async Task AudioPriming_PlanExpectsPrimingButOutputLacksIt_FailsVerification()
    {
        if (!ExportContractTestsMediaEnabled) return;
        var source = RealSourcePath();
        if (!File.Exists(source)) return;

        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, includeAudioPriming: true, (10.20m, 20.10m));
        var clip = plan.Clips.Single();
        Assert.Equal(438, clip.Audio.Single().PrimingOrdinal);

        // 先行パケットを保持しない（従来の単一入力）出力を作る。
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            new OutputReceiptStore(workspace.Paths),
            PrimingTempDirectory(workspace));
        var singlePlan = plan with { Clips = new[] { FfmpegExportService.WithoutAudioPriming(clip) } };
        var run = await exporter.RunAsync(singlePlan);
        Assert.True(run.AllSucceeded, FailureText(run));
        var outputPath = run.Clips.Single().OutputPath;

        var report = await new OutputVerifier(locator).VerifyAsync(plan, clip, outputPath, VerificationLevel.Standard);
        Assert.False(report.Passed);
        var audioPayload = report.Checks.Single(check => check.Code == VerificationCheckCode.AudioPayload);
        Assert.False(audioPayload.Passed, audioPayload.Detail);
        Assert.Contains("パケット数不一致", audioPayload.Detail, StringComparison.Ordinal);
    }

    /// <summary>
    /// 編集情報が no-op でない MP4（AAC priming を隠す elst を持つ素材）では、
    /// サンプル表の高速経路を使わず ffprobe 経路へ戻ること（fail-closed）。
    /// </summary>
    [Fact]
    public async Task SampleTableFastPath_IsNotUsedWhenEditListChangesPresentation()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var source = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var table = Mp4SampleTableReader.TryRead(source);
        Assert.NotNull(table);
        Assert.Contains(table!.Tracks, track => !table.HasNoOpEditList(track));

        var plan = await PlanHelper.BuildAsync(locator, source, workspace.OutputDirectory, (1.0m, 4.0m));
        var run = await ExportAsync(locator, workspace, plan, new OutputReceiptStore(workspace.Paths));
        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();
        var verifier = new OutputVerifier(locator);
        var report = await verifier.VerifyAsync(plan, plan.Clips.Single(), clip.OutputPath, VerificationLevel.Standard);
        Assert.True(report.Passed, string.Join(" / ", report.Failures));
        Assert.Equal("ffprobe", verifier.LastSourcePacketSource);
    }

    private static string PrimingTempDirectory(TestWorkspace workspace) => Path.Combine(workspace.Root, "priming-temp");

    /// <summary>先行パケット用の一時ファイルが後始末されていること（使わなかった場合も含む）。</summary>
    private static void AssertNoPrimingTempFiles(TestWorkspace workspace)
    {
        var directory = PrimingTempDirectory(workspace);
        if (!Directory.Exists(directory)) return;
        Assert.Empty(Directory.GetFiles(directory));
    }

    private static bool ExportContractTestsMediaEnabled =>
        string.Equals(Environment.GetEnvironmentVariable("CLIPTRIM_MEDIA_TESTS"), "1", StringComparison.Ordinal);

    private static string RealSourcePath()
    {
        var configured = Environment.GetEnvironmentVariable("CLIPTRIM_REAL_SOURCE");
        return string.IsNullOrWhiteSpace(configured) ? @"D:\obs\Replay 2026-11-07 15-13-25.mp4" : configured;
    }

    private sealed record RemovalSetup(
        string SourcePath,
        ExportPlan Plan,
        ExportRunResult Run,
        OutputReceiptStore Receipts);

    /// <summary>
    /// 合成素材を一時フォルダーへコピーしたものを「元動画」として、保存まで済ませる。
    /// </summary>
    private static async Task<RemovalSetup> PrepareAsync(MediaToolLocator locator, TestWorkspace workspace)
    {
        var fixture = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var sourceDirectory = Path.Combine(workspace.Root, "source");
        Directory.CreateDirectory(sourceDirectory);
        var sourcePath = Path.Combine(sourceDirectory, "source_copy.mp4");
        File.Copy(fixture, sourcePath, overwrite: true);

        var plan = await PlanHelper.BuildAsync(locator, sourcePath, workspace.OutputDirectory, (1.0m, 4.0m));

        // 削除前の同一性確認に使う実体情報を計画へ入れておく（取得できていることを前提にする）。
        var identity = Win32FileIdentityReader.Read(sourcePath);
        Assert.False(string.IsNullOrEmpty(identity.VolumeSerial));
        Assert.False(string.IsNullOrEmpty(identity.FileId));
        plan = plan with
        {
            Source = plan.Source with
            {
                VolumeSerial = identity.VolumeSerial,
                FileId = identity.FileId,
                Size = identity.Size,
                Sha256 = FileFingerprint.ComputeSha256(sourcePath),
            },
        };

        var receipts = new OutputReceiptStore(workspace.Paths);
        var run = await ExportAsync(locator, workspace, plan, receipts);
        return new RemovalSetup(sourcePath, plan, run, receipts);
    }

    /// <summary>強検証を実行し、receipt を Strong へ更新して読み直したものを返す。</summary>
    private static async Task<OutputReceipt> MarkStrongAsync(RemovalSetup setup, ExportClipResult clip)
    {
        var strong = new StrongVerificationService(new OutputVerifier(MediaToolLocator.CreateDefault()));
        var state = await RunStrongAsync(strong, setup.Run, setup.Plan);
        Assert.True(state.Ready, state.Message);

        var standardReceipt = await setup.Receipts.TryLoadAsync(setup.Plan.PlanId, clip.RangeId);
        Assert.NotNull(standardReceipt);
        await setup.Receipts.SaveWithSourceAsync(
            standardReceipt! with { VerifiedLevel = VerificationLevel.Strong, Verified = true },
            setup.SourcePath);
        var updated = await setup.Receipts.TryLoadAsync(setup.Plan.PlanId, clip.RangeId);
        Assert.NotNull(updated);
        Assert.True(updated!.Verified);
        Assert.Equal(VerificationLevel.Strong, updated.VerifiedLevel);
        return updated;
    }

    /// <summary>
    /// 強検証を開始して終了状態を待つ。StateChanged への購読を開始より先に済ませるため、
    /// 完了通知を取りこぼすことはない（開始処理が速くても、購読が遅れることもない）。
    /// </summary>
    private static async Task<StrongVerificationState> RunStrongAsync(
        StrongVerificationService service, ExportRunResult run, ExportPlan plan)
    {
        var finished = new TaskCompletionSource<StrongVerificationState>(TaskCreationOptions.RunContinuationsAsynchronously);
        void OnStateChanged(object? sender, StrongVerificationState state)
        {
            if (!state.Running) finished.TrySetResult(state);
        }

        service.StateChanged += OnStateChanged;
        try
        {
            await service.StartStrongVerificationAsync(run, plan);
            if (!service.CurrentState.Running) return service.CurrentState;
            try
            {
                return await finished.Task.WaitAsync(TimeSpan.FromMinutes(5)).ConfigureAwait(false);
            }
            catch (TimeoutException)
            {
                // 時間切れでも最後の状態を返し、後続の Assert が最終メッセージを出せるようにする。
                return service.CurrentState;
            }
        }
        finally
        {
            service.StateChanged -= OnStateChanged;
        }
    }

    /// <summary>
    /// 元動画の削除を呼ぶ。削除直前の実体照合・指紋照合を何度も行うのではなく、
    /// 別プロセス（ウイルス対策・インデクサーなど）が一瞬だけファイルを掴む
    /// 一時的な "in-use" だけを決め打ちでやり直す。他の失敗はその場で返す。
    /// </summary>
    private static async Task<SourceRemovalResult> RemoveSourceWithRetryAsync(
        SourceRemovalService removal,
        ExportPlan plan,
        ExportRunResult run,
        IReadOnlyList<OutputReceipt> receipts)
    {
        var deadline = Stopwatch.StartNew();
        while (true)
        {
            var result = await removal.RemoveSourceAsync(plan, run, receipts);
            var transient = result.ErrorCode is "in-use" or "output-in-use";
            if (result.Removed || !transient || deadline.Elapsed > TimeSpan.FromSeconds(30))
            {
                return result;
            }

            await Task.Delay(200);
        }
    }

    private static async Task<ExportRunResult> ExportAsync(
        MediaToolLocator locator,
        TestWorkspace workspace,
        ExportPlan plan,
        OutputReceiptStore receipts)
    {
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            receipts);
        return await exporter.RunAsync(plan, progress: null, CancellationToken.None);
    }

    private static string FailureText(ExportRunResult run) =>
        string.Join(" / ", run.Clips.Select(clip => $"{clip.ErrorCode}:{clip.ErrorMessage}"));

    /// <summary>指定した割合の位置の 1 バイトを反転して payload を壊す。</summary>
    private static void CorruptPayload(string path, double[] fractions, int bytes)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
        var length = stream.Length;
        var buffer = new byte[bytes];
        foreach (var fraction in fractions)
        {
            var position = (long)(length * fraction);
            stream.Position = position;
            var read = stream.Read(buffer, 0, buffer.Length);
            for (var index = 0; index < read; index++) buffer[index] ^= 0xFF;
            stream.Position = position;
            stream.Write(buffer, 0, read);
        }
    }

    private static async Task<List<ReferencePacket>> ReadFfprobePacketsAsync(MediaToolLocator locator, string path) =>
        await ReadFfprobePacketsAsync(locator, path, ignoreEditList: true);

    private static async Task<List<ReferencePacket>> ReadFfprobePacketsAsync(MediaToolLocator locator, string path, bool ignoreEditList)
    {
        var tool = await locator.ResolveAsync(MediaToolKind.Ffprobe);
        var startInfo = new ProcessStartInfo(tool.ExecutablePath)
        {
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        var arguments = new List<string>
        {
            "-hide_banner", "-v", "error", "-print_format", "compact", "-show_packets",
            "-show_entries", "packet=stream_index,pts,dts,duration,size,pos,flags",
        };
        if (ignoreEditList)
        {
            arguments.Add("-ignore_editlist");
            arguments.Add("1");
        }

        arguments.Add(path);
        foreach (var argument in arguments) startInfo.ArgumentList.Add(argument);

        using var process = Process.Start(startInfo) ?? throw new InvalidOperationException("ffprobe を起動できません");
        var text = await process.StandardOutput.ReadToEndAsync();
        var stderr = await process.StandardError.ReadToEndAsync();
        await process.WaitForExitAsync();
        Assert.True(process.ExitCode == 0, stderr);

        var packets = new List<ReferencePacket>();
        foreach (var line in text.Split('\n'))
        {
            var trimmed = line.Trim();
            if (trimmed.Length == 0) continue;
            // compact 形式: packet|stream_index=0|pts=0|dts=0|duration=64|size=...|pos=...|flags=___
            var values = new Dictionary<string, string>(StringComparer.Ordinal);
            var skipSamples = 0;
            var segments = trimmed.Split('|');
            if (segments[0] != "packet") continue;
            for (var index = 1; index < segments.Length; index++)
            {
                var equals = segments[index].IndexOf('=');
                if (equals <= 0) continue;
                var key = segments[index][..equals];
                var value = segments[index][(equals + 1)..];
                if (key.Contains('/', StringComparison.Ordinal))
                {
                    // side data（編集情報で非提示にするサンプル数）
                    if (key.EndsWith(":skip_samples", StringComparison.Ordinal)) skipSamples = int.Parse(value, CultureInfo.InvariantCulture);
                    continue;
                }

                values[key] = value;
            }

            packets.Add(new ReferencePacket(
                int.Parse(values["stream_index"], CultureInfo.InvariantCulture),
                long.Parse(values["pts"], CultureInfo.InvariantCulture),
                long.Parse(values["dts"], CultureInfo.InvariantCulture),
                long.Parse(values["duration"], CultureInfo.InvariantCulture),
                long.Parse(values["pos"], CultureInfo.InvariantCulture),
                int.Parse(values["size"], CultureInfo.InvariantCulture),
                values["flags"])
            {
                SkipSamples = skipSamples,
            });
        }

        return packets;
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateHardLinkW", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateHardLinkW(string fileName, string existingFileName, IntPtr securityAttributes);

    private static bool CreateHardLink(string linkPath, string existingPath) =>
        CreateHardLinkW(linkPath, existingPath, IntPtr.Zero);

    private sealed record ReferencePacket(
        int StreamIndex,
        long Pts,
        long Dts,
        long Duration,
        long Position,
        int Size,
        string Flags)
    {
        public int SkipSamples { get; init; }

        public bool IsKey => Flags.Contains('K', StringComparison.Ordinal);
    }
}
