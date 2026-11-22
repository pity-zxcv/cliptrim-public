using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Editing;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels.Suggestions;

/// <summary>
/// プレビュー確認の段階（§6.2）。画面の「プレビューの進み具合」に出す。
/// </summary>
public enum ReviewPhase
{
    /// <summary>確認していない。</summary>
    None = 0,

    /// <summary>先頭を再生中。</summary>
    Head,

    /// <summary>中間を倍速で再生中。</summary>
    Middle,

    /// <summary>末尾を再生中。</summary>
    Tail,

    /// <summary>最後まで流れた（承認できる）。</summary>
    Completed,

    /// <summary>途中でシーク・停止した（承認できない）。</summary>
    Interrupted,
}

/// <summary>
/// プレビュー確認が必要とする ViewModel 側の口。実装（MainViewModel）は UI スレッドで反映する。
/// </summary>
public interface IReviewTarget
{
    bool IsDisposed { get; }

    /// <summary>範囲編集のセッション。索引の完成前は null。</summary>
    IEditSession? EditSession { get; }

    /// <summary>映像の time_base（プレビューの区間を tick で決める）。</summary>
    TimeBase VideoTimeBase { get; }

    /// <summary>1 フレームの tick（「最後まで流れた」の判定に使う）。</summary>
    long FrameDuration { get; }

    /// <summary>再生速度を元へ戻すための、いまの等速設定。</summary>
    double PlaybackSpeed { get; }

    /// <summary>プレビューが動画の再生位置を動かしたことを画面へ反映する（UI スレッド）。</summary>
    void NotifyPlayheadChanged(long pts);

    /// <summary>承認・却下・対象の切り替えの編集結果を画面へ反映する（UI スレッド）。</summary>
    void ApplyReviewEdit(EditResult result);

    /// <summary>確認状態（承認できるか・進み具合）が変わったことを画面へ通知する。</summary>
    void NotifyReviewStateChanged();

    /// <summary>境界確認再生の段階を戻す（プレビューと競合させない）。</summary>
    void ResetBoundaryCheck();

    void NotifyResult(string message);

    void UpdateCommandStates();

    /// <summary>すべての提案クリップの確認が終わった（保存ボタンへフォーカスを移す）。</summary>
    void NotifyAllReviewed();
}

/// <summary>
/// 提案クリップのプレビュー確認（docs/auto-cut-learning-plan.md §6.2・§10-1）。
/// MainViewModel から切り出した担当。
///
/// 契約:
/// 1. 承認できるのは「そのクリップの<b>現在の</b> (開始, 終了) に対するプレビュー再生が最後まで流れた」ときだけ。
///    タイマーではなく再生位置で「区間の終わり」への到達を検知する。
/// 2. 途中でシーク・停止したら未完了に戻す（再プレビューが必要）。区間を飛ばした場合も未完了。
/// 3. プレビューの内容は §10-1 の既定案: 20 秒以下は全編等速、長いクリップは先頭 3 秒 →
///    中間を 4 倍速 → 末尾 3 秒。
/// 4. 境界が動いたら Core が <see cref="ReviewState.Pending"/> へ戻す。ここは「最後まで流れたか」だけを持つ。
/// 5. 承認は人の明示操作（A キー・ボタン）。プレビューの完了だけでは承認しない（不変条件 I2・I3）。
/// </summary>
public sealed class ReviewCoordinator : IDisposable
{
    /// <summary>全編を等速で流す上限（秒）。これを超えるクリップは先頭・中間・末尾に分ける（§10-1）。</summary>
    public const double FullPlaybackMaxSeconds = 20.0;

    /// <summary>長いクリップで等速再生する先頭・末尾の長さ（秒）。</summary>
    public const double EdgeSeconds = 3.0;

    /// <summary>中間を流す倍速。</summary>
    public const double MiddleSpeed = 4.0;

    private readonly IPlaybackController _playback;
    private readonly IUiDispatcher _ui;
    private readonly IReviewTarget _target;

    private PreviewPlan? _plan;
    private int _spanIndex;
    private long _lastPositionPts;
    private bool _pauseRequested;

    /// <summary>
    /// プレビューが最後まで流れた後に、利用者がシークや再生を始めた。
    /// 承認後に次のプレビューを自動で始めるのは、利用者が手を出していないときだけ。
    /// </summary>
    private bool _userTookOverAfterCompletion;

    private double _previousSpeed = 1.0;
    private ReviewPhase _phase = ReviewPhase.None;
    private string _interruptReason = string.Empty;
    private bool _disposed;

    public ReviewCoordinator(IPlaybackController playback, IUiDispatcher ui, IReviewTarget target)
    {
        _playback = playback ?? throw new ArgumentNullException(nameof(playback));
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _target = target ?? throw new ArgumentNullException(nameof(target));
    }

    /// <summary>いまの段階。</summary>
    public ReviewPhase Phase => _phase;

    /// <summary>確認中のクリップ ID（確認していないときは null）。</summary>
    public Guid? ReviewClipId => _plan?.ClipId;

    /// <summary>プレビューが最後まで流れた（承認できる）。</summary>
    public bool IsPreviewCompleted => _phase == ReviewPhase.Completed;

    /// <summary>承認できるか。対象が提案の未確認クリップで、プレビューが最後まで流れたときだけ。</summary>
    public bool CanApprove
    {
        get
        {
            if (_disposed || !IsPreviewCompleted) return false;
            if (Session is not { } session) return false;
            if (_plan is not { } plan) return false;
            var clip = session.State.Find(plan.ClipId);
            return clip is { Origin: ClipOrigin.Suggested, Review: ReviewState.Pending } && PlanMatchesClip(clip);
        }
    }

    /// <summary>承認できない理由（承認できるときは null）。</summary>
    public string? ApproveDisabledReason =>
        CanApprove
            ? null
            : _phase == ReviewPhase.Interrupted
                ? _interruptReason
                : "最後まで再生すると承認できます（N キーでプレビュー）";

    /// <summary>プレビューの進み具合（画面表示用）。</summary>
    public string ProgressText => _phase switch
    {
        ReviewPhase.Head => "先頭を再生中",
        ReviewPhase.Middle => "中間を " + MiddleSpeed.ToString("0.#", System.Globalization.CultureInfo.InvariantCulture) + " 倍速で再生中",
        ReviewPhase.Tail => "末尾を再生中",
        ReviewPhase.Completed => "プレビュー完了（A キーで承認）",
        ReviewPhase.Interrupted => _interruptReason,
        _ => string.Empty,
    };

    /// <summary>提案クリップの確認の進み具合（「提案 2 / 3 を確認済み」）。</summary>
    public string SummaryText
    {
        get
        {
            if (Session is not { } session) return string.Empty;
            var suggested = session.State.Clips.Count(clip => clip.Origin == ClipOrigin.Suggested && clip.IsComplete);
            if (suggested == 0) return string.Empty;
            var approved = session.State.Clips.Count(clip =>
                clip.Origin == ClipOrigin.Suggested && clip.IsComplete && clip.Review == ReviewState.Approved);
            return "提案 " + approved + " / " + suggested + " を確認済み";
        }
    }

    private IEditSession? Session => _target.IsDisposed ? null : _target.EditSession;

    private long FrameDuration => _target.FrameDuration > 0 ? _target.FrameDuration : 1;

    /// <summary>録画を開き直したとき・切り替えたとき。確認の途中経過を捨てる。</summary>
    public void Reset()
    {
        if (_disposed) return;
        _plan = null;
        _spanIndex = 0;
        _phase = ReviewPhase.None;
        _interruptReason = string.Empty;
        _pauseRequested = false;
    }

    /// <summary>
    /// いまの対象クリップのプレビュー再生を始める（N キー・「プレビュー」ボタン）。
    /// 対象が未確認の提案クリップでなければ、次の未確認クリップを対象にする。
    /// </summary>
    public async Task StartAsync(CancellationToken cancellationToken = default)
    {
        if (_disposed) return;
        if (Session is not { } session) return;

        Guid? clipId = null;
        if (session.State.Target is { } target && IsPending(target))
        {
            clipId = target.Id;
        }
        else
        {
            clipId = FindNextPendingClip(session, session.State.TargetClipId);
        }

        if (clipId is not { } id)
        {
            _target.NotifyResult("未確認の提案クリップはありません");
            _target.UpdateCommandStates();
            return;
        }

        if (session.State.TargetClipId != id)
        {
            var selected = session.SetTarget(id);
            if (selected.Changed)
            {
                _target.ApplyReviewEdit(selected);
                _target.NotifyReviewStateChanged();
            }
        }

        await StartPreviewAsync(id, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// 指定クリップのプレビュー再生を始める。未完成のクリップでは何もしない。
    /// </summary>
    public async Task StartPreviewAsync(Guid clipId, CancellationToken cancellationToken = default)
    {
        if (_disposed) return;
        if (Session is not { } session) return;

        var clip = session.State.Find(clipId);
        if (clip is not { IsComplete: true })
        {
            _target.NotifyResult("対象クリップが未完成です");
            return;
        }

        _plan = BuildPlan(clip);
        _spanIndex = 0;
        _phase = ReviewPhase.Head;
        _userTookOverAfterCompletion = false;
        _interruptReason = string.Empty;
        _pauseRequested = false;
        _previousSpeed = _target.PlaybackSpeed;

        // 境界確認再生と競合させない（こちらが再生手順を持つ）。
        _target.ResetBoundaryCheck();

        await BeginSpanAsync(cancellationToken).ConfigureAwait(false);
        _target.NotifyReviewStateChanged();
        _target.UpdateCommandStates();
    }

    /// <summary>承認する（A キー・「承認」ボタン）。プレビュー完了後のみ有効。</summary>
    public bool Approve()
    {
        if (_disposed) return false;
        if (!CanApprove)
        {
            _target.NotifyResult(ApproveDisabledReason ?? "承認できません");
            return false;
        }
        if (Session is not { } session) return false;

        var clipId = _plan!.ClipId;
        var autoStartNext = !_userTookOverAfterCompletion;
        var result = session.SetReview(clipId, ReviewState.Approved);
        _plan = null;
        _phase = ReviewPhase.None;

        if (!result.Changed)
        {
            _target.NotifyReviewStateChanged();
            _target.UpdateCommandStates();
            _target.NotifyResult("承認できませんでした");
            return false;
        }

        _target.ApplyReviewEdit(result);
        _target.NotifyReviewStateChanged();
        _target.UpdateCommandStates();
        _target.NotifyResult("提案を承認しました");
        if (session.PendingReviewCount == 0)
        {
            _target.NotifyAllReviewed();
            return true;
        }

        // 次の未確認の提案へ対象を移す。利用者が手を出していなければ、そのプレビューも自動で始める
        // （N → 見る → A → 次が始まる → A …）。承認そのものは常に人の A 操作で、自動なのは再生の開始だけ（I2・I3）。
        _ = MoveToNextAfterApprovalAsync(clipId, autoStartNext);
        return true;
    }

    /// <summary>承認した次の未確認クリップを対象にし、<paramref name="autoStart"/> ならプレビューも始める。</summary>
    private async Task MoveToNextAfterApprovalAsync(Guid approvedId, bool autoStart)
    {
        try
        {
            if (_disposed || Session is not { } session) return;
            if (FindNextPendingClip(session, approvedId) is not { } nextId) return;

            if (session.State.TargetClipId != nextId)
            {
                var selected = session.SetTarget(nextId);
                if (selected.Changed)
                {
                    _target.ApplyReviewEdit(selected);
                    _target.NotifyReviewStateChanged();
                }
            }

            if (autoStart)
            {
                _target.NotifyResult("提案を承認しました。次の提案のプレビューを始めます");
                await StartPreviewAsync(nextId).ConfigureAwait(false);
            }
            else
            {
                _target.NotifyResult("提案を承認しました。次の提案を選びました（N キーでプレビュー）");
            }
        }
        catch (Exception)
        {
            // 次の提案へ進めなくても、承認は済んでいる。N キーで続けられる。
        }
    }

    /// <summary>却下する（提案クリップを一覧から削除する）。学習記録には rejected が残る（M1）。</summary>
    public bool Reject()
    {
        if (_disposed) return false;
        if (Session is not { } session) return false;

        var clipId = _plan?.ClipId ?? session.State.TargetClipId;
        if (clipId is not { } id) return false;

        var clip = session.State.Find(id);
        if (clip is null) return false;

        _plan = null;
        _phase = ReviewPhase.None;
        var result = session.Remove(id);
        if (result.Changed) _target.ApplyReviewEdit(result);
        _target.NotifyReviewStateChanged();
        _target.UpdateCommandStates();
        if (!result.Changed) return false;
        _target.NotifyResult("提案を却下しました");

        // 続けて確認できるよう、次の未確認の提案を対象にする（プレビューは自動で始めない）。
        if (FindNextPendingClip(session, id) is { } nextId && session.State.TargetClipId != nextId)
        {
            var selected = session.SetTarget(nextId);
            if (selected.Changed)
            {
                _target.ApplyReviewEdit(selected);
                _target.NotifyReviewStateChanged();
            }
        }
        return true;
    }

    /// <summary>
    /// シークした（再生位置を飛ばした）。そのクリップのプレビューは「最後まで流れた」ことにならない。
    /// </summary>
    public void NotifySeeked()
    {
        if (_disposed) return;
        if (_phase == ReviewPhase.Completed)
        {
            // 完了後に自分でシークした。承認はできるが、次のプレビューは自動で始めない。
            _userTookOverAfterCompletion = true;
            return;
        }
        if (_phase is ReviewPhase.None or ReviewPhase.Interrupted) return;
        Interrupt("シークしたため確認が未完了になりました（もう一度プレビューしてください）");
    }

    /// <summary>
    /// 編集でクリップが変わった。確認中のクリップの範囲が変わっていたら未完了に戻す
    /// （Core が <see cref="ReviewState.Pending"/> へ戻すのと対になる。§6.2）。
    /// </summary>
    public void NotifyClipsChanged()
    {
        if (_disposed) return;
        if (_plan is not { } plan) return;
        if (_phase is ReviewPhase.None or ReviewPhase.Interrupted) return;

        if (Session is not { } session) return;
        var clip = session.State.Find(plan.ClipId);
        if (clip is null)
        {
            Interrupt("クリップが削除されたため確認が未完了になりました");
            return;
        }
        if (!PlanMatchesClip(clip)) Interrupt("境界が変わったため確認が未完了になりました");
    }

    /// <summary>
    /// 再生位置の通知。区間の終わりへ到達したら次の区間へ進み、飛ばした・戻った場合は未完了にする。
    /// 呼び出し側は UI スレッドで呼ぶ（間引き後でよい）。
    /// </summary>
    public void OnPositionChanged(long pts)
    {
        if (_disposed) return;
        if (_plan is not { } plan) return;
        if (_phase is ReviewPhase.None or ReviewPhase.Completed or ReviewPhase.Interrupted) return;
        if (_spanIndex < 0 || _spanIndex >= plan.Spans.Count) return;

        if (Session is not { } session) return;
        var clip = session.State.Find(plan.ClipId);
        if (clip is null)
        {
            Interrupt("クリップが削除されたため確認が未完了になりました");
            return;
        }
        if (!PlanMatchesClip(clip))
        {
            // 境界が動いた。その範囲に対するプレビューではないので未完了（再プレビューが必要）。
            Interrupt("境界が変わったため確認が未完了になりました");
            return;
        }

        var span = plan.Spans[_spanIndex];

        // 区間の手前へ戻った（シーク・停止）→ 未完了。
        if (pts < span.StartPts - FrameDuration)
        {
            Interrupt("再生位置が戻ったため確認が未完了になりました");
            return;
        }

        // 直前の位置から大きく飛んだ（区間を飛ばした）→ 未完了。取りこぼしより誤検知を避け、
        // 1 秒（倍速中はその速度ぶん）までを正常な前進として扱う。
        // 素材の time_base は一定ではないので、刻みの上限は 1 秒分 × 倍速で動的に取る
        // （以前の 15360 直打ちは time_base=1/15360 以外の素材で誤判定した）。
        var step = pts - _lastPositionPts;
        var maxStep = (long)Math.Round(
            Math.Max(1, _target.VideoTimeBase.FromSeconds(1.0)) * Math.Max(1.0, span.Speed));
        if (step > maxStep)
        {
            Interrupt("再生位置を飛ばしたため確認が未完了になりました");
            return;
        }
        if (step < -FrameDuration)
        {
            Interrupt("再生位置が戻ったため確認が未完了になりました");
            return;
        }
        _lastPositionPts = pts;

        // 区間の終わりまで流れた。
        if (pts >= span.EndPts - FrameDuration)
        {
            _ = AdvanceSpanAsync();
        }
    }

    /// <summary>再生状態の通知。プレビュー中に本人以外の理由で止まったら未完了にする。</summary>
    public void OnPlaybackStateChanged(PlaybackState state)
    {
        if (_disposed) return;
        if (_phase == ReviewPhase.Completed && state is PlaybackState.Playing)
        {
            // 完了後に利用者が再生を始めた。次のプレビューは自動で始めない。
            _userTookOverAfterCompletion = true;
            return;
        }
        if (_phase is ReviewPhase.None or ReviewPhase.Completed or ReviewPhase.Interrupted) return;
        if (state is PlaybackState.Playing) return;

        // 区間の切り替えで自分が止めた場合は除く。
        if (_pauseRequested) return;

        if (state is PlaybackState.Failed) Interrupt("再生できなかったため確認が未完了になりました");
    }

    private async Task AdvanceSpanAsync()
    {
        if (_disposed || _plan is not { } plan) return;

        _spanIndex++;
        if (_spanIndex >= plan.Spans.Count)
        {
            await CompleteAsync().ConfigureAwait(false);
            return;
        }

        await BeginSpanAsync(CancellationToken.None).ConfigureAwait(false);
        _target.NotifyReviewStateChanged();
    }

    private async Task CompleteAsync()
    {
        _pauseRequested = true;
        try
        {
            await _playback.PauseAsync().ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await _playback.SetSpeedAsync(_previousSpeed).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 停止・速度の復元に失敗しても確認の完了は記録する。
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }

        if (_disposed) return;
        _pauseRequested = false;
        _userTookOverAfterCompletion = false;
        _phase = ReviewPhase.Completed;
        _target.NotifyReviewStateChanged();
        _target.UpdateCommandStates();
        _target.NotifyResult("プレビューが最後まで流れました（A キーで承認）");
    }

    private async Task BeginSpanAsync(CancellationToken cancellationToken)
    {
        if (_disposed || _plan is not { } plan) return;
        var span = plan.Spans[_spanIndex];

        _phase = span.Phase;
        _lastPositionPts = span.StartPts;

        try
        {
            await _playback.SetSpeedAsync(span.Speed, cancellationToken).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await _playback.SeekAsync(span.StartPts, cancellationToken).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _target.NotifyPlayheadChanged(span.StartPts);
            await _playback.PlayAsync(cancellationToken).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            Interrupt("プレビューを中止しました");
        }
        catch (Exception)
        {
            Interrupt("再生できなかったため確認が未完了になりました");
        }
    }

    private void Interrupt(string reason)
    {
        if (_phase is ReviewPhase.None or ReviewPhase.Completed or ReviewPhase.Interrupted) return;
        _plan = null;
        _phase = ReviewPhase.Interrupted;
        _interruptReason = reason;
        _pauseRequested = true;
        _ = PauseQuietlyAsync();
        _target.NotifyReviewStateChanged();
        _target.UpdateCommandStates();
        _target.NotifyResult(reason);
    }

    private async Task PauseQuietlyAsync()
    {
        try
        {
            await _playback.PauseAsync().ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await _playback.SetSpeedAsync(_previousSpeed).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 停止できなくても状態は未完了のまま（承認できない）。
        }
        finally
        {
            _pauseRequested = false;
        }
    }

    /// <summary>確認の対象になっているクリップ（提案の未確認）か。</summary>
    public static bool IsPending(CutRange clip) =>
        clip is { IsComplete: true, Origin: ClipOrigin.Suggested, Review: ReviewState.Pending };

    /// <summary>対象の次（末尾まで行ったら先頭へ戻る）の未確認クリップ。無ければ null。</summary>
    public static Guid? FindNextPendingClip(IEditSession session, Guid? fromClipId)
    {
        var ordered = session.State.OrderedClips;
        if (ordered.Count == 0) return null;

        var start = 0;
        if (fromClipId is { } id)
        {
            for (var i = 0; i < ordered.Count; i++)
            {
                if (ordered[i].Id == id)
                {
                    start = i + 1;
                    break;
                }
            }
        }

        for (var offset = 0; offset < ordered.Count; offset++)
        {
            var clip = ordered[(start + offset) % ordered.Count];
            if (IsPending(clip)) return clip.Id;
        }
        return null;
    }

    /// <summary>既定案（§10-1）の再生手順を組み立てる。20 秒以下は全編、長いものは先頭 3 秒＋中間 4 倍速＋末尾 3 秒。</summary>
    private PreviewPlan BuildPlan(CutRange clip)
    {
        var start = clip.StartPts!.Value;
        var end = clip.EndPts!.Value;
        var frame = FrameDuration;
        var timeBase = _target.VideoTimeBase;
        var spans = new List<PreviewSpan>(3);

        var fullLimitTicks = timeBase.FromSeconds(FullPlaybackMaxSeconds);
        if (end - start <= fullLimitTicks)
        {
            spans.Add(new PreviewSpan(ReviewPhase.Head, start, end, 1.0));
        }
        else
        {
            var edge = timeBase.FromSeconds(EdgeSeconds);
            var headEnd = Math.Min(end, start + edge);
            var tailStart = Math.Max(headEnd, end - edge);
            spans.Add(new PreviewSpan(ReviewPhase.Head, start, headEnd, 1.0));
            if (tailStart > headEnd + frame) spans.Add(new PreviewSpan(ReviewPhase.Middle, headEnd, tailStart, MiddleSpeed));
            if (end > tailStart) spans.Add(new PreviewSpan(ReviewPhase.Tail, tailStart, end, 1.0));
        }

        return new PreviewPlan(clip.Id, start, end, spans);
    }

    private bool PlanMatchesClip(CutRange clip) =>
        _plan is { } plan && clip.StartPts == plan.StartPts && clip.EndPts == plan.EndPts;

    private Task EnsureUiThreadAsync()
    {
        if (_ui.IsOnUiThread) return Task.CompletedTask;
        var completion = new TaskCompletionSource<object?>(TaskCreationOptions.RunContinuationsAsynchronously);
        _ui.Post(() => completion.TrySetResult(null));
        return completion.Task;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _plan = null;
        _phase = ReviewPhase.None;
    }

    /// <summary>プレビュー1区間。PTS は映像 time_base、終了は排他。</summary>
    private sealed record PreviewSpan(ReviewPhase Phase, long StartPts, long EndPts, double Speed);

    /// <summary>プレビュー全体の手順。</summary>
    private sealed record PreviewPlan(Guid ClipId, long StartPts, long EndPts, IReadOnlyList<PreviewSpan> Spans);
}
