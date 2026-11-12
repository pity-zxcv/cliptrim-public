using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning.Models;

namespace ClipTrim.Core.Learning;

/// <summary>モデルの種類（保存形式の判別子）。</summary>
public enum TrainedModelKind
{
    /// <summary>層 A のみ（位置の癖）。学習例が少ないとき。</summary>
    PositionPrior = 0,

    /// <summary>層 A ＋ ロジスティック回帰（B-1）。</summary>
    Logistic = 1,

    /// <summary>層 A ＋ 勾配ブースティング木（B-2）。B-1 を CV で上回ったときだけ。</summary>
    BoostedTrees = 2,
}

/// <summary>木 1 本のうちのノード。葉は <see cref="Feature"/> が -1。</summary>
/// <param name="Feature">分割に使う列。葉なら -1。</param>
/// <param name="Threshold">しきい値（標準化後の値）。</param>
/// <param name="Left">しきい値以下の子。</param>
/// <param name="Right">しきい値より大きい子。</param>
/// <param name="Value">葉の出力。</param>
public sealed record TreeSplit(int Feature, double Threshold, int Left, int Right, double Value);

/// <summary>
/// 学習済みモデルの保存形式（docs/auto-cut-learning-plan.md §4.1 の <c>models/model-*.json</c>）。
/// </summary>
/// <remarks>
/// <para>
/// ファイル IO は持たない（Core は IO を持たない方針）。M1 の Store がこの型を
/// そのまま JSON へ書いて読む。<see cref="SchemaVersion"/> と <see cref="FeatureSchemaVersion"/> が
/// 合わないモデルは使わない（列の意味が違うため）。64bit 整数は JSON 文字列にする既存規約に従い、
/// <see cref="CreatedAt"/> だけは ISO 8601 文字列。
/// </para>
/// <para>
/// 保存する値は<b>標準化前の係数・しきい値</b>ではなく、<see cref="Mean"/> / <see cref="Scale"/> と
/// 組にした標準化後の値。推論は平均とスケールで割ってから評価する（<see cref="Score"/>）。
/// </para>
/// <para>
/// 復号パラメーター（<see cref="Decoder"/>）も一緒に保存する。しきい値は CV で選んだものなので、
/// モデルと別に管理すると噛み合わなくなる。
/// </para>
/// </remarks>
public sealed record TrainedModel
{
    /// <summary>この保存形式の版。</summary>
    public const int SchemaVersion = 1;

    /// <summary>モデル ID（<c>model-yyyyMMddHHmmss</c>）。</summary>
    public required string ModelId { get; init; }

    /// <summary>作成時刻。</summary>
    public required DateTimeOffset CreatedAt { get; init; }

    /// <summary>モデルの種類。</summary>
    public required TrainedModelKind Kind { get; init; }

    /// <summary>特徴量の版。合わないモデルは使わない。</summary>
    public required int FeatureSchemaVersion { get; init; }

    /// <summary>列数（特徴量 ＋ 層 A の対数オッズ）。</summary>
    public required int ColumnCount { get; init; }

    /// <summary>層 A の基準（末尾／先頭）。</summary>
    public required PositionAnchor Anchor { get; init; }

    /// <summary>学習に使った録画の数。</summary>
    public required int ExampleCount { get; init; }

    /// <summary>学習に使った録画の SHA-256（同一 SHA を評価側と分けないための記録）。</summary>
    public required IReadOnlyList<string> SourceSha256 { get; init; }

    /// <summary>標準化の平均。</summary>
    public required IReadOnlyList<double> Mean { get; init; }

    /// <summary>標準化のスケール。</summary>
    public required IReadOnlyList<double> Scale { get; init; }

    /// <summary>係数（末尾が切片）。層 A のみなら空。</summary>
    public required IReadOnlyList<double> Weights { get; init; }

    /// <summary>ブースティングの初期値（ロジット）。層 A・ロジスティックなら 0。</summary>
    public double InitialLogit { get; init; }

    /// <summary>学習率。層 A・ロジスティックなら 0。</summary>
    public double LearningRate { get; init; }

    /// <summary>木のノード（全木を平坦に並べる）。<see cref="TreeRoots"/> で根を指す。</summary>
    public IReadOnlyList<TreeSplit> Nodes { get; init; } = Array.Empty<TreeSplit>();

    /// <summary>木ごとの根のノード番号。</summary>
    public IReadOnlyList<int> TreeRoots { get; init; } = Array.Empty<int>();

    /// <summary>木ごとの重み（学習率 × 木）。</summary>
    public IReadOnlyList<double> TreeWeights { get; init; } = Array.Empty<double>();

    /// <summary>復号パラメーター（CV で選んだ値）。</summary>
    public required DecoderParameters Decoder { get; init; }

    /// <summary>学習時の交差検証の成績。</summary>
    public required EvaluationMetrics Metrics { get; init; }

    /// <summary>素朴な基準（層 A のみ／末尾オフセットの複写）の成績。層 B はこれを上回るときだけ採用する。</summary>
    public required EvaluationMetrics BaselineMetrics { get; init; }

    /// <summary>学習時の層 A の説明（「いつもの位置: …」）。</summary>
    public IReadOnlyList<string> Reasons { get; init; } = Array.Empty<string>();

    /// <summary>説明用の名前。</summary>
    public string KindName => Kind switch
    {
        TrainedModelKind.PositionPrior => "層A（位置の癖）",
        TrainedModelKind.Logistic => "層B-1（ロジスティック回帰）",
        TrainedModelKind.BoostedTrees => "層B-2（勾配ブースティング木）",
        _ => "不明",
    };

    /// <summary>層 B を使っているか（層 A だけでないか）。</summary>
    public bool UsesSupervisedModel => Kind != TrainedModelKind.PositionPrior;

    /// <summary>このモデルでセグメントごとの「残す」確率を出す。</summary>
    /// <param name="features">特徴量。</param>
    /// <param name="prior">層 A。モデルと同じ <see cref="Anchor"/> を使う。</param>
    /// <param name="secondsPerTick">映像 time_base の 1 tick の秒。</param>
    public double[] Score(RecordingFeatures features, PositionPrior prior, double secondsPerTick)
    {
        ArgumentNullException.ThrowIfNull(features);
        ArgumentNullException.ThrowIfNull(prior);

        var logOdds = prior.Scores(features.Context.Grid, secondsPerTick, Anchor);
        if (prior.IsInsufficient)
        {
            // 学習不足なら層 A だけ（それも無ければ一様）。
            return prior.Scores(features.Context.Grid, secondsPerTick, Anchor);
        }

        if (!UsesSupervisedModel) return prior.Scores(features.Context.Grid, secondsPerTick, Anchor);

        var scorer = ToScorer();
        if (scorer is null) return logOdds;
        return scorer.Score(SegmentMatrix.Create(features, logOdds));
    }

    /// <summary>保存された値から推論器を組み立てる。使えない（版が違う）なら null。</summary>
    public ISegmentScorer? ToScorer()
    {
        if (FeatureSchemaVersion != FeatureBuilder.FeatureSetVersion) return null;

        return Kind switch
        {
            TrainedModelKind.Logistic => new LogisticModel(FeatureSchemaVersion, ColumnCount, Mean, Scale, Weights, 0),
            TrainedModelKind.BoostedTrees => BoostedTreesFromParts(),
            _ => null,
        };
    }

    /// <summary>保存形式の妥当性を検査する。壊れたモデルは使わずに捨てる（学習は fail-open）。</summary>
    public bool IsValid()
    {
        if (string.IsNullOrWhiteSpace(ModelId)) return false;
        if (FeatureSchemaVersion != FeatureBuilder.FeatureSetVersion) return false;
        if (ColumnCount != FeatureBuilder.FeatureCount + 1) return false;
        if (Decoder is null) return false;

        switch (Kind)
        {
            case TrainedModelKind.PositionPrior:
                return true;
            case TrainedModelKind.Logistic:
                return Weights.Count == ColumnCount + 1
                    && Mean.Count >= ColumnCount
                    && Scale.Count >= ColumnCount;
            case TrainedModelKind.BoostedTrees:
                if (Mean.Count < ColumnCount || Scale.Count < ColumnCount) return false;
                if (TreeRoots.Count == 0 || TreeWeights.Count != TreeRoots.Count) return false;
                foreach (var root in TreeRoots)
                {
                    if (root < 0 || root >= Nodes.Count) return false;
                }

                foreach (var node in Nodes)
                {
                    if (node.Feature < 0) continue;
                    if (node.Feature >= ColumnCount) return false;
                    if (node.Left < 0 || node.Left >= Nodes.Count) return false;
                    if (node.Right < 0 || node.Right >= Nodes.Count) return false;
                }

                return true;
            default:
                return false;
        }
    }

    private ISegmentScorer? BoostedTreesFromParts() =>
        Models.BoostedTrees.FromParts(FeatureSchemaVersion, ColumnCount, InitialLogit, LearningRate, Mean, Scale, Nodes, TreeRoots, TreeWeights);
}
