namespace ClipTrim.Core.Learning.Models;

/// <summary>
/// セグメントごとの「残す」確率を出すもの（docs/auto-cut-learning-plan.md §5.3）。
/// </summary>
/// <remarks>
/// <para>
/// 層 A・B-1・B-2 を同じ形で扱えるようにする。外部ライブラリーを入れずに差し替えられるよう、
/// 学習器はこの抽象だけに依存する（計画書 §5.3 の <c>ISegmentScorer</c>）。
/// </para>
/// <para>
/// 学習済みモデルは <see cref="FeatureSchemaVersion"/> と <see cref="ColumnCount"/> を持ち、
/// 特徴量の定義が変わったら使わない（列の意味が違うモデルは当てにならない）。
/// </para>
/// </remarks>
public interface ISegmentScorer
{
    /// <summary>このモデルが期待する特徴量の版。</summary>
    int FeatureSchemaVersion { get; }

    /// <summary>このモデルが期待する 1 行の列数（特徴量 ＋ 層 A の対数オッズ）。</summary>
    int ColumnCount { get; }

    /// <summary>説明用の名前（「層A」「ロジスティック回帰」など）。</summary>
    string Name { get; }

    /// <summary>セグメントごとの「残す」確率（0〜1）を返す。</summary>
    double[] Score(SegmentMatrix matrix);
}
