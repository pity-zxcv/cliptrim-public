using ClipTrim.Core.Learning.Models;

namespace ClipTrim.Core.Learning;

/// <summary>学習の調整値（既定は本番向け。テストでは木の本数を絞って速くできる）。</summary>
/// <param name="MaximumTrees">ブースティングの最大本数。</param>
/// <param name="LearningRate">ブースティングの学習率。</param>
/// <param name="DecoderGrid">復号パラメーターの格子。null なら形状から既定の格子を作る。</param>
/// <param name="EnableBoostedTrees">層 B-2 を試すか。</param>
public sealed record TrainerOptions(
    int MaximumTrees = BoostedTrees.MaximumTrees,
    double LearningRate = BoostedTrees.DefaultLearningRate,
    IReadOnlyList<DecoderParameters>? DecoderGrid = null,
    bool EnableBoostedTrees = true)
{
    /// <summary>本番の既定値。</summary>
    public static TrainerOptions Default { get; } = new();
}

/// <summary>学習の結果。</summary>
/// <param name="Model">採用したモデル（<see cref="TrainedModel.Decoder"/> と <see cref="TrainedModel.Metrics"/> 確定済み）。</param>
/// <param name="Accepted">現行モデルより悪くないので採用してよいか。</param>
/// <param name="Reason">採用・不採用の理由（ログと学習パネル用）。</param>
/// <param name="Baselines">素朴な基準（層 A のみ）の成績。</param>
/// <param name="Candidates">候補ごとの成績（層 A / 層 B-1 / 層 B-2）。採用した 1 本だけでなく全部返す。</param>
public sealed record TrainingResult(
    TrainedModel Model,
    bool Accepted,
    string Reason,
    EvaluationMetrics Baselines,
    IReadOnlyList<TrainerCandidate> Candidates);

/// <summary>候補モデル 1 本の成績（docs/auto-cut-learning-plan.md §8 の比較表に出す）。</summary>
/// <param name="Kind">モデルの種類。</param>
/// <param name="Metrics">録画単位 CV の指標。</param>
/// <param name="Decoder">CV で選ばれた復号パラメーター。</param>
/// <param name="Selected">この候補が採用されたか。</param>
public sealed record TrainerCandidate(
    TrainedModelKind Kind,
    EvaluationMetrics Metrics,
    DecoderParameters Decoder,
    bool Selected)
{
    /// <summary>表示用の名前（<see cref="TrainedModel.KindName"/> と同じ表記）。</summary>
    public string KindName => Kind switch
    {
        TrainedModelKind.PositionPrior => "層A（位置の癖）",
        TrainedModelKind.Logistic => "層B-1（ロジスティック回帰）",
        TrainedModelKind.BoostedTrees => "層B-2（勾配ブースティング木）",
        _ => "不明",
    };
}

/// <summary>
/// 学習一式（docs/auto-cut-learning-plan.md §5.5）。特徴量 → 層 A/B → 復号パラメーターの格子探索 → 評価。
/// </summary>
/// <remarks>
/// <para>
/// <b>ファイル IO を持たない。</b>入力は学習例と基礎信号のリストだけ、出力は <see cref="TrainedModel"/> だけ。
/// 保存は M1 の Store（<c>ModelStore</c>）が行う。Core は IO を持たない方針を守る。
/// </para>
/// <para>
/// <b>決定的。</b>乱数を使わず、同じデータなら同じモデルになる（計画書 §5.5）。分割は必ず録画単位
/// （leave-one-recording-out。同一 SHA の重複は同じ側）。
/// </para>
/// <para>
/// <b>チャンピオン/チャレンジャー。</b>新モデルの CV クリップ再現率が現行モデルを同じ分割で
/// <see cref="RejectionMargin"/> 以上下回ったら <see cref="TrainingResult.Accepted"/> を false にする
/// （呼び出し側は現行モデルを据え置く）。
/// </para>
/// <para>
/// 交差検証は「折ごとに 1 回だけ学習」し、その out-of-fold 確率を使って復号パラメーターを格子探索する。
/// パラメーターごとに学習し直すと現在の規模（30 本 × 172 セグメント）では現実的でないため。
/// </para>
/// </remarks>
/// <summary>
/// 学習に使う 1 録画分。除外済み・学習不能は落としてある（<see cref="Trainer.Prepare"/> が作る）。
/// </summary>
/// <remarks>
/// 名前空間レベルに置くのは、<see cref="Evaluation"/> の素朴な基準（末尾オフセットの複写）も
/// 同じ「録画＋基礎信号」の対を引数に取るため。Trainer の入れ子にすると Evaluation から参照できない。
/// </remarks>
public sealed record PreparedRecording(LearningExample Example, BaseSignals Signals, DateTimeOffset Time);

public static class Trainer
{
    /// <summary>乱数の固定 seed（将来乱数を使う場合のため。現在は未使用）。</summary>
    public const int RandomSeed = 20261112;

    /// <summary>現行モデルを差し替えない余裕（計画書 §5.5 の 0.02）。</summary>
    public const double RejectionMargin = 0.02;

    /// <summary>
    /// 学習に必要な最低録画本数（層 B-1 の <see cref="LogisticModel.MinimumExamples"/> と同じ）。
    /// これ未満では層 B を学習せず、層 A だけになる。CLI の「あと何本必要か」に使う。
    /// </summary>
    public const int MinimumRecordingsForTraining = LogisticModel.MinimumExamples;

    /// <summary>交差検証の折を並列に回す下限の録画本数。これ未満では直列のまま。</summary>
    private const int ParallelFoldThreshold = 4;

    /// <summary>学習の入力（学習例と基礎信号の対）。</summary>
    /// <param name="Examples">学習例。</param>
    /// <param name="Signals">同じ並びの基礎信号。</param>
    /// <param name="RecordingTimes">録画した時刻（新しさの重みに使う。同じ並び）。</param>
    public sealed record TrainingInput(
        IReadOnlyList<LearningExample> Examples,
        IReadOnlyList<BaseSignals> Signals,
        IReadOnlyList<DateTimeOffset> RecordingTimes)
    {
        /// <summary>学習例と基礎信号から作る（録画時刻は <see cref="LearningExample.UpdatedAt"/> で代用）。</summary>
        public static TrainingInput From(IReadOnlyList<LearningExample> examples, IReadOnlyList<BaseSignals> signals)
        {
            ArgumentNullException.ThrowIfNull(examples);
            ArgumentNullException.ThrowIfNull(signals);

            var count = Math.Min(examples.Count, signals.Count);
            var times = new List<DateTimeOffset>(count);
            for (var i = 0; i < count; i++) times.Add(examples[i].UpdatedAt);
            return new TrainingInput(examples, signals, times);
        }
    }

    /// <summary>
    /// 学習する。<paramref name="currentModel"/> を渡すとチャンピオン/チャレンジャーで採否を決める。
    /// </summary>
    /// <param name="input">学習例と基礎信号。</param>
    /// <param name="currentModel">現行モデル。無ければ null。</param>
    /// <param name="now">作成時刻（指定しなければ <see cref="DateTimeOffset.UtcNow"/>）。</param>
    /// <param name="options">調整値。null なら既定。</param>
    public static TrainingResult? Train(
        TrainingInput input,
        TrainedModel? currentModel = null,
        DateTimeOffset? now = null,
        TrainerOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(input);

        var settings = options ?? TrainerOptions.Default;
        var prepared = Prepare(input);
        if (prepared.Count == 0) return null;

        var createdAt = now ?? DateTimeOffset.UtcNow;
        var modelId = $"model-{createdAt:yyyyMMddHHmmss}";

        // ---- 特徴量（録画ごとに 1 回だけ作る）----
        var features = new List<RecordingFeatures>(prepared.Count);
        foreach (var item in prepared) features.Add(FeatureBuilder.Build(item.Signals));

        // ---- 層 A（末尾基準と先頭基準を CV で比べて選ぶ）----
        var anchor = ChooseAnchor(prepared, features);
        var prior = PositionPrior.Train(
            prepared.Select(item => item.Example).ToList(),
            prepared.Select(item => item.Signals).ToList()).WithPreferredAnchor(anchor);

        var examples = prepared.Select(item => item.Example).ToList();
        var baseline = EvaluateBaselines(prepared, features, anchor);

        // ---- 復号パラメーターの格子（形状から既定を作る）----
        var candidates = settings.DecoderGrid ?? DefaultDecoderGrid(prior.Shape);

        // ---- 候補モデルを録画単位の CV で比べる ----
        var evaluated = new List<(TrainedModelKind Kind, ModelEvaluation Evaluation)>();

        evaluated.Add((
            TrainedModelKind.PositionPrior,
            EvaluateKind(TrainedModelKind.PositionPrior, prepared, features, anchor, candidates)));

        var matrices = BuildMatrices(prepared, features, anchor);
        var labels = BuildLabels(prepared);
        var weights = BuildWeights(prepared);

        LogisticModel? logistic = null;
        BoostedTrees? trees = null;
        if (matrices.Count >= LogisticModel.MinimumExamples)
        {
            logistic = LogisticModel.Train(matrices, labels, weights);
            if (logistic is not null)
            {
                var evaluation = EvaluateKind(TrainedModelKind.Logistic, prepared, features, anchor, candidates);
                // 有効な折が 0 件の空評価は採用候補に混ぜない。
                if (evaluation.Metrics.RecordingCount > 0)
                {
                    evaluated.Add((TrainedModelKind.Logistic, evaluation));
                }
            }
        }

        if (settings.EnableBoostedTrees && matrices.Count >= BoostedTrees.MinimumExamples)
        {
            trees = BoostedTrees.Train(
                matrices,
                labels,
                weights,
                settings.LearningRate,
                settings.MaximumTrees);
            if (trees is not null)
            {
                var evaluation = EvaluateKind(TrainedModelKind.BoostedTrees, prepared, features, anchor, candidates);
                if (evaluation.Metrics.RecordingCount > 0)
                {
                    evaluated.Add((TrainedModelKind.BoostedTrees, evaluation));
                }
            }
        }

        // ---- 選ぶ: 素朴な基準を上回る最も良いモデル ----
        var best = evaluated[0];
        foreach (var candidate in evaluated.Skip(1))
        {
            if (IsBetter(candidate.Evaluation.Metrics, best.Evaluation.Metrics)) best = candidate;
        }

        // 層 B が「層 A のみ」の成績を下回るなら層 A を採用する（計画書 §5.6）。
        var positionOnly = evaluated[0];
        if (best.Kind != TrainedModelKind.PositionPrior
            && best.Evaluation.Metrics.ClipRecall < positionOnly.Evaluation.Metrics.ClipRecall - 1e-9)
        {
            best = positionOnly;
        }

        var model = BuildModel(modelId, createdAt, best.Kind, best.Evaluation, prior, anchor, prepared, logistic, trees)
            with
        {
            // 素朴な基準（層 A のみを fold ごとに学習し直したもの）も一緒に残す。
            BaselineMetrics = baseline,
            Reasons = prior.Reasons(anchor),
            Metrics = best.Evaluation.Metrics,
            Decoder = best.Evaluation.Decoder,
        };

        // 現行モデルが無効・旧スキーマなら推論に使えない（ToScorer が null を返す）ので、
        // チャンピオンとして比較しない。無いものとして扱い、新しい有効モデルを必ず採用する。
        var champion = currentModel is not null
            && currentModel.FeatureSchemaVersion == FeatureBuilder.FeatureSetVersion
            && currentModel.IsValid()
            ? currentModel
            : null;
        var accepted = champion is null || !IsWorse(best.Evaluation.Metrics, champion.Metrics);
        var reason = accepted
            ? $"採用: {model.KindName}（CV クリップ再現率 {best.Evaluation.Metrics.ClipRecall:P0}）"
            : $"据え置き: 現行モデルより再現率が {RejectionMargin:P0} 以上低い";

        // 候補ごとの成績も返す（CLI の比較表と学習パネルの「なぜこのモデルか」に使う）。
        // 復号パラメーターの格子も candidates という名前なので、こちらは別名にする。
        var candidateResults = evaluated
            .Select(candidate => new TrainerCandidate(
                candidate.Kind,
                candidate.Evaluation.Metrics,
                candidate.Evaluation.Decoder,
                Selected: candidate.Kind == model.Kind))
            .ToList();

        return new TrainingResult(model, accepted, reason, baseline, candidateResults);
    }

    /// <summary>新モデルの成績が現行を <see cref="RejectionMargin"/> 以上下回るか（同じ分割で比較する前提）。</summary>
    public static bool IsWorse(EvaluationMetrics challenger, EvaluationMetrics champion)
    {
        ArgumentNullException.ThrowIfNull(challenger);
        ArgumentNullException.ThrowIfNull(champion);

        return challenger.ClipRecall < champion.ClipRecall - RejectionMargin;
    }

    /// <summary>学習例から、学習に使えるものだけを取り出して並べる。</summary>
    public static IReadOnlyList<PreparedRecording> Prepare(TrainingInput input)
    {
        ArgumentNullException.ThrowIfNull(input);

        var count = Math.Min(input.Examples.Count, Math.Min(input.Signals.Count, input.RecordingTimes.Count));
        var result = new List<PreparedRecording>(count);
        for (var i = 0; i < count; i++)
        {
            var example = input.Examples[i];
            var signals = input.Signals[i];
            if (!example.IsTrainable) continue;
            if (signals.Grid.IsEmpty) continue;
            // 特徴は基礎信号から常に現在の FeatureSetVersion で作り直せるので、
            // 記録時のスキーマ版が現行以下（1 以上）なら学習に使う。未来の不明な版は除外する。
            if (example.FeatureSchemaVersion is < 1 or > FeatureBuilder.FeatureSetVersion) continue;
            result.Add(new PreparedRecording(example, signals, input.RecordingTimes[i]));
        }

        return result;
    }

    /// <summary>録画単位の交差検証で層 A の基準（末尾／先頭）を選ぶ。</summary>
    public static PositionAnchor ChooseAnchor(
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<RecordingFeatures> features)
    {
        ArgumentNullException.ThrowIfNull(prepared);
        ArgumentNullException.ThrowIfNull(features);

        var count = Math.Min(prepared.Count, features.Count);
        var fromEnd = 0.0;
        var fromStart = 0.0;

        for (var fold = 0; fold < count; fold++)
        {
            var training = TrainingIndices(count, fold);
            if (training.Count == 0) continue;

            var prior = TrainPrior(prepared, training, PositionAnchor.FromEnd);
            if (prior.IsInsufficient) continue;

            var secondsPerTick = SecondsPerTick(features[fold]);
            var grid = features[fold].Context.Grid;
            var actual = prepared[fold].Example.KeptRanges
                .Select(range => new LearningRange(range.StartPts, range.EndPts))
                .ToList();
            var parameters = DecoderParameters.Default with
            {
                MinimumLengthSeconds = prior.Shape.MinimumLengthNoiseGuardSeconds,
                MaximumClipCount = prior.Shape.MaximumClipCount > 0 ? prior.Shape.MaximumClipCount + 1 : 0,
            };

            foreach (var anchor in new[] { PositionAnchor.FromEnd, PositionAnchor.FromStart })
            {
                var scores = ScaleToUnit(prior.Scores(grid, secondsPerTick, anchor));
                var predicted = RangeDecoder.DecodeRanges(features[fold], scores, parameters);
                var recall = Evaluation.Evaluate(grid, actual, predicted).ClipRecall;
                if (anchor == PositionAnchor.FromEnd) fromEnd += recall;
                else fromStart += recall;
            }
        }

        return PositionPrior.BetterAnchor(fromEnd, fromStart);
    }

    /// <summary>素朴な基準（層 A のみを fold ごとに学習し直す）の成績。</summary>
    public static EvaluationMetrics EvaluateBaselines(
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<RecordingFeatures> features,
        PositionAnchor anchor)
    {
        ArgumentNullException.ThrowIfNull(prepared);
        ArgumentNullException.ThrowIfNull(features);

        var count = Math.Min(prepared.Count, features.Count);
        // 中央値や秒の被覆率は録画ごとの平均では出せないので、集計器に溜めて最後に 1 度だけ指標化する
        // （docs/auto-cut-learning-plan.md §5.6）。
        var total = new EvaluationAccumulator();

        for (var fold = 0; fold < count; fold++)
        {
            var training = TrainingIndices(count, fold);
            if (training.Count == 0) continue;

            var prior = TrainPrior(prepared, training, anchor);
            var secondsPerTick = SecondsPerTick(features[fold]);
            var grid = features[fold].Context.Grid;
            var actual = prepared[fold].Example.KeptRanges
                .Select(range => new LearningRange(range.StartPts, range.EndPts))
                .ToList();
            var parameters = DecoderParameters.Default with
            {
                MinimumLengthSeconds = prior.Shape.MinimumLengthNoiseGuardSeconds,
                MaximumClipCount = prior.Shape.MaximumClipCount > 0 ? prior.Shape.MaximumClipCount + 1 : 0,
            };

            var predicted = RangeDecoder.DecodeRanges(features[fold], ScaleToUnit(prior.Scores(grid, secondsPerTick, anchor)), parameters);
            total.Add(grid, actual, predicted);
        }

        return total.ToMetrics();
    }

    /// <summary>復号パラメーターの既定の格子（過去クリップの形から作る）。</summary>
    /// <remarks>
    /// 最短長には 5 パーセンタイルではなく <see cref="ClipShapeStatistics.MinimumLengthNoiseGuardSeconds"/>
    /// を使う。5 パーセンタイルをそのまま下限にすると、予測がわずかに短いだけで実クリップを
    /// 丸ごと捨ててしまう（実測で再現率 0.915 → 0.366）。
    /// </remarks>
    public static IReadOnlyList<DecoderParameters> DefaultDecoderGrid(ClipShapeStatistics shape)
    {
        ArgumentNullException.ThrowIfNull(shape);

        var minimumLength = shape.IsEmpty ? 0 : shape.MinimumLengthNoiseGuardSeconds;
        var maximumClips = shape.MaximumClipCount > 0 ? shape.MaximumClipCount + 1 : 0;
        var mergeGap = shape.IsEmpty ? 0 : minimumLength / 2;
        return DecoderParameters.Grid(minimumLength, maximumClips, mergeGap);
    }

    /// <summary>録画単位の fold 評価（成績と選んだ復号パラメーター）。</summary>
    public sealed record ModelEvaluation(EvaluationMetrics Metrics, DecoderParameters Decoder);

    // ---- 内部 ----

    /// <summary>
    /// 1 種類のモデルを録画単位の交差検証で評価する。折ごとに 1 回だけ学習し、
    /// out-of-fold の確率列に対して復号パラメーターの格子探索を行う。
    /// </summary>
    private static ModelEvaluation EvaluateKind(
        TrainedModelKind kind,
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<RecordingFeatures> features,
        PositionAnchor anchor,
        IReadOnlyList<DecoderParameters> candidates)
    {
        var count = Math.Min(prepared.Count, features.Count);
        var outOfFold = new double[]?[count];

        // 各折は完全に独立しており、outOfFold[fold] にだけ書き込むので並列にできる。
        // 後段の格子探索・集計は従来どおり fold = 0..count-1 の順なので、結果は直列時と同じ
        // （完全決定性）。
        if (count >= ParallelFoldThreshold)
        {
            Parallel.For(0, count, fold =>
            {
                var training = TrainingIndices(count, fold);
                if (training.Count == 0) return;
                outOfFold[fold] = FitAndScore(kind, training, prepared, features, fold, anchor);
            });
        }
        else
        {
            for (var fold = 0; fold < count; fold++)
            {
                var training = TrainingIndices(count, fold);
                if (training.Count == 0) continue;
                outOfFold[fold] = FitAndScore(kind, training, prepared, features, fold, anchor);
            }
        }

        var best = EvaluationMetrics.Empty;
        var bestParameters = candidates.Count > 0 ? candidates[0] : DecoderParameters.Default;
        var bestF2 = double.NegativeInfinity;
        var bestRecall = double.NegativeInfinity;

        foreach (var parameters in candidates)
        {
            var total = new EvaluationAccumulator();
            var folds = 0;

            for (var fold = 0; fold < count; fold++)
            {
                var probabilities = outOfFold[fold];
                if (probabilities is null) continue;

                var grid = features[fold].Context.Grid;
                var actual = prepared[fold].Example.KeptRanges
                    .Select(range => new LearningRange(range.StartPts, range.EndPts))
                    .ToList();
                var predicted = RangeDecoder.DecodeRanges(features[fold], ScaleToUnit(probabilities), parameters);
                total.Add(grid, actual, predicted);
                folds++;
            }

            if (folds == 0) continue;
            var metrics = total.ToMetrics();
            var f2 = metrics.F2;
            if (f2 > bestF2 + 1e-12 || (Math.Abs(f2 - bestF2) <= 1e-12 && metrics.ClipRecall > bestRecall))
            {
                bestF2 = f2;
                bestRecall = metrics.ClipRecall;
                best = metrics;
                bestParameters = parameters;
            }
        }

        return new ModelEvaluation(best, bestParameters);
    }

    /// <summary>学習側の添字だけでモデルを当て直し、評価側の確率列を返す（評価側の情報は使わない）。</summary>
    private static double[]? FitAndScore(
        TrainedModelKind kind,
        IReadOnlyList<int> trainingIndices,
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<RecordingFeatures> features,
        int evaluationIndex,
        PositionAnchor anchor)
    {
        if (trainingIndices.Count == 0) return null;

        var evaluationFeatures = features[evaluationIndex];
        var secondsPerTick = SecondsPerTick(evaluationFeatures);
        var localPrior = TrainPrior(prepared, trainingIndices, anchor);

        if (kind == TrainedModelKind.PositionPrior)
        {
            return localPrior.Scores(evaluationFeatures.Context.Grid, secondsPerTick, anchor);
        }

        var matrices = new List<SegmentMatrix>(trainingIndices.Count);
        var labels = new List<bool[]>(trainingIndices.Count);
        foreach (var index in trainingIndices)
        {
            var feature = features[index];
            matrices.Add(SegmentMatrix.Create(
                feature,
                PositionPrior.ToLogOdds(localPrior.Scores(feature.Context.Grid, SecondsPerTick(feature), anchor))));
            labels.Add(KeepMask(prepared[index]));
        }

        var weights = BuildWeights(prepared, trainingIndices);
        // LOO-CV の各折は全体より 1 本少ない。この EvaluateKind は全体が MinimumExamples 以上の
        // ときだけ走るので、折側の下限を 1 本緩めて全折を評価する（ちょうど下限の本数でも
        // 空評価にならないようにする）。
        ISegmentScorer? scorer = kind switch
        {
            TrainedModelKind.Logistic => LogisticModel.Train(
                matrices,
                labels,
                weights,
                LogisticModel.DefaultL2,
                LogisticModel.MinimumExamples - 1),
            TrainedModelKind.BoostedTrees => BoostedTrees.Train(
                matrices,
                labels,
                weights,
                BoostedTrees.DefaultLearningRate,
                BoostedTrees.MaximumTrees,
                BoostedTrees.MaximumDepth,
                BoostedTrees.MinimumExamples - 1),
            _ => null,
        };

        if (scorer is null) return null;

        var evaluationMatrix = SegmentMatrix.Create(
            evaluationFeatures,
            PositionPrior.ToLogOdds(localPrior.Scores(evaluationFeatures.Context.Grid, secondsPerTick, anchor)));
        return scorer.Score(evaluationMatrix);
    }

    /// <summary>録画ごとの入力行列を作る（層 A は学習済みの prior を使う）。</summary>
    private static List<SegmentMatrix> BuildMatrices(
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<RecordingFeatures> features,
        PositionAnchor anchor)
    {
        var matrices = new List<SegmentMatrix>(prepared.Count);
        var prior = TrainPrior(prepared, Enumerable.Range(0, prepared.Count).ToList(), anchor);
        foreach (var feature in features)
        {
            // 層 A の列は「対数オッズ」で渡す（SegmentMatrix の契約）。
            matrices.Add(SegmentMatrix.Create(
                feature,
                PositionPrior.ToLogOdds(prior.Scores(feature.Context.Grid, SecondsPerTick(feature), anchor))));
        }

        return matrices;
    }

    private static List<bool[]> BuildLabels(IReadOnlyList<PreparedRecording> prepared)
    {
        var labels = new List<bool[]>(prepared.Count);
        foreach (var item in prepared) labels.Add(KeepMask(item));
        return labels;
    }

    /// <summary>セグメントごとの重み。録画 1 本の合計 = 1 × 新しさ × クラス重み。</summary>
    private static List<double[]> BuildWeights(
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<int>? indices = null)
    {
        var targets = indices ?? Enumerable.Range(0, prepared.Count).ToList();

        // 新しい順の順位（0 が最新）。同時刻は元の並び順で決める（決定的）。
        var order = targets
            .OrderByDescending(index => prepared[index].Time)
            .ThenBy(index => index)
            .ToList();
        var rank = new Dictionary<int, int>(targets.Count);
        for (var position = 0; position < order.Count; position++) rank[order[position]] = position;

        var weighting = SegmentWeighting.Default;
        var localLabels = new List<bool[]>(targets.Count);
        foreach (var index in targets) localLabels.Add(KeepMask(prepared[index]));

        var result = new List<double[]>(targets.Count);
        for (var position = 0; position < targets.Count; position++)
        {
            var index = targets[position];
            var weights = weighting.Build(localLabels, position, targets.Count);
            var newness = weighting.NewnessWeight(rank[index], targets.Count);
            if (Math.Abs(newness - 1) > 1e-12)
            {
                for (var i = 0; i < weights.Length; i++) weights[i] *= newness;
            }

            result.Add(weights);
        }

        return result;
    }

    private static PositionPrior TrainPrior(
        IReadOnlyList<PreparedRecording> prepared,
        IReadOnlyList<int> indices,
        PositionAnchor anchor)
    {
        var examples = new List<LearningExample>(indices.Count);
        var signals = new List<BaseSignals>(indices.Count);
        foreach (var index in indices)
        {
            examples.Add(prepared[index].Example);
            signals.Add(prepared[index].Signals);
        }

        return PositionPrior.Train(examples, signals).WithPreferredAnchor(anchor);
    }

    private static List<int> TrainingIndices(int count, int fold)
    {
        var indices = new List<int>(count);
        for (var i = 0; i < count; i++)
        {
            if (i != fold) indices.Add(i);
        }

        return indices;
    }

    private static bool[] KeepMask(PreparedRecording recording) =>
        recording.Signals.Grid.BuildKeepMask(recording.Example.KeptRanges.Select(range => (range.StartPts, range.EndPts)));

    private static double SecondsPerTick(RecordingFeatures features)
    {
        var grid = features.Context.Grid;
        if (grid.Count == 0) return 0;
        var ticks = grid.EndPtsExclusive(grid.Count - 1) - grid.StartPts(0);
        return ticks > 0 ? features.Context.DurationSeconds / ticks : 0;
    }

    private static double[] ScaleToUnit(double[] values)
    {
        var result = new double[values.Length];
        for (var i = 0; i < values.Length; i++)
        {
            var value = values[i];
            if (double.IsNaN(value) || double.IsInfinity(value)) value = 0.5;
            result[i] = Math.Clamp(value, 0, 1);
        }

        return result;
    }

    private static bool IsBetter(EvaluationMetrics candidate, EvaluationMetrics current)
    {
        if (candidate.ClipRecall > current.ClipRecall + 1e-9) return true;
        return Math.Abs(candidate.ClipRecall - current.ClipRecall) <= 1e-9
            && candidate.F2 > current.F2 + 1e-9;
    }

    private static TrainedModel BuildModel(
        string modelId,
        DateTimeOffset createdAt,
        TrainedModelKind kind,
        ModelEvaluation evaluation,
        PositionPrior prior,
        PositionAnchor anchor,
        IReadOnlyList<PreparedRecording> prepared,
        LogisticModel? logistic,
        BoostedTrees? trees)
    {
        var common = new TrainedModel
        {
            ModelId = modelId,
            CreatedAt = createdAt,
            Kind = kind,
            FeatureSchemaVersion = FeatureBuilder.FeatureSetVersion,
            ColumnCount = FeatureBuilder.FeatureCount + 1,
            Anchor = anchor,
            ExampleCount = prepared.Count,
            SourceSha256 = prepared.Select(item => item.Example.SourceSha256).ToList(),
            Mean = Array.Empty<double>(),
            Scale = Array.Empty<double>(),
            Weights = Array.Empty<double>(),
            Decoder = evaluation.Decoder,
            Metrics = evaluation.Metrics,
            BaselineMetrics = EvaluationMetrics.Empty,
            Reasons = prior.Reasons(anchor),
        };

        return kind switch
        {
            TrainedModelKind.Logistic when logistic is not null => common with
            {
                Mean = logistic.Mean,
                Scale = logistic.Scale,
                Weights = logistic.Weights,
            },
            TrainedModelKind.BoostedTrees when trees is not null => common with
            {
                Mean = trees.Mean,
                Scale = trees.Scale,
                InitialLogit = trees.InitialLogit,
                LearningRate = trees.LearningRate,
                Nodes = trees.ToNodes(),
                TreeRoots = trees.Roots,
                TreeWeights = trees.Weights,
            },
            _ => common,
        };
    }
}