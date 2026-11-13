using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Core.Planning;
using ClipTrim.Media.Analysis;
using ClipTrim.Storage.Learning;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 学習済みモデルから提案を出す（<see cref="IClipSuggestionService"/> の実装。
/// docs/auto-cut-learning-plan.md §3・§5.4）。
/// </summary>
/// <remarks>
/// <para>
/// <b>学習の失敗で編集を止めない</b>（不変条件 I5）。例外は外へ出さず、
/// 提案できないときは null を返す。呼び出し側は「提案なし」と「計算できなかった」を
/// 区別して表示する（<c>SuggestionStatus</c>）。
/// </para>
/// <para>
/// 層 A（位置の癖）は <see cref="TrainedModel"/> に保存されていないので、
/// モデルと同じ学習例から毎回組み立てる。学習例は <see cref="LearningExampleStore"/> が
/// 持っているので追加の保存は要らない。
/// </para>
/// </remarks>
public sealed class LearningSuggestionService : IClipSuggestionService, ILearningStatusProvider
{
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;
    private readonly object _gate = new();
    private readonly List<string> _log = new();

    private readonly BaseSignalExtractor _extractor = new(extractAudio: false);
    private TrainedModel? _cachedModel;
    private string? _cachedModelId;

    /// <summary>層 A の組み立てに使う学習例と信号（モデルと同じもの）。</summary>
    private PositionPrior? _cachedPrior;

    public LearningSuggestionService(
        LearningExampleStore examples,
        FeatureStore features,
        ModelStore models)
    {
        _examples = examples ?? throw new ArgumentNullException(nameof(examples));
        _features = features ?? throw new ArgumentNullException(nameof(features));
        _models = models ?? throw new ArgumentNullException(nameof(models));
    }

    /// <inheritdoc />
    public event EventHandler<LearningStatus>? Changed;

    /// <summary>
    /// 学習の状態が変わったことを購読者へ知らせる（モデルを採用した・巻き戻した・消去したとき）。
    /// </summary>
    public void NotifyChanged()
    {
        var status = Current;
        Changed?.Invoke(this, status);
    }

    /// <summary>学習の状態（ヘッダーのチップと学習パネルに出す）。</summary>
    public LearningStatus Current
    {
        get
        {
            lock (_gate)
            {
                var model = CurrentModel();
                var exampleCount = _examples.LoadAll().Count(example => example.IsTrainable);
                var level = LevelOf(model, exampleCount);
                return new LearningStatus(
                    level,
                    exampleCount,
                    RequiredExamplesFor(level),
                    model?.ModelId,
                    model?.CreatedAt,
                    Summary(level, exampleCount, model));
            }
        }
    }

    public Task<SuggestionSet?> SuggestAsync(string path, PacketIndex index, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(index);

        try
        {
            var model = CurrentModel();
            if (model is null || !model.IsValid())
            {
                Write("suggestion: モデルが無いので提案しません");
                return Task.FromResult<SuggestionSet?>(null);
            }

            var source = index.Source;
            var signals = _extractor.ExtractAsync(index, null, cancellationToken).GetAwaiter().GetResult();
            var grid = signals.Grid;
            if (grid.Count == 0)
            {
                Write("suggestion: セグメントが無いので提案しません");
                return Task.FromResult<SuggestionSet?>(null);
            }

            var features = FeatureBuilder.Build(signals);
            var prior = PriorFor(model);
            var secondsPerTick = signals.Header.VideoTimeBaseDenominator > 0
                ? (double)signals.Header.VideoTimeBaseNumerator / signals.Header.VideoTimeBaseDenominator
                : 0;

            var probabilities = model.Score(features, prior, secondsPerTick);
            var ranges = RangeDecoder.DecodeRanges(features, probabilities, model.Decoder);
            if (ranges.Count == 0)
            {
                Write("suggestion: 復号結果が空でした");
                return Task.FromResult<SuggestionSet?>(null);
            }

            var suggestionSet = new SuggestionSet(
                Source: source,
                ModelId: model.ModelId,
                Level: Current.Level,
                Ranges: ranges.Select(range => new SuggestedRange(
                    Guid.NewGuid(),
                    range.StartPts,
                    range.EndPtsExclusive,
                    range.Confidence,
                    model.Reasons)).ToList(),
                SegmentScores: probabilities.Select(value => (float)value).ToList(),
                CreatedAt: DateTimeOffset.UtcNow);

            Write($"suggestion: {ranges.Count} 件 / {model.ModelId}");
            return Task.FromResult<SuggestionSet?>(suggestionSet);
        }
        catch (OperationCanceledException)
        {
            return Task.FromResult<SuggestionSet?>(null);
        }
        catch (Exception exception)
        {
            // 学習は fail-open。提案の失敗で編集・保存を止めない（I5）。
            Write($"suggestion failed: {exception.GetType().Name}: {exception.Message}");
            return Task.FromResult<SuggestionSet?>(null);
        }
    }

    /// <summary>学習データをすべて消す（学習パネルの「学習データを消去」）。</summary>
    public Task ForgetAllAsync(CancellationToken cancellationToken = default)
    {
        try
        {
            _examples.ForgetAll();
            _features.ForgetAll();
            _models.ForgetAll();
            lock (_gate)
            {
                _cachedModel = null;
                _cachedModelId = null;
                _cachedPrior = null;
            }
            Write("learning: 学習データを消去しました");
            NotifyChanged();
        }
        catch (Exception exception)
        {
            Write($"learning forget failed: {exception.GetType().Name}: {exception.Message}");
        }

        return Task.CompletedTask;
    }

    /// <summary>1 つ前のモデルへ戻す。</summary>
    public Task RollbackModelAsync(CancellationToken cancellationToken = default)
    {
        try
        {
            if (!_models.TryRollback(out var modelId) || modelId is null)
            {
                Write("learning: 戻せるモデルがありません");
                return Task.CompletedTask;
            }

            lock (_gate)
            {
                _cachedModel = null;
                _cachedModelId = null;
                _cachedPrior = null;
            }
            Write($"learning: モデルを戻しました: {modelId}");
            NotifyChanged();
        }
        catch (Exception exception)
        {
            Write($"learning rollback failed: {exception.GetType().Name}: {exception.Message}");
        }

        return Task.CompletedTask;
    }

    /// <summary>
    /// 新しいモデルを採用したときに呼ぶ。キャッシュを捨てて次の <see cref="Current"/> から
    /// 新しいモデルを使う（学習は別スレッドで走るので、画面の表示だけ更新する）。
    /// </summary>
    public void InvalidateModel()
    {
        lock (_gate)
        {
            _cachedModel = null;
            _cachedModelId = null;
            _cachedPrior = null;
        }

        NotifyChanged();
    }

    private TrainedModel? CurrentModel()
    {
        var modelId = _models.CurrentModelId();
        if (modelId is null) return null;

        if (_cachedModel is not null && string.Equals(_cachedModelId, modelId, StringComparison.Ordinal))
        {
            return _cachedModel;
        }

        var model = _models.TryLoad(modelId);
        if (model is null) Write($"learning: モデルを読めません: {modelId}");

        _cachedModel = model;
        _cachedModelId = modelId;
        return model;
    }

    /// <summary>
    /// 層 A を組み立てる。モデルは層 A を持たないので、学習例と信号から毎回作る。
    /// 学習例が 3 本未満なら <see cref="PositionPrior.Empty"/>（＝学習不足）。
    /// </summary>
    private PositionPrior PriorFor(TrainedModel model)
    {
        lock (_gate)
        {
            if (_cachedPrior is not null && _cachedPrior.ExampleCount >= PositionPrior.MinimumExamples)
            {
                return _cachedPrior.WithPreferredAnchor(model.Anchor);
            }
        }

        var examples = new List<LearningExample>();
        var signals = new List<BaseSignals>();
        foreach (var example in _examples.LoadAll())
        {
            if (!example.IsTrainable) continue;
            var signal = _features.TryLoad(example.SourceSha256);
            if (signal is null) continue;
            examples.Add(example);
            signals.Add(signal);
        }

        if (examples.Count == 0) return PositionPrior.Empty;

        var prior = PositionPrior.Train(examples, signals).WithPreferredAnchor(model.Anchor);
        lock (_gate) _cachedPrior = prior;
        return prior;
    }

    private static AutomationLevel LevelOf(TrainedModel? model, int exampleCount)
    {
        // モデルが無ければ収集のみ（計画書 §5.7）。あるときは CV の再現率で決める。
        if (model is null) return AutomationLevel.Collecting;
        if (model.Metrics.ClipRecall >= 0.9) return AutomationLevel.Queue;
        if (model.Metrics.ClipRecall >= 0.75) return AutomationLevel.Draft;
        if (model.Metrics.ClipRecall >= 0.6) return AutomationLevel.Suggest;
        return AutomationLevel.Collecting;
    }

    private static int RequiredExamplesFor(AutomationLevel level) => level switch
    {
        AutomationLevel.Collecting => 5,
        AutomationLevel.Suggest => 15,
        AutomationLevel.Draft => 30,
        _ => 0,
    };

    private static string Summary(AutomationLevel level, int exampleCount, TrainedModel? model)
    {
        if (model is null) return $"学習 {exampleCount} 本・モデルなし";
        var recall = model.Metrics.ClipRecall.ToString("P0", System.Globalization.CultureInfo.InvariantCulture);
        return $"学習 {exampleCount} 本・{LevelName(level)}（再現率 {recall}）";
    }

    private static string LevelName(AutomationLevel level) => level switch
    {
        AutomationLevel.Collecting => "収集中",
        AutomationLevel.Suggest => "提案",
        AutomationLevel.Draft => "下書き",
        AutomationLevel.Queue => "連続確認",
        _ => "不明",
    };

    private void Write(string message) => _log.Add(message);

    /// <summary>内部のログ（診断用）。</summary>
    public IReadOnlyList<string> Log
    {
        get
        {
            lock (_gate) return _log.ToList();
        }
    }
}
