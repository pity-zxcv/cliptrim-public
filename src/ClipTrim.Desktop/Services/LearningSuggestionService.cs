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
public sealed class LearningSuggestionService : IClipSuggestionService, ILearningWarmUp, ILearningStatusProvider, ILearningPanelProvider
{
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;
    private readonly object _gate = new();
    private readonly List<string> _log = new();

    /// <summary>
    /// 基礎信号の抽出（記録側と共有）。学習時と同じ特徴（音声フレーム特徴を含む）で採点するため、
    /// 本番では記録側と同じ抽出器のキャッシュを渡す。
    /// </summary>
    private readonly LearningSignalCache _signals;
    private readonly IAutomationLevelSettings? _levelSettings;

    /// <summary>
    /// レベルを 1 段ずつ動かすための前回の判定。<see cref="_snapshot"/> を作り直すときだけ更新する
    /// （画面の再読み込みや通知のたびに進級させないため）。
    /// </summary>
    private AutomationLevel _level;

    /// <summary>学習パネルの材料のキャッシュ（モデル ID・学習例数・上限設定で見分ける）。</summary>
    private LearningPanelView? _snapshot;
    private string _snapshotModelId = string.Empty;
    private int _snapshotTrainable = -1;
    private string _snapshotSettings = string.Empty;

    private TrainedModel? _cachedModel;
    private string? _cachedModelId;

    /// <summary>層 A の組み立てに使う学習例と信号（モデルと同じもの）。</summary>
    private PositionPrior? _cachedPrior;

    /// <param name="examples">学習例。</param>
    /// <param name="features">基礎信号。</param>
    /// <param name="models">学習済みモデル。</param>
    /// <param name="levelSettings">
    /// 自動化レベルの上限・しきい値（設定）。null なら計画書 §5.7 の既定値・上限なし。
    /// 画面の学習パネルから上限を変えられるように、ホストが <see cref="AppSettingsAutomationLevels"/> を渡す。
    /// </param>
    /// <param name="signals">
    /// 基礎信号の抽出キャッシュ。ホストは <see cref="LearningRecorder"/> と同じものを渡す（二重抽出の防止）。
    /// null なら音声デコードをしない簡易版（試験用）。
    /// </param>
    public LearningSuggestionService(
        LearningExampleStore examples,
        FeatureStore features,
        ModelStore models,
        IAutomationLevelSettings? levelSettings = null,
        LearningSignalCache? signals = null)
    {
        _examples = examples ?? throw new ArgumentNullException(nameof(examples));
        _features = features ?? throw new ArgumentNullException(nameof(features));
        _models = models ?? throw new ArgumentNullException(nameof(models));
        _levelSettings = levelSettings;
        _signals = signals ?? new LearningSignalCache(new BaseSignalExtractor(extractAudio: false));
    }

    /// <inheritdoc />
    public event EventHandler<LearningStatus>? Changed;

    /// <summary>学習パネルの購読者（<see cref="ILearningPanelProvider.Changed"/>）。</summary>
    private EventHandler<LearningPanelView>? _panelChanged;

    /// <inheritdoc />
    event EventHandler<LearningPanelView>? ILearningPanelProvider.Changed
    {
        add => _panelChanged += value;
        remove => _panelChanged -= value;
    }

    /// <summary>
    /// 学習の状態が変わったことを購読者へ知らせる（モデルを採用した・巻き戻した・消去したとき）。
    /// </summary>
    public void NotifyChanged()
    {
        var status = Current;
        var panel = Panel;
        Changed?.Invoke(this, status);
        _panelChanged?.Invoke(this, panel);
    }

    /// <summary>学習の状態（ヘッダーのチップと学習パネルに出す）。</summary>
    /// <remarks>
    /// 読み取るたびに評価し直すが、<b>同じモデルの間は同じレベルを返す</b>。
    /// 画面の再描画で行がひとりでに進まないようにするため（昇格は 1 段ずつ）。
    /// </remarks>
    public LearningStatus Current
    {
        get
        {
            lock (_gate)
            {
                var model = CurrentModel();
                var snapshot = BuildSnapshot(model);
                return new LearningStatus(
                    snapshot.Level,
                    snapshot.ExampleCount,
                    snapshot.RequiredExampleCount,
                    model?.ModelId,
                    model?.CreatedAt,
                    snapshot.Headline);
            }
        }
    }

    /// <inheritdoc />
    LearningPanelView ILearningPanelProvider.Current => Panel;

    /// <summary>
    /// 学習パネルの 1 画面分（docs/auto-cut-learning-plan.md §7.3）。
    /// 数値と文はここで組み立て済み。表示（XAML）は M3b の担当。
    /// </summary>
    public LearningPanelView Panel
    {
        get
        {
            lock (_gate) return BuildSnapshot(CurrentModel());
        }
    }

    /// <summary>現在の自動化レベル。</summary>
    public AutomationLevel Level
    {
        get
        {
            lock (_gate) return BuildSnapshot(CurrentModel()).Level;
        }
    }

    /// <summary>上限レベル（設定）。</summary>
    public AutomationLevel Cap => _levelSettings?.Current.Cap ?? AutomationLevelSettings.Default.Cap;

    /// <summary>
    /// この録画を学習から除外する（学習パネルの「この録画を学習から除外」。docs §6.5）。
    /// </summary>
    /// <remarks>
    /// 記録は消さずに <see cref="LearningExample.ExcludedFromTraining"/> を立てるだけ
    /// （後から戻せるようにするため）。特徴量も残す（I5・I7）。
    /// </remarks>
    /// <returns>実際に切り替えたとき true（学習例が無い・すでに除外済みのときは false）。</returns>
    public Task<bool> ExcludeFromTrainingAsync(string sourceSha256, CancellationToken cancellationToken = default)
    {
        if (!LearningExampleStore.IsUsableKey(sourceSha256)) return Task.FromResult(false);

        try
        {
            var changed = false;
            _examples.Update(sourceSha256, current =>
            {
                if (current is null || current.ExcludedFromTraining) return current;
                changed = true;
                return current with { ExcludedFromTraining = true };
            });

            if (changed) InvalidateLearningCache();
            Write($"learning: 学習から除外: {ShortSha(sourceSha256)} -> {changed}");
            return Task.FromResult(changed);
        }
        catch (Exception exception)
        {
            // 学習は fail-open。除外の失敗で編集を止めない（I5）。
            WriteException("exclude from training failed", exception);
            return Task.FromResult(false);
        }
    }

    /// <summary>この録画の除外を取り消す（学習パネルの「学習に戻す」）。</summary>
    public Task<bool> IncludeInTrainingAsync(string sourceSha256, CancellationToken cancellationToken = default)
    {
        if (!LearningExampleStore.IsUsableKey(sourceSha256)) return Task.FromResult(false);

        try
        {
            var changed = false;
            _examples.Update(sourceSha256, current =>
            {
                if (current is null || !current.ExcludedFromTraining) return current;
                changed = true;
                return current with { ExcludedFromTraining = false };
            });

            if (changed) InvalidateLearningCache();
            Write($"learning: 学習に戻す: {ShortSha(sourceSha256)} -> {changed}");
            return Task.FromResult(changed);
        }
        catch (Exception exception)
        {
            WriteException("include in training failed", exception);
            return Task.FromResult(false);
        }
    }

    /// <summary>
    /// 録画を開いた直後に基礎信号の抽出を先回りで始める（<see cref="ILearningWarmUp"/>）。
    /// 待たずに戻り、失敗しても例外を出さない（I5）。
    /// </summary>
    public void WarmUp(PacketIndex index)
    {
        if (index is null) return;
        try
        {
            var task = _signals.GetOrStart(index);
            // 結果は使わない（キャッシュに載せるだけ）。失敗は観測してログへ。
            _ = task.ContinueWith(
                finished => Write($"warm-up failed: {finished.Exception?.GetBaseException().Message}"),
                CancellationToken.None,
                TaskContinuationOptions.OnlyOnFaulted,
                TaskScheduler.Default);
        }
        catch (Exception exception)
        {
            WriteException("warm-up failed", exception);
        }
    }

    /// <summary>
    /// 提案を計算する。<b>UI スレッドを塞がない</b>：重い処理（音声デコードの待ち・特徴の組み立て・採点）は
    /// すべてスレッドプール上で行い、呼び出し側へは未完了の Task をすぐ返す。
    /// </summary>
    /// <remarks>
    /// <paramref name="cancellationToken"/> が取り消されたら <see cref="OperationCanceledException"/> を投げる
    /// （呼び出し側は時間切れを「計算できなかった」と表示するため。計画書 §6.5）。
    /// それ以外の失敗は fail-open（I5）で、ログに残して null を返す。
    /// </remarks>
    public Task<SuggestionSet?> SuggestAsync(string path, PacketIndex index, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(index);
        return Task.Run(() => SuggestCoreAsync(index, cancellationToken), cancellationToken);
    }

    private async Task<SuggestionSet?> SuggestCoreAsync(PacketIndex index, CancellationToken cancellationToken)
    {
        try
        {
            TrainedModel? model;
            lock (_gate) model = CurrentModel();
            if (model is null || !model.IsValid())
            {
                Write("suggestion: モデルが無いので提案しません");
                return null;
            }

            var source = index.Source;
            // 抽出は共有の Task。取り消されるのは「待つこと」だけで、抽出は続けて次回に使い回す。
            var signals = await _signals.GetOrStart(index).WaitAsync(cancellationToken).ConfigureAwait(false);
            var grid = signals.Grid;
            if (grid.Count == 0)
            {
                Write("suggestion: セグメントが無いので提案しません");
                return null;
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
                return null;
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
            return suggestionSet;
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            // 時間切れ・録画の切り替え。null（＝提案なし）にすると「計算できなかった」と区別できないので投げ直す。
            throw;
        }
        catch (Exception exception)
        {
            // 学習は fail-open。提案の失敗で編集・保存を止めない（I5）。
            Write($"suggestion failed: {exception.GetType().Name}: {exception.Message}");
            return null;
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
            _signals.Clear();
            lock (_gate)
            {
                _cachedModel = null;
                _cachedModelId = null;
                _cachedPrior = null;
                _snapshot = null;
                // 学習データが無くなったので、レベルも収集へ戻す（しきい値の判定をやり直す）。
                _level = AutomationLevel.Collecting;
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
                _snapshot = null;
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
            _snapshot = null;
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

    /// <summary>
    /// 現在の学習例とモデルの成績から、レベル判定と学習パネルの材料を作る。
    /// 呼び出し側で <see cref="_gate"/> を取っていること。
    /// </summary>
    /// <remarks>
    /// 交差検証の成績（<see cref="TrainedModel.Metrics"/>）は CV の値そのものを使う。
    /// 直近 10 本の実績（無修正率・却下率・境界のずれ・見逃し）は保存記録から数える。
    /// レベルの上げ下げは <see cref="AutomationPolicy"/> に任せる（1 段ずつ）。
    /// </remarks>
    private LearningPanelView BuildSnapshot(TrainedModel? model)
    {
        var modelId = model?.ModelId ?? string.Empty;
        var examples = _examples.LoadAll();
        var trainable = examples.Count(example => example.IsTrainable);
        var settings = _levelSettings?.Current ?? AutomationLevelSettings.Default;

        // 上限やしきい値を変えたら判定し直す（設定 → パネルへすぐ反映する）。
        var settingsKey = SettingsKey(settings);

        // 同じモデル・同じ学習例・同じ設定なら、前回の判定をそのまま返す。
        // これをしないと「1 段ずつ」の意味が無くなり、画面の再読み込みだけでレベルが進む。
        if (_snapshot is not null
            && string.Equals(_snapshotModelId, modelId, StringComparison.Ordinal)
            && _snapshotTrainable == trainable
            && string.Equals(_snapshotSettings, settingsKey, StringComparison.Ordinal))
        {
            return _snapshot;
        }

        var assessment = LevelAssessment.Create(
            examples,
            model?.Metrics.ClipRecall ?? 0,
            model?.Metrics.BoundaryErrorMedianSegments ?? 0);

        var decision = AutomationPolicy.Evaluate(assessment, settings.Cap, settings.Thresholds, _level);
        _level = decision.Level;

        var recent = AutomationPolicy.SummarizeRecentOutcomes(examples);
        var required = LearningPanelSummary.RequiredExamplesFor(decision.Level, settings.Thresholds);
        var snapshot = LearningPanelSummary.Create(decision, assessment, recent, model?.ModelId, required);

        _snapshot = snapshot;
        _snapshotModelId = modelId;
        _snapshotTrainable = trainable;
        _snapshotSettings = settingsKey;
        return snapshot;
    }

    /// <summary>設定の違いで判定が変わるものだけを集めたキー。</summary>
    private static string SettingsKey(AutomationLevelSettings settings) => string.Create(
        System.Globalization.CultureInfo.InvariantCulture,
        $"{(int)settings.Cap}|{settings.Thresholds.SuggestExamples}|{settings.Thresholds.SuggestRecall:0.###}"
        + $"|{settings.Thresholds.DraftExamples}|{settings.Thresholds.DraftRecall:0.###}"
        + $"|{settings.Thresholds.DraftMaximumBoundaryError:0.###}|{settings.Thresholds.DraftMaximumRejectionRate:0.###}"
        + $"|{settings.Thresholds.QueueExamples}|{settings.Thresholds.QueueMinimumUnchangedRate:0.###}"
        + $"|{settings.Thresholds.QueueMaximumManualAdded}");

    /// <summary>学習に使うデータが変わったので、層 A のキャッシュを作り直させる。</summary>
    private void InvalidateLearningCache()
    {
        lock (_gate)
        {
            _cachedModel = null;
            _cachedModelId = null;
            _cachedPrior = null;
            _snapshot = null;
        }

        NotifyChanged();
    }

    /// <summary>診断ログの保持行数（古い行から捨てる）。提案のたびに増えるので上限が要る。</summary>
    private const int MaximumLogLines = 200;

    private void Write(string message)
    {
        // 提案はスレッドプールで走るので、ログへの追加は排他する。
        lock (_gate)
        {
            _log.Add(message);
            if (_log.Count > MaximumLogLines) _log.RemoveRange(0, _log.Count - MaximumLogLines);
        }
    }

    private void WriteException(string message, Exception exception) =>
        Write($"learning: {message}: {exception.GetType().Name}: {exception.Message}");

    private static string ShortSha(string? sha256) =>
        string.IsNullOrEmpty(sha256) ? string.Empty : (sha256.Length <= 8 ? sha256 : sha256[..8]);

    /// <summary>内部のログ（診断用）。</summary>
    public IReadOnlyList<string> Log
    {
        get
        {
            lock (_gate) return _log.ToList();
        }
    }
}
