using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.Storage.Learning;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 保存のたびに全データで学習をやり直す（docs/auto-cut-learning-plan.md §5.5）。
/// </summary>
/// <remarks>
/// <para>
/// <b>増分学習はしない。</b>データが小さく、決定的で検証しやすいので、毎回ゼロから学習する。
/// 学習は保存のスレッドを止めないよう、直列のバックグラウンド 1 本で走らせる。
/// </para>
/// <para>
/// 実行中に届いた再学習要求は「最新データでもう一度」の予約として 1 件だけ保持する
/// （保存のたびにキューが積み上がらない）。実行中の学習が終わった時点で予約があれば
/// 最新のデータで 1 回だけやり直す。連続して保存したとき後の学習例を取りこぼさないための仕組み。
/// 学習の入力（学習例・特徴の有無・現行モデル）が変わっていなければ、やり直しても
/// 同じ結果にしかならないので予約は消すだけにする。
/// </para>
/// <para>
/// <b>学習の失敗で保存・編集を止めない</b>（不変条件 I5）。例外はログにだけ残す。
/// </para>
/// <para>
/// 採用したモデルは <see cref="ModelStore"/> の世代の鎖へ積む。CV のクリップ再現率が
/// 現行を <see cref="Trainer.RejectionMargin"/> 以上下回ったら採用しない（据え置き）。
/// </para>
/// </remarks>
public sealed class LearningTrainer : IDisposable
{
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;
    private readonly LearningSuggestionService? _suggestions;

    /// <summary>学習の最低条件（計画書 §5.7）。これ未満では学習しても提案に使えない。</summary>
    public const int MinimumExamples = 3;

    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly CancellationTokenSource _lifetime = new();
    private readonly object _lifecycleLock = new();
    // 実行中の学習 1 本の完了を知らせる印（Dispose が終わるのを待つため）。
    private TaskCompletionSource<bool>? _activeRun;
    private int _retrainRequested;
    private int _running;
    private volatile bool _disposed;

    public LearningTrainer(
        LearningExampleStore examples,
        FeatureStore features,
        ModelStore models,
        LearningSuggestionService? suggestions = null)
    {
        _examples = examples ?? throw new ArgumentNullException(nameof(examples));
        _features = features ?? throw new ArgumentNullException(nameof(features));
        _models = models ?? throw new ArgumentNullException(nameof(models));
        _suggestions = suggestions;
    }

    /// <summary>ログの出力先。</summary>
    public Action<string>? Log { get; init; }

    /// <summary>Dispose で実行中の学習が畳めるのを待つ上限（既定 2 秒）。</summary>
    public TimeSpan ShutdownTimeout { get; init; } = TimeSpan.FromSeconds(2);

    /// <summary>学習を実行中か。</summary>
    public bool IsRunning => Volatile.Read(ref _running) != 0;

    /// <summary>
    /// 学習を 1 回実行する。既に走っていれば、その学習が終わったあと最新データで
    /// 1 回だけやり直す予約を残して false を返す（保存のたびに積み上がって多重に走らないようにする）。
    /// </summary>
    public async Task<bool> TrainOnceAsync(CancellationToken cancellationToken = default)
    {
        TaskCompletionSource<bool> marker;
        lock (_lifecycleLock)
        {
            if (_disposed) return false;
            bool acquired;
            try
            {
                // 0 タイムアウトなのでブロックしない。キャンセルは学習の中身へ伝える。
                acquired = _gate.Wait(0);
            }
            catch (ObjectDisposedException)
            {
                return false;
            }

            if (!acquired)
            {
                // 実行中なら最新データでの再学習を 1 件だけ予約する（取りこぼさない）。
                Interlocked.Exchange(ref _retrainRequested, 1);
                return false;
            }

            marker = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            _activeRun = marker;
        }

        try
        {
            Volatile.Write(ref _running, 1);
            using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, _lifetime.Token);
            var token = linked.Token;
            var signature = await TrainCoreAsync(token).ConfigureAwait(false);

            // 実行中に届いた再学習要求を処理する。入力が変わっていなければ結果も同じなので走らせない。
            while (Interlocked.Exchange(ref _retrainRequested, 0) != 0)
            {
                token.ThrowIfCancellationRequested();
                var next = DataSignature();
                if (string.Equals(next, signature, StringComparison.Ordinal))
                {
                    Write("train: 学習データに変化がないので再学習を省略します");
                    continue;
                }

                Write("train: 実行中に学習要求があったので最新データでやり直します");
                signature = await TrainCoreAsync(token).ConfigureAwait(false);
            }

            return true;
        }
        catch (OperationCanceledException)
        {
            return false;
        }
        catch (Exception exception)
        {
            // 学習は fail-open。失敗しても保存・編集を止めない（I5）。
            Write("train failed: " + exception.GetType().Name + ": " + exception.Message);
            return false;
        }
        finally
        {
            Volatile.Write(ref _running, 0);
            try
            {
                _gate.Release();
            }
            catch (ObjectDisposedException)
            {
                // 破棄済みなら解放は不要。
            }

            lock (_lifecycleLock)
            {
                _activeRun = null;
            }

            marker.TrySetResult(true);
        }
    }

    private async Task<string> TrainCoreAsync(CancellationToken cancellationToken)
    {
        var all = _examples.LoadAll();
        var examples = all.Where(example => example.IsTrainable).ToList();
        if (examples.Count < MinimumExamples)
        {
            Write("train: 学習例が " + examples.Count + " 本（最低 " + MinimumExamples + " 本）なので学習しません");
            return DataSignature(all);
        }

        var signals = new List<BaseSignals>(examples.Count);
        var used = new List<LearningExample>(examples.Count);
        foreach (var example in examples)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var signal = _features.TryLoad(example.SourceSha256);
            if (signal is null)
            {
                // 特徴が無い録画は学習に入れられない（元動画が消えていると作り直せない）。
                Write("train: 特徴が無いので除外: " + ShortSha(example.SourceSha256));
                continue;
            }

            used.Add(example);
            signals.Add(signal);
        }

        if (used.Count < MinimumExamples)
        {
            Write("train: 特徴が揃った録画が " + used.Count + " 本（最低 " + MinimumExamples + " 本）");
            return DataSignature(all);
        }

        cancellationToken.ThrowIfCancellationRequested();
        var input = Trainer.TrainingInput.From(used, signals);
        var result = Trainer.Train(input, LoadCurrentModel(), DateTimeOffset.UtcNow);
        if (result is null)
        {
            Write("train: 学習結果が空でした（データ不足）");
            return DataSignature(all);
        }

        var model = result.Model;
        if (!model.IsValid())
        {
            Write("train: モデルが不正なので採用しません: " + model.ModelId);
            return DataSignature(all);
        }

        Write("train: " + model.ModelId + " recall=" + model.Metrics.ClipRecall.ToString("F2") + " " + result.Reason);

        if (!result.Accepted)
        {
            // 現行より悪いモデルは据え置く（計画書 §5.5）。保存はしない。
            Write("train: 据え置き（現行モデルを維持）");
            return DataSignature(all);
        }

        cancellationToken.ThrowIfCancellationRequested();
        _models.Save(model);
        _models.AppendGeneration(model.ModelId);
        _models.Prune();
        _suggestions?.InvalidateModel();
        Write("train: 採用 " + model.ModelId + " / 学習 " + used.Count + " 本");
        return DataSignature(all);
    }

    /// <summary>
    /// 学習の入力を識別する印。同じ印なら再学習しても結果は変わらない
    /// （学習例の内容・特徴の有無・比較相手の現行モデルを含める）。
    /// 採用直後に取るので、学習で現行モデルが更新された分も印に入る。
    /// </summary>
    private string DataSignature() => DataSignature(_examples.LoadAll());

    private string DataSignature(IReadOnlyList<LearningExample> examples)
    {
        var builder = new StringBuilder();
        foreach (var example in examples.OrderBy(example => example.SourceSha256, StringComparer.Ordinal))
        {
            builder.Append(JsonSerializer.Serialize(example));
            builder.Append(_features.Exists(example.SourceSha256) ? '1' : '0');
            builder.Append(';');
        }

        builder.Append(_models.CurrentModelId());
        return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(builder.ToString())));
    }

    private TrainedModel? LoadCurrentModel()
    {
        var modelId = _models.CurrentModelId();
        return modelId is null ? null : _models.TryLoad(modelId);
    }

    private static string ShortSha(string sha256) =>
        string.IsNullOrEmpty(sha256) || sha256.Length <= 8 ? sha256 : sha256[..8];

    /// <summary>
    /// ログを 1 行出す。ログの失敗で学習自体を止めない（<b>学習は fail-open</b>。不変条件 I5）。
    /// 失敗を伝える先が壊れていても、保存・編集は続けられる。
    /// </summary>
    private void Write(string message)
    {
        try
        {
            Log?.Invoke(message);
        }
        catch (Exception)
        {
            // 記録できなかっただけ。学習の結果には影響させない。
        }
    }

    /// <summary>
    /// 実行中の学習へキャンセルを伝え、畳めるのを <see cref="ShutdownTimeout"/> だけ待ってから破棄する。
    /// 終わっていない学習があるうちは直列化のセマフォを破棄しない
    /// （破棄すると実行中の finally が解放時に <see cref="ObjectDisposedException"/> を出す）。
    /// </summary>
    public void Dispose()
    {
        Task? active;
        lock (_lifecycleLock)
        {
            if (_disposed) return;
            _disposed = true;
            active = _activeRun?.Task;
        }

        _lifetime.Cancel();
        if (active is not null)
        {
            try
            {
                active.Wait(ShutdownTimeout);
            }
            catch (Exception)
            {
                // 待てなくても後片付けは進める。
            }
        }

        // 実行中の学習が残っていなければ（終わった or 無かった）セマフォを破棄してよい。
        // 残っていれば、その finally の Release を先に通すため破棄しない
        // （SemaphoreSlim は破棄しなくても OS 資源を持たない）。
        if (active is null || active.IsCompleted)
        {
            try
            {
                _gate.Dispose();
            }
            catch (ObjectDisposedException)
            {
            }
        }

        _lifetime.Dispose();
    }
}
