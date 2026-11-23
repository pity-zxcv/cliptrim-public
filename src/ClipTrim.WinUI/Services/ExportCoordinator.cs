using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.Services;

/// <summary>保存ジョブの状態（録画キューの表示にも使う）。</summary>
public enum ExportJobState
{
    /// <summary>実行待ち（別の録画の保存が終わるまで待機）。</summary>
    Queued,

    /// <summary>書き出し中。</summary>
    Running,

    /// <summary>全クリップを保存できた。</summary>
    Succeeded,

    /// <summary>一部だけ保存できた（未完了分あり）。</summary>
    Partial,

    /// <summary>キャンセル。</summary>
    Cancelled,

    /// <summary>失敗。</summary>
    Failed,
}

/// <summary>
/// 1 録画分の保存ジョブ（docs/auto-cut-learning-plan.md §10 M5: ExportCoordinator）。
/// 画面が別の録画へ移っても保存はここで生き続け、戻ったときに結果を復元するために
/// 計画と実行結果を控える。
/// </summary>
public sealed record ExportJobInfo(
    string PlanId,
    string SourcePath,
    string FileName,
    ExportJobState State,
    ExportPlan? Plan,
    ExportRunResult? Run,
    Guid VerificationRunId,
    bool VerificationStarted,
    bool DeletionBlocked,
    CancellationTokenSource CancelSource)
{
    /// <summary>終了しているか（保存中・待機中なら偽）。</summary>
    public bool IsFinished => State is ExportJobState.Succeeded or ExportJobState.Partial
        or ExportJobState.Cancelled or ExportJobState.Failed;
}

/// <summary>
/// 保存を 1 本ずつ直列に実行する係（learning-plan M5）。
/// </summary>
/// <remarks>
/// <para>
/// MainViewModel から保存・強検証の開始を切り出した担当。ジョブは投入順に必ず直列で実行される
/// （technical-spec §8「1 クリップずつ直列」を録画単位にも広げる）。画面が別の録画へ移っても
/// 保存と強検証の開始は続き、結果は <see cref="JobFor"/> で取り出せる。
/// </para>
/// <para>
/// 強検証の開始は「全成功の保存」の一部としてここで行う。ユーザーの居る・居ないに関わらず
/// 検証が走るので、戻った録画では削除ゲート（technical-spec §9）がそのまま使える。
/// </para>
/// </remarks>
public sealed class ExportCoordinator : IDisposable
{
    private readonly IExportService _export;
    private readonly ISourceDeletionService _verification;
    private readonly IUiDispatcher _ui;

    private readonly object _gate = new();
    private readonly Dictionary<string, ExportJobInfo> _jobs = new(StringComparer.OrdinalIgnoreCase);
    /// <summary>未完了のジョブ全部（同じ録画へ積み直されて _jobs から見えなくなった分も含む）。</summary>
    private readonly List<ExportJobInfo> _unfinished = new();
    private Task _tail = Task.CompletedTask;

    public ExportCoordinator(IExportService export, ISourceDeletionService verification, IUiDispatcher ui)
    {
        _export = export ?? throw new ArgumentNullException(nameof(export));
        _verification = verification ?? throw new ArgumentNullException(nameof(verification));
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
    }

    /// <summary>状態が変わったとき（UI スレッドへ Post して投げる）。</summary>
    public event EventHandler<ExportJobInfo>? StateChanged;

    /// <summary>実行待ちか実行中のジョブがあるか。</summary>
    public bool IsBusy
    {
        get
        {
            lock (_gate) return _unfinished.Count > 0;
        }
    }

    /// <summary>その録画の直近ジョブ（保存中・結果の復元に使う）。無ければ null。</summary>
    public ExportJobInfo? JobFor(string? sourcePath)
    {
        if (string.IsNullOrEmpty(sourcePath)) return null;
        lock (_gate)
        {
            return _jobs.TryGetValue(sourcePath, out var job) ? job : null;
        }
    }

    /// <summary>
    /// 保存計画をキューへ積む。必ず 1 本ずつ直列に実行される。
    /// 戻り値はこのジョブだけの実行結果（呼び出し側が画面を離れても実行は続く）。
    /// </summary>
    /// <param name="startVerification">
    /// 全成功のとき強検証を開始するか（再試行の保存は false: 一括強検証を持たないため）。
    /// </param>
    /// <param name="deletionBlocked">
    /// このジョブのあとでは元動画の削除を許さないか（再試行の保存で安全側に倒す。計画書 §10）。
    /// </param>
    public Task<ExportRunResult> EnqueueAsync(
        ExportPlan plan,
        string sourcePath,
        bool startVerification,
        bool deletionBlocked,
        IProgress<ExportProgress>? progress,
        CancellationToken cancellationToken)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(sourcePath);

        var info = new ExportJobInfo(
            plan.PlanId,
            sourcePath,
            Path.GetFileName(sourcePath),
            ExportJobState.Queued,
            plan,
            null,
            Guid.NewGuid(),
            startVerification,
            deletionBlocked,
            CancellationTokenSource.CreateLinkedTokenSource(cancellationToken));

        var completion = new TaskCompletionSource<ExportRunResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Task previous;
        lock (_gate)
        {
            _jobs[sourcePath] = info;
            _unfinished.Add(info);
            previous = _tail;
            _tail = completion.Task;
        }
        Publish(info);

        _ = RunAfter(previous, info, progress, completion);
        return completion.Task;
    }

    /// <summary>その録画の実行中ジョブをキャンセルする（録画を開き直したあとも効く）。</summary>
    public void Cancel(string? sourcePath)
    {
        if (string.IsNullOrEmpty(sourcePath)) return;
        List<CancellationTokenSource> sources;
        lock (_gate)
        {
            // 同じ録画に積み直された未完了ジョブも含めて全部止める。
            sources = _unfinished
                .Where(job => string.Equals(job.SourcePath, sourcePath, StringComparison.OrdinalIgnoreCase))
                .Select(job => job.CancelSource)
                .ToList();
        }
        foreach (var source in sources)
        {
            try
            {
                source.Cancel();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }

    /// <summary>実行待ち・実行中のジョブを全部キャンセルする（終了時）。</summary>
    public void CancelAll()
    {
        List<CancellationTokenSource> sources;
        lock (_gate)
        {
            sources = _unfinished.Select(job => job.CancelSource).ToList();
        }
        foreach (var source in sources)
        {
            try
            {
                source.Cancel();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }

    private async Task RunAfter(
        Task previous,
        ExportJobInfo queued,
        IProgress<ExportProgress>? progress,
        TaskCompletionSource<ExportRunResult> completion)
    {
        // 前のジョブの終了を待つ（直列）。待っている間もキャンセルは効く。
        // 前のジョブが失敗・キャンセルでもこのジョブは必ず実行する（待ちで握り潰すと
        // _tail の連鎖が止まり、以後の保存が全部起きなくなる）。
        try
        {
            await previous.ConfigureAwait(false);
        }
        catch (Exception)
        {
        }

        var plan = queued.Plan!;
        var running = queued with { State = ExportJobState.Running };
        Record(running);
        try
        {
            // 待っている間にキャンセルされたジョブは開始しない（サービス側のトークン確認だけに頼らない）。
            running.CancelSource.Token.ThrowIfCancellationRequested();
            var run = await _export.RunAsync(plan, progress, running.CancelSource.Token).ConfigureAwait(false);
            var state = run.AllSucceeded ? ExportJobState.Succeeded
                : run.Cancelled ? ExportJobState.Cancelled
                : ExportJobState.Partial;
            Record(running with { State = state, Run = run });

            // 全成功なら強検証は保存ジョブの一部としてここで開始する（画面が居なくても進む）。
            if (queued.VerificationStarted && run.AllSucceeded)
            {
                try
                {
                    _ = _verification.StartStrongVerificationAsync(run, plan, verificationRunId: queued.VerificationRunId);
                }
                catch (Exception)
                {
                    // 強検証の開始に失敗しても保存結果は失わない（削除は Ready にならず止まる。安全側）。
                }
            }

            completion.TrySetResult(run);
        }
        catch (OperationCanceledException)
        {
            var cancelled = new ExportRunResult(plan.PlanId, Array.Empty<ExportClipResult>(), true, DateTimeOffset.UtcNow);
            Record(running with { State = ExportJobState.Cancelled, Run = cancelled });
            completion.TrySetCanceled();
        }
        catch (Exception exception)
        {
            var failed = new ExportRunResult(plan.PlanId, Array.Empty<ExportClipResult>(), false, DateTimeOffset.UtcNow);
            Record(running with { State = ExportJobState.Failed, Run = failed });
            completion.TrySetException(exception);
        }
        finally
        {
            // キャンセル源は投入側で作り、ジョブ側で確実に捨てる。完了・キャンセル済みの
            // ジョブが呼び出し側トークンへのリンク登録をリークし続けないようにする。
            lock (_gate)
            {
                _unfinished.RemoveAll(job => job.VerificationRunId == queued.VerificationRunId);
            }
            queued.CancelSource.Dispose();
        }
    }

    private void Record(ExportJobInfo info)
    {
        lock (_gate)
        {
            // 同じ録画に後から積まれたジョブを古い遷移で上書きしない。
            if (_jobs.TryGetValue(info.SourcePath, out var current) && current.PlanId != info.PlanId)
            {
                return;
            }
            _jobs[info.SourcePath] = info;
        }
        Publish(info);
    }

    private void Publish(ExportJobInfo info)
    {
        var changed = StateChanged;
        if (changed is null) return;
        _ui.Post(() => changed(this, info));
    }

    public void Dispose()
    {
        List<CancellationTokenSource> sources;
        lock (_gate)
        {
            sources = _unfinished.Select(job => job.CancelSource).ToList();
        }

        // キャンセルだけ行う。CTS の破棄は各ジョブの finally が行う
        // （ここで Dispose すると実行中の側で ObjectDisposedException が起きうる）。
        foreach (var source in sources)
        {
            try
            {
                source.Cancel();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }
}
