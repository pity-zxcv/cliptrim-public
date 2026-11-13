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
    private bool _disposed;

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

    /// <summary>学習を実行中か。</summary>
    public bool IsRunning { get; private set; }

    /// <summary>
    /// 学習を 1 回実行する。既に走っていれば false を返して何もしない
    /// （保存のたびに積み上がって多重に走らないようにする）。
    /// </summary>
    public async Task<bool> TrainOnceAsync(CancellationToken cancellationToken = default)
    {
        if (_disposed) return false;
        if (!await _gate.WaitAsync(0, cancellationToken).ConfigureAwait(false)) return false;

        try
        {
            IsRunning = true;
            await TrainCoreAsync(cancellationToken).ConfigureAwait(false);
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
            IsRunning = false;
            _gate.Release();
        }
    }

    private async Task TrainCoreAsync(CancellationToken cancellationToken)
    {
        var examples = _examples.LoadAll().Where(example => example.IsTrainable).ToList();
        if (examples.Count < MinimumExamples)
        {
            Write("train: 学習例が " + examples.Count + " 本（最低 " + MinimumExamples + " 本）なので学習しません");
            return;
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
            return;
        }

        var input = Trainer.TrainingInput.From(used, signals);
        var result = Trainer.Train(input, LoadCurrentModel(), DateTimeOffset.UtcNow);
        if (result is null)
        {
            Write("train: 学習結果が空でした（データ不足）");
            return;
        }

        var model = result.Model;
        if (!model.IsValid())
        {
            Write("train: モデルが不正なので採用しません: " + model.ModelId);
            return;
        }

        Write("train: " + model.ModelId + " recall=" + model.Metrics.ClipRecall.ToString("F2") + " " + result.Reason);

        if (!result.Accepted)
        {
            // 現行より悪いモデルは据え置く（計画書 §5.5）。保存はしない。
            Write("train: 据え置き（現行モデルを維持）");
            return;
        }

        _models.Save(model);
        _models.AppendGeneration(model.ModelId);
        _models.Prune();
        _suggestions?.InvalidateModel();
        Write("train: 採用 " + model.ModelId + " / 学習 " + used.Count + " 本");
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

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _gate.Dispose();
    }
}
