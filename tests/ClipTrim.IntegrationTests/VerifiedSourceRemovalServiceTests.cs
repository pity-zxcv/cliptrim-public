using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Desktop.Services;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Win32;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 元動画削除ゲートの入口（VerifiedSourceRemovalService）の試験（technical-spec §9、learning-plan §2 A3）。
/// <para>
/// receipt は UI から渡せない（<see cref="ISourceRemovalService"/> が receipt を引数に持たない）。
/// 削除の可否は保存領域の receipt だけを根拠に決まる、という契約を固定する。
/// 検証を弱める方向の変更（欠けた receipt での削除、強検証前の削除、記録と食い違う出力での削除）は
/// すべて拒否されることを確認する。
/// </para>
/// </summary>
public sealed class VerifiedSourceRemovalServiceTests
{
    /// <summary>保存領域に receipt が 1 件も無ければ削除しない（fail-closed）。</summary>
    [Fact]
    public async Task MissingReceipt_RefusesRemovalAndKeepsSource()
    {
        using var workspace = new TestWorkspace();
        var plan = CreatePlan(workspace, "missing");
        var run = Result(plan);
        var service = CreateService(workspace);
        await WriteSourceAsync(plan);

        var result = await service.RemoveSourceAsync(plan, run);

        Assert.False(result.Removed);
        Assert.Equal("receipt-missing", result.ErrorCode);
        Assert.Equal(0L, result.FreedBytes);
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>
    /// 保存計画に 2 件あるのに receipt が 1 件しか無ければ削除しない。
    /// 「揃っている分だけ消す」方向へ緩めないことの確認。
    /// </summary>
    [Fact]
    public async Task PartialReceipts_RefuseRemoval()
    {
        using var workspace = new TestWorkspace();
        var plan = CreateTwoClipPlan(workspace, "partial");
        var service = CreateService(workspace);
        var store = new OutputReceiptStore(workspace.Paths);
        await WriteSourceAsync(plan);
        await store.SaveWithSourceAsync(DummyReceipt(plan, plan.Clips[0]), plan.Source.CanonicalPath);

        var result = await service.RemoveSourceAsync(plan, Result(plan));

        Assert.False(result.Removed);
        Assert.Equal("receipt-missing", result.ErrorCode);
        Assert.True(File.Exists(plan.Source.CanonicalPath));
    }

    /// <summary>保存領域の receipt が Standard のままなら削除しない（強検証が済むまで待つ）。</summary>
    [Fact]
    public async Task StandardReceipt_RefusesRemovalUntilStrongVerification()
    {
        using var workspace = new TestWorkspace();
        var plan = CreatePlan(workspace, "standard");
        var store = new OutputReceiptStore(workspace.Paths);
        await WriteSourceAsync(plan);
        await store.SaveWithSourceAsync(
            DummyReceipt(plan, plan.Clips[0]) with { VerifiedLevel = VerificationLevel.Standard, Verified = false },
            plan.Source.CanonicalPath);

        var result = await CreateService(workspace).RemoveSourceAsync(plan, Result(plan));

        Assert.False(result.Removed);
        Assert.Equal("not-strong-verified", result.ErrorCode);
        Assert.True(File.Exists(plan.Source.CanonicalPath));
    }

    /// <summary>Strong でも Verified=false（検証を通っていない記録）なら削除しない。</summary>
    [Fact]
    public async Task UnverifiedStrongReceipt_RefusesRemoval()
    {
        using var workspace = new TestWorkspace();
        var plan = CreatePlan(workspace, "unverified");
        var store = new OutputReceiptStore(workspace.Paths);
        await WriteSourceAsync(plan);
        await store.SaveWithSourceAsync(
            DummyReceipt(plan, plan.Clips[0]) with { Verified = false },
            plan.Source.CanonicalPath);

        var result = await CreateService(workspace).RemoveSourceAsync(plan, Result(plan));

        Assert.False(result.Removed);
        Assert.Equal("not-strong-verified", result.ErrorCode);
        Assert.True(File.Exists(plan.Source.CanonicalPath));
    }

    /// <summary>
    /// 通しの合格経路: 保存領域の receipt が全件 Strong で、出力・元動画の実体と内容指紋が一致するときだけ
    /// 元動画を削除する。あわせて「引数で receipt を渡す経路が無い」ことを型で確認する。
    /// </summary>
    [Fact]
    public async Task StrongReceipts_DeleteSourceOnlyAfterIdentityMatches()
    {
        using var workspace = new TestWorkspace();
        var plan = CreateRealPlan(workspace, "success");
        var store = new OutputReceiptStore(workspace.Paths);
        await store.SaveWithSourceAsync(StrongReceipt(plan, plan.Clips[0]), plan.Source.CanonicalPath);
        var service = CreateService(workspace);

        // 入口の型は receipt を受け取らない（UI が組み立てた receipt を渡せない）。
        var publicContract = typeof(ISourceRemovalService).GetMethod(nameof(ISourceRemovalService.RemoveSourceAsync));
        Assert.NotNull(publicContract);
        Assert.DoesNotContain(
            publicContract!.GetParameters(),
            parameter => typeof(IReadOnlyList<OutputReceipt>).IsAssignableFrom(parameter.ParameterType));

        var result = await service.RemoveSourceAsync(plan, Result(plan));

        Assert.True(result.Removed, result.ErrorMessage);
        Assert.Equal(plan.Source.Size, result.FreedBytes);
        Assert.False(File.Exists(plan.Source.CanonicalPath));
        Assert.True(File.Exists(plan.Clips[0].OutputFileName), "出力が消えています");
    }

    /// <summary>
    /// 記録の出力内容が実体と食い違う（保存後に改変された）なら削除しない。
    /// receipt を読み直しても照合が弱まらないことの確認。
    /// </summary>
    [Fact]
    public async Task TamperedOutput_RefusesRemoval()
    {
        using var workspace = new TestWorkspace();
        var plan = CreateRealPlan(workspace, "tampered");
        var store = new OutputReceiptStore(workspace.Paths);
        await store.SaveWithSourceAsync(StrongReceipt(plan, plan.Clips[0]), plan.Source.CanonicalPath);
        var outputPath = plan.Clips[0].OutputFileName;
        var bytes = await File.ReadAllBytesAsync(outputPath);
        bytes[bytes.Length / 2] ^= 0xFF;
        await File.WriteAllBytesAsync(outputPath, bytes);

        var result = await CreateService(workspace).RemoveSourceAsync(plan, Result(plan));

        Assert.False(result.Removed);
        Assert.Equal("output-changed", result.ErrorCode);
        Assert.True(File.Exists(plan.Source.CanonicalPath));
    }

    private static VerifiedSourceRemovalService CreateService(TestWorkspace workspace) =>
        new(new SourceRemovalService(workspace.Paths), new OutputReceiptStore(workspace.Paths));

    /// <summary>元動画のダミー（実体照合の手前で止まる試験用）。</summary>
    private static async Task WriteSourceAsync(ExportPlan plan) =>
        await File.WriteAllBytesAsync(plan.Source.CanonicalPath, new byte[16]);

    private static ExportPlan CreatePlan(TestWorkspace workspace, string id)
    {
        var source = new SourceIdentity(
            Path.Combine(workspace.Root, id + "_source.mp4"),
            "volume",
            "source",
            16,
            DateTimeOffset.UtcNow,
            DateTimeOffset.UtcNow,
            new string('a', 64));
        var clip = new ExportClip(
            Guid.NewGuid(),
            Path.Combine(workspace.OutputDirectory, id + "_clip01.mp4"),
            "clip01",
            1,
            0,
            1,
            1,
            new VideoSelection(0, 0, 1, 0, 1),
            Array.Empty<AudioTrackSelection>(),
            2,
            2);
        return new ExportPlan(id, source, 1, 1, new TimeBase(1, 240), workspace.OutputDirectory, new[] { clip }, DateTimeOffset.UtcNow);
    }

    private static ExportPlan CreateTwoClipPlan(TestWorkspace workspace, string id)
    {
        var plan = CreatePlan(workspace, id);
        var second = plan.Clips[0] with
        {
            RangeId = Guid.NewGuid(),
            OutputFileName = Path.Combine(workspace.OutputDirectory, id + "_clip02.mp4"),
            DisplayName = "clip02",
            OrdinalInList = 2,
        };
        return plan with { Clips = new[] { plan.Clips[0], second } };
    }

    /// <summary>実体・内容指紋の照合まで通る計画（出力と元動画を実際に作る）。</summary>
    private static ExportPlan CreateRealPlan(TestWorkspace workspace, string id)
    {
        Directory.CreateDirectory(workspace.OutputDirectory);
        var sourcePath = Path.Combine(workspace.Root, id + "_source.mp4");
        File.WriteAllBytes(sourcePath, Enumerable.Repeat((byte)0x1, 64).ToArray());

        var outputPath = Path.Combine(workspace.OutputDirectory, id + "_clip01.mp4");
        File.WriteAllBytes(outputPath, Enumerable.Repeat((byte)0x2, 32).ToArray());

        var identity = Win32FileIdentityReader.Read(sourcePath);
        var source = new SourceIdentity(
            sourcePath,
            identity.VolumeSerial,
            identity.FileId,
            identity.Size,
            DateTimeOffset.UtcNow,
            DateTimeOffset.UtcNow,
            FileFingerprint.ComputeSha256(sourcePath));
        var clip = new ExportClip(
            Guid.NewGuid(),
            outputPath,
            "clip01",
            1,
            0,
            1,
            1,
            new VideoSelection(0, 0, 1, 0, 1),
            Array.Empty<AudioTrackSelection>(),
            2,
            2);
        return new ExportPlan(id, source, 1, 1, new TimeBase(1, 240), workspace.OutputDirectory, new[] { clip }, DateTimeOffset.UtcNow);
    }

    /// <summary>
    /// 出力の実体を読まずに組み立てる Strong receipt（<see cref="StrongReceipt"/> を作れない試験用）。
    /// ゲートが receipt の件数・強検証レベルだけを見る段階の試験で使い、実体照合まで通す試験では使わない。
    /// </summary>
    private static OutputReceipt DummyReceipt(ExportPlan plan, ExportClip clip) =>
        new(
            clip.RangeId,
            clip.OutputFileName,
            "volume",
            "output",
            new string('b', 64),
            2,
            plan.PlanId,
            plan.EditRevision,
            DateTimeOffset.UtcNow,
            VerificationLevel.Strong,
            true,
            plan.Source.Sha256);

    /// <summary>実体と内容指紋が現在の出力と一致する Strong receipt。</summary>
    private static OutputReceipt StrongReceipt(ExportPlan plan, ExportClip clip)
    {
        var identity = Win32FileIdentityReader.Read(clip.OutputFileName);
        return new OutputReceipt(
            clip.RangeId,
            clip.OutputFileName,
            identity.VolumeSerial,
            identity.FileId,
            FileFingerprint.ComputeSha256(clip.OutputFileName),
            identity.Size,
            plan.PlanId,
            plan.EditRevision,
            DateTimeOffset.UtcNow,
            VerificationLevel.Strong,
            true,
            plan.Source.Sha256);
    }

    private static ExportRunResult Result(ExportPlan plan) =>
        new(
            plan.PlanId,
            plan.Clips
                .Select(clip => new ExportClipResult(
                    clip.RangeId,
                    clip.OutputFileName,
                    true,
                    2,
                    new VerificationReport(DateTimeOffset.UtcNow, VerificationLevel.Strong, true, Array.Empty<VerificationCheck>(), "test", "1"),
                    null,
                    null))
                .ToList(),
            false,
            DateTimeOffset.UtcNow);
}
