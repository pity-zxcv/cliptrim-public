using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Desktop.Services;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.IntegrationTests;

public sealed class ReceiptVerificationServiceTests
{
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task PreviousRunCompletion_DoesNotPromoteCurrentReceipt(bool samePlan)
    {
        using var workspace = new TestWorkspace();
        var store = new OutputReceiptStore(workspace.Paths);
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, store);
        var first = CreatePlan(workspace, "first");
        var second = samePlan ? first : first with { PlanId = "second", EditRevision = 2 };
        var oldRun = Guid.NewGuid();
        var newRun = Guid.NewGuid();
        await store.SaveAsync(Receipt(second));
        var observed = new List<StrongVerificationState>();
        service.StateChanged += (_, state) => observed.Add(state);

        await service.StartStrongVerificationAsync(Result(first), first, verificationRunId: oldRun);
        await service.StartStrongVerificationAsync(Result(second), second, verificationRunId: newRun);
        inner.Emit(Complete(first, oldRun));

        // 正しい新実行の通知をbarrierとして待ち、古い通知の処理後に確認する。
        await EmitAndWaitAsync(service, inner, new StrongVerificationState(true, false, .5, "new progress")
            { PlanId = second.PlanId, VerificationRunId = newRun });
        Assert.False(service.CurrentState.Ready);
        Assert.Equal(newRun, service.CurrentState.VerificationRunId);
        Assert.Equal(VerificationLevel.Standard, (await store.TryLoadAsync(second.PlanId, second.Clips[0].RangeId))!.VerifiedLevel);
        Assert.DoesNotContain(observed, state => state.Ready);

        var ready = await EmitAndWaitAsync(service, inner, Complete(second, newRun));
        Assert.True(ready.Ready);
        Assert.Equal(VerificationLevel.Strong, (await store.TryLoadAsync(second.PlanId, second.Clips[0].RangeId))!.VerifiedLevel);
    }

    [Fact]
    public async Task WrongPlanWithCurrentRunId_IsIgnored()
    {
        using var workspace = new TestWorkspace();
        var store = new OutputReceiptStore(workspace.Paths);
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, store);
        var plan = CreatePlan(workspace, "current");
        var id = Guid.NewGuid();
        await store.SaveAsync(Receipt(plan));
        await service.StartStrongVerificationAsync(Result(plan), plan, verificationRunId: id);
        inner.Emit(Complete(plan with { PlanId = "other" }, id));
        await EmitAndWaitAsync(service, inner, new StrongVerificationState(true, false, .5, "barrier")
            { PlanId = plan.PlanId, VerificationRunId = id });
        Assert.False(service.CurrentState.Ready);
        Assert.Equal(VerificationLevel.Standard, (await store.TryLoadAsync(plan.PlanId, plan.Clips[0].RangeId))!.VerifiedLevel);
    }

    [Fact]
    public async Task Ready_IsPublishedOnlyAfterReceiptIsPersisted()
    {
        using var workspace = new TestWorkspace();
        var store = new OutputReceiptStore(workspace.Paths);
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, store);
        var plan = CreatePlan(workspace, "current");
        var id = Guid.NewGuid();
        await store.SaveAsync(Receipt(plan));
        var persistedAtReady = false;
        service.StateChanged += (_, state) =>
        {
            if (state.Ready)
                persistedAtReady = store.TryLoadAsync(plan.PlanId, plan.Clips[0].RangeId).GetAwaiter().GetResult() is
                    { Verified: true, VerifiedLevel: VerificationLevel.Strong };
        };
        await service.StartStrongVerificationAsync(Result(plan), plan, verificationRunId: id);
        Assert.True((await EmitAndWaitAsync(service, inner, Complete(plan, id))).Ready);
        Assert.True(persistedAtReady);
    }

    [Fact]
    public async Task MissingReceipt_LeavesDeletionDisabled()
    {
        using var workspace = new TestWorkspace();
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, new OutputReceiptStore(workspace.Paths));
        var plan = CreatePlan(workspace, "current");
        var id = Guid.NewGuid();
        await service.StartStrongVerificationAsync(Result(plan), plan, verificationRunId: id);
        var state = await EmitAndWaitAsync(service, inner, Complete(plan, id));
        Assert.False(state.Ready);
        Assert.False(state.Running);
    }

    [Fact]
    public async Task ReceiptWriteFailure_NeverPublishesReady()
    {
        using var workspace = new TestWorkspace();
        var store = new OutputReceiptStore(workspace.Paths);
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, store);
        var plan = CreatePlan(workspace, "current");
        var id = Guid.NewGuid();
        await store.SaveAsync(Receipt(plan));
        await service.StartStrongVerificationAsync(Result(plan), plan, verificationRunId: id);
        var receiptPath = Directory.GetFiles(workspace.Paths.ReceiptsDirectory, "*.json").Single();
        using var readLock = new FileStream(receiptPath, FileMode.Open, FileAccess.Read, FileShare.Read);
        var state = await EmitAndWaitAsync(service, inner, Complete(plan, id));
        Assert.False(state.Ready);
        Assert.False(state.Running);
        Assert.Equal(VerificationLevel.Standard, (await store.TryLoadAsync(plan.PlanId, plan.Clips[0].RangeId))!.VerifiedLevel);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task MismatchedReceipt_IsNotPromoted(bool wrongRevision)
    {
        using var workspace = new TestWorkspace();
        var store = new OutputReceiptStore(workspace.Paths);
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, store);
        var plan = CreatePlan(workspace, "current");
        var id = Guid.NewGuid();
        var receipt = Receipt(plan);
        await store.SaveAsync(wrongRevision ? receipt with { EditRevision = 99 }
            : receipt with { OutputPath = Path.Combine(workspace.OutputDirectory, "other.mp4") });
        await service.StartStrongVerificationAsync(Result(plan), plan, verificationRunId: id);
        Assert.False((await EmitAndWaitAsync(service, inner, Complete(plan, id))).Ready);
        Assert.Equal(VerificationLevel.Standard, (await store.TryLoadAsync(plan.PlanId, plan.Clips[0].RangeId))!.VerifiedLevel);
    }

    [Fact]
    public async Task FingerprintAddedByExporter_IsPreservedForUiPlanWithoutFingerprint()
    {
        using var workspace = new TestWorkspace();
        var store = new OutputReceiptStore(workspace.Paths);
        var inner = new ControlledVerification();
        var service = new ReceiptVerificationService(inner, store);
        var original = CreatePlan(workspace, "current");
        var uiPlan = original with { Source = original.Source with { Sha256 = string.Empty } };
        await store.SaveAsync(Receipt(original));
        var id = Guid.NewGuid();
        await service.StartStrongVerificationAsync(Result(uiPlan), uiPlan, verificationRunId: id);
        Assert.True((await EmitAndWaitAsync(service, inner, Complete(uiPlan, id))).Ready);
        Assert.Equal(original.Source.Sha256, (await store.TryLoadAsync(uiPlan.PlanId, uiPlan.Clips[0].RangeId))!.SourceSha256);
    }

    private static ExportPlan CreatePlan(TestWorkspace workspace, string id)
    {
        var source = new SourceIdentity(Path.Combine(workspace.Root, "source.mp4"), "volume", "source", 3,
            DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, new string('a', 64));
        var clip = new ExportClip(Guid.NewGuid(), "clip.mp4", "clip", 1, 0, 1, 1,
            new VideoSelection(0, 0, 1, 0, 1), Array.Empty<AudioTrackSelection>(), 2, 2);
        return new ExportPlan(id, source, 1, 1, new TimeBase(1, 240), workspace.OutputDirectory, new[] { clip }, DateTimeOffset.UtcNow);
    }

    private static ExportRunResult Result(ExportPlan plan) => new(plan.PlanId,
        plan.Clips.Select(c => new ExportClipResult(c.RangeId, Path.Combine(plan.OutputDirectory, c.OutputFileName), true, 2,
            new VerificationReport(DateTimeOffset.UtcNow, VerificationLevel.Strong, true, Array.Empty<VerificationCheck>(), "test", "1"), null, null)).ToList(),
        false, DateTimeOffset.UtcNow);

    private static OutputReceipt Receipt(ExportPlan plan) => new(plan.Clips[0].RangeId,
        Path.Combine(plan.OutputDirectory, plan.Clips[0].OutputFileName), "volume", "output", new string('b', 64), 2,
        plan.PlanId, plan.EditRevision, DateTimeOffset.UtcNow, VerificationLevel.Standard, true, plan.Source.Sha256);

    private static StrongVerificationState Complete(ExportPlan plan, Guid id) =>
        new(false, true, 1, "complete", Result(plan).Clips) { PlanId = plan.PlanId, VerificationRunId = id };

    private static async Task<StrongVerificationState> EmitAndWaitAsync(
        ReceiptVerificationService service, ControlledVerification inner, StrongVerificationState state)
    {
        var completed = new TaskCompletionSource<StrongVerificationState>(TaskCreationOptions.RunContinuationsAsynchronously);
        void Observe(object? _, StrongVerificationState value)
        {
            if (value.VerificationRunId == state.VerificationRunId
                && (!state.Ready || !value.Running)) completed.TrySetResult(value);
        }
        service.StateChanged += Observe;
        try
        {
            inner.Emit(state);
            return await completed.Task.WaitAsync(TimeSpan.FromSeconds(5));
        }
        finally { service.StateChanged -= Observe; }
    }

    private sealed class ControlledVerification : ISourceDeletionService
    {
        public StrongVerificationState CurrentState { get; private set; } = new(false, false, null, null);
        public event EventHandler<StrongVerificationState>? StateChanged;
        public Task<StrongVerificationState> StartStrongVerificationAsync(ExportRunResult result, ExportPlan plan,
            CancellationToken cancellationToken = default, Guid? verificationRunId = null) => Task.FromResult(CurrentState);
        public void Emit(StrongVerificationState state) { CurrentState = state; StateChanged?.Invoke(this, state); }
    }
}
