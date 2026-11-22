using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.WinUI.Editing;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels.Suggestions;

/// <summary>
/// 提案の状態（docs/auto-cut-learning-plan.md §6.5）。「提案なし」と「計算できなかった」を区別する。
/// </summary>
public enum SuggestionStatus
{
    /// <summary>提案サービスが未接続。提案の機能ごと無効（編集・保存はそのままできる）。</summary>
    Disabled = 0,

    /// <summary>索引がまだ無い。</summary>
    Idle,

    /// <summary>学習データを収集中（自動化レベル 0）。提案は出さない。</summary>
    Collecting,

    /// <summary>提案を計算中。</summary>
    Working,

    /// <summary>提案がある（未採用を含む）。</summary>
    Ready,

    /// <summary>計算できたが提案は 0 件。</summary>
    None,

    /// <summary>計算できなかった（例外・タイムアウト）。編集は止めない。</summary>
    Failed,
}

/// <summary>
/// 提案の取得が必要とする ViewModel 側の口。実装（MainViewModel）は編集状態の反映を UI スレッドで行う。
/// </summary>
public interface ISuggestionTarget
{
    string? SourcePath { get; }

    bool IsDisposed { get; }

    /// <summary>索引。索引の完成前は null。</summary>
    PacketIndex? Index { get; }

    /// <summary>範囲編集のセッション。索引の完成前は null。</summary>
    IEditSession? EditSession { get; }

    /// <summary>
    /// いま開いた録画に既にクリップがある（セッション復元）。レベル 2 でも自動配置しない（§6.3）。
    /// </summary>
    bool HasExistingClips { get; }

    /// <summary>いまの自動化レベル（§5.7）。レベル 0 のときは提案を求めない。</summary>
    AutomationLevel LearningLevel { get; }

    /// <summary>提案の追加・採用の編集結果を画面へ反映する（UI スレッド）。</summary>
    void ApplySuggestedEdit(EditResult result);

    /// <summary>提案の状態表示（件数・状態文）を作り直す。</summary>
    void NotifySuggestionStateChanged();

    void NotifyResult(string message);

    void UpdateCommandStates();
}

/// <summary>
/// 提案の取得・保持・採用（docs/auto-cut-learning-plan.md §6.3・§3 の SuggestionCoordinator）。
/// MainViewModel から切り出した担当。編集セッションの正本は Core 側にあり、ここは手順だけを持つ。
///
/// 契約:
/// 1. 提案サービスが null のときは機能ごと無効。例外・失敗・タイムアウトでも何も配置せず、
///    開く・編集・保存を止めない（不変条件 I5: 学習は fail-open）。
/// 2. 世代番号を持ち、録画を切り替えた後に届いた古い提案は捨てる（別の録画へ配置しない）。
/// 3. 「提案なし」と「計算できなかった」を区別して表示する（§6.5）。
/// 4. レベル 1 では提案をセッションの外に持ち、「採用」で <see cref="IEditSession.AddSuggestedClip"/> する。
///    レベル 2・3 では開いた時点で全件を未確認クリップとして配置する。
///    ただしセッション復元で既にクリップがある録画には自動配置しない（§6.3）。
/// 5. 提案から作ったクリップは未確認（<see cref="ReviewState.Pending"/>）で入り、承認まで保存できない（I2）。
/// </summary>
public sealed class SuggestionCoordinator : IDisposable
{
    private readonly IUiDispatcher _ui;
    private readonly ISuggestionTarget _target;
    private readonly List<SuggestedRange> _pending = new();
    private readonly HashSet<Guid> _adopted = new();

    private long _generation;
    private bool _disposed;

    public SuggestionCoordinator(IUiDispatcher ui, ISuggestionTarget target)
    {
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _target = target ?? throw new ArgumentNullException(nameof(target));
    }

    /// <summary>
    /// 提案の計算を待つ上限を固定したいとき（試験など）に指定する。null なら録画の長さに応じた
    /// <see cref="BudgetFor"/> を使う。TimeSpan.Zero 以下なら上限なし。
    /// </summary>
    public TimeSpan? Timeout { get; set; }

    /// <summary>待ち時間の下限。短い録画でもモデルの読み込みと採点には余裕が要る。</summary>
    public static readonly TimeSpan MinimumBudget = TimeSpan.FromSeconds(15);

    /// <summary>待ち時間の上限。これ以上は待たず「計算できなかった」にする（抽出自体は裏で続く）。</summary>
    public static readonly TimeSpan MaximumBudget = TimeSpan.FromSeconds(60);

    /// <summary>
    /// 提案を待つ時間の予算。録画の長さ × 0.15 を 15〜60 秒に収める。
    /// </summary>
    /// <remarks>
    /// 提案の大半は音声を丸ごとデコードする時間（ffmpeg）で、録画が長いほど比例して延びる。
    /// 固定 10 秒だと数十分の録画では毎回「計算できなかった」になる。実測が無い間は、
    /// 音声デコードが実時間の約 7 倍速以上で進む前提（0.15 倍）で見積もり、無限には待たない。
    /// 時間切れでも抽出は共有キャッシュ上で続くので、次に開いたときや保存時には再利用される。
    /// </remarks>
    public static TimeSpan BudgetFor(PacketIndex index)
    {
        ArgumentNullException.ThrowIfNull(index);
        double seconds;
        try
        {
            seconds = index.Video.TimeBase.ToSeconds(index.Video.EndPts - index.Video.StartPts);
        }
        catch (Exception)
        {
            seconds = 0;
        }

        var scaled = TimeSpan.FromSeconds(Math.Max(0, seconds) * 0.15);
        if (scaled < MinimumBudget) return MinimumBudget;
        return scaled > MaximumBudget ? MaximumBudget : scaled;
    }

    /// <summary>いまの状態（§6.5）。</summary>
    public SuggestionStatus Status { get; private set; } = SuggestionStatus.Idle;

    /// <summary>直近に受け取った提案一式（スコア帯・捨てる部分の確認にも使う）。</summary>
    public SuggestionSet? Latest { get; private set; }

    /// <summary>まだ採用していない提案（レベル 1 で使う）。</summary>
    public IReadOnlyList<SuggestedRange> Pending => _pending;

    /// <summary>まだ採用していない提案の数。</summary>
    public int UnadoptedCount => _pending.Count;

    /// <summary>いま置かれている提案クリップの数（承認待ちを含む）。</summary>
    public int PlacedCount => EditSession?.State.Clips.Count(clip => clip.Origin == ClipOrigin.Suggested) ?? 0;

    /// <summary>置かれている提案クリップのうち承認済みの数。</summary>
    public int ApprovedCount => EditSession?.State.Clips.Count(clip => clip.Origin == ClipOrigin.Suggested && clip.Review == ReviewState.Approved) ?? 0;

    /// <summary>セグメントごとの「残す」確率（捨てる部分の確認の見逃し候補に使う）。無ければ null。</summary>
    public IReadOnlyList<float>? SegmentScores => Latest?.SegmentScores;

    /// <summary>提案の理由（人の読める文）。無ければ空。</summary>
    public IReadOnlyList<string> ReasonsFor(SuggestedRange range) => range.Reasons;

    /// <summary>提案が 1 件も無い（計算できたうえで 0 件）ことを示す。</summary>
    public bool HasNoSuggestion => Status == SuggestionStatus.None;

    /// <summary>画面に出す状態文。「提案なし」と「計算できなかった」を区別する（§6.5）。</summary>
    public string StatusText => Status switch
    {
        SuggestionStatus.Disabled => "提案は無効です（学習の記録なしで編集できます）",
        SuggestionStatus.Idle => string.Empty,
        SuggestionStatus.Collecting => "学習データを収集中です（提案はまだありません）",
        SuggestionStatus.Working => "切り方を提案を計算中です",
        SuggestionStatus.None => "提案はありません",
        SuggestionStatus.Failed => "提案を計算できませんでした（編集と保存はそのまま続けられます）",
        SuggestionStatus.Ready => UnadoptedCount > 0
            ? PlacedCount + " 件を配置済み・未採用 " + UnadoptedCount + " 件"
            : "提案 " + PlacedCount + " 件",
        _ => string.Empty,
    };

    private IEditSession? EditSession => _target.IsDisposed ? null : _target.EditSession;

    /// <summary>録画を開き直したとき・切り替えたとき。古い世代の提案を捨てる。</summary>
    public void Reset()
    {
        if (_disposed) return;
        Interlocked.Increment(ref _generation);
        Latest = null;
        _pending.Clear();
        _adopted.Clear();
        Status = SuggestionStatus.Idle;
    }

    /// <summary>
    /// 索引の完成後に提案を求める（§6.3）。長くても編集は止めない：呼び出し側は待たない。
    /// </summary>
    public async Task RequestAsync(IClipSuggestionService? service, CancellationToken cancellationToken)
    {
        if (_disposed) return;

        var generation = Interlocked.Increment(ref _generation);
        Latest = null;
        _pending.Clear();
        _adopted.Clear();

        if (service is null)
        {
            SetStatus(SuggestionStatus.Disabled);
            return;
        }

        if (_target.SourcePath is not { } path || _target.Index is not { } index)
        {
            SetStatus(SuggestionStatus.Idle);
            return;
        }

        // 提案を求めるかに関わらず、特徴量の抽出は先回りで始める（保存・削除に間に合わせる。I5: 待たない）。
        if (service is ILearningWarmUp warmUp)
        {
            try
            {
                warmUp.WarmUp(index);
            }
            catch (Exception)
            {
                // ウォームアップの失敗で開く・編集を止めない。
            }
        }

        if (_target.LearningLevel == AutomationLevel.Collecting)
        {
            SetStatus(SuggestionStatus.Collecting);
            return;
        }

        SetStatus(SuggestionStatus.Working);

        SuggestionSet? set;
        using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var budget = Timeout ?? BudgetFor(index);
        if (budget > TimeSpan.Zero) timeoutCts.CancelAfter(budget);
        try
        {
            set = await service.SuggestAsync(path, index, timeoutCts.Token).ConfigureAwait(true);
        }
        catch (OperationCanceledException)
        {
            // 録画の切り替え・開き直し（何もしない）か、時間切れ（計算できなかったと伝える）。
            if (!cancellationToken.IsCancellationRequested
                && generation == Interlocked.Read(ref _generation))
            {
                SetStatus(SuggestionStatus.Failed);
            }
            return;
        }
        catch (Exception)
        {
            // 提案の失敗で開く・編集・保存を止めない（I5）。「計算できなかった」と伝える（§6.5）。
            if (generation == Interlocked.Read(ref _generation)) SetStatus(SuggestionStatus.Failed);
            return;
        }

        await EnsureUiThreadAsync().ConfigureAwait(false);
        if (_disposed || generation != Interlocked.Read(ref _generation)) return;

        if (set is null)
        {
            // 契約上 null は「提案を出せない」（学習不足・特徴量不足）。
            SetStatus(SuggestionStatus.None);
            return;
        }

        ApplySet(set);
    }

    /// <summary>
    /// 先回り計算済みの提案を受け取って反映する（learning-plan M5）。
    /// 計算をやり直さず、通常の要求と同じ採用・自動配置の流れに乗せる。
    /// </summary>
    public void ApplyPrefetched(SuggestionSet? set)
    {
        if (_disposed) return;
        Interlocked.Increment(ref _generation);
        Latest = null;
        _pending.Clear();
        _adopted.Clear();

        ApplySet(set);
    }

    /// <summary>提案一式を保留中へ登録し、レベルに応じた自動配置と状態表示を行う（UI スレッド）。</summary>
    private void ApplySet(SuggestionSet? set)
    {
        if (set is null)
        {
            SetStatus(SuggestionStatus.None);
            return;
        }

        Latest = set;
        foreach (var range in set.Ranges)
        {
            if (range.EndPts <= range.StartPts) continue;
            _pending.Add(range);
        }

        if (_pending.Count == 0)
        {
            SetStatus(SuggestionStatus.None);
            return;
        }

        // レベル 2・3: 開いた時点で全件を未確認クリップとして配置する（§6.3）。
        // ただしセッション復元で既にクリップがある録画には自動配置しない（提案の表示だけ）。
        if (_target.LearningLevel >= AutomationLevel.Draft && !_target.HasExistingClips)
        {
            var placed = AdoptAllCore();
            if (placed > 0) _target.NotifyResult("提案 " + placed + " 件を未確認のクリップとして配置しました");
        }

        SetStatus(SuggestionStatus.Ready);
    }

    /// <summary>
    /// 提案を 1 件採用し、未確認のクリップとして置く（§6.3 レベル 1）。採用できたら true。
    /// </summary>
    public bool Adopt(Guid suggestionId)
    {
        if (_disposed) return false;
        if (EditSession is not { } session) return false;

        var position = _pending.FindIndex(range => range.SuggestionId == suggestionId);
        if (position < 0) return false;

        var range = _pending[position];
        var result = session.AddSuggestedClip(range.StartPts, range.EndPts, range.SuggestionId);
        if (!result.Changed)
        {
            // 完全重複などで置けなかった。採用待ちからは外す（押しても何も起きない状態を残さない）。
            _pending.RemoveAt(position);
            _target.NotifySuggestionStateChanged();
            _target.NotifyResult("この提案は既存のクリップと重なっているため採用できません");
            _target.UpdateCommandStates();
            return false;
        }

        _pending.RemoveAt(position);
        _adopted.Add(suggestionId);
        _target.ApplySuggestedEdit(result);
        _target.NotifySuggestionStateChanged();
        _target.UpdateCommandStates();
        return true;
    }

    /// <summary>採用待ちの提案をすべて置く。置けた件数を返す。</summary>
    public int AdoptAll()
    {
        if (_disposed) return 0;
        var placed = AdoptAllCore();
        if (placed > 0)
        {
            _target.NotifySuggestionStateChanged();
            _target.UpdateCommandStates();
        }
        return placed;
    }

    private int AdoptAllCore()
    {
        var placed = 0;
        foreach (var range in _pending.ToArray())
        {
            if (Adopt(range.SuggestionId)) placed++;
        }
        return placed;
    }

    /// <summary>却下した提案 ID を覚えておく（学習記録は M1 の記録側が拾う）。</summary>
    public void NotifyRejected(Guid? suggestionId)
    {
        if (suggestionId is not { } id) return;
        _adopted.Remove(id);
        _target.NotifySuggestionStateChanged();
    }

    private void SetStatus(SuggestionStatus status)
    {
        Status = status;
        _target.NotifySuggestionStateChanged();
        _target.UpdateCommandStates();
    }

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
        Interlocked.Increment(ref _generation);
        _pending.Clear();
        _adopted.Clear();
        Latest = null;
    }
}
