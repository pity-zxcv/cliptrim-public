using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 復号の後処理で「実クリップを丸ごと捨てない」ことを固定する
/// （docs/auto-cut-learning-plan.md §5.4・§5.7・§8）。
/// </summary>
/// <remarks>
/// <para>
/// 実測で見つかった不具合の回帰。最短長にクリップ長の 5 パーセンタイルをそのまま使うと、
/// 予測した範囲がわずかに短いだけで丸ごと捨てられる。すべての正解が同じ長さの録画群では
/// 5 パーセンタイル = 中央値 になるため、フィルターが「クリップ 1 本ぶんの長さ」を要求し、
/// 合成データの再現率が 0.915 → 0.366 まで落ちた。
/// </para>
/// <para>
/// 最短長の目的は「1〜2 セグメントのノイズを落とす」ことなので、中央値に対する上限
/// （<see cref="ClipShapeStatistics.NoiseGuardMedianFraction"/>）を設けてある。
/// </para>
/// </remarks>
public sealed class DecoderMinimumLengthTests
{
    [Fact]
    public void 最短長はクリップ長の中央値を超えない()
    {
        // すべてのクリップが同じ長さ（12 秒）。5 パーセンタイルも中央値も 12 秒になる。
        var shape = new ClipShapeStatistics(
            ClipLengthsSeconds: new[] { 12.0, 12.0, 12.0, 12.0, 12.0 },
            ClipCountsPerRecording: new[] { 3, 3, 3, 3, 3 });

        Assert.Equal(12.0, shape.MinimumClipLengthSeconds, precision: 6);
        Assert.Equal(12.0, shape.MedianClipLengthSeconds, precision: 6);

        // ノイズ除けの最短長は中央値の 25% まで。ここでは 3 秒。
        Assert.Equal(12.0 * ClipShapeStatistics.NoiseGuardMedianFraction, shape.MinimumLengthNoiseGuardSeconds, precision: 6);
        Assert.True(shape.MinimumLengthNoiseGuardSeconds < shape.MedianClipLengthSeconds);
    }

    [Fact]
    public void 長さのばらつきがあるときは小さい方の分位を使う()
    {
        // 5 パーセンタイル（約 5 秒）が中央値の 25%（10 秒）より小さいので、そちらを採る。
        var shape = new ClipShapeStatistics(
            ClipLengthsSeconds: new[] { 4.0, 5.0, 20.0, 40.0, 40.0 },
            ClipCountsPerRecording: new[] { 2, 2, 2, 2, 2 });

        Assert.True(shape.MinimumLengthNoiseGuardSeconds <= shape.MinimumClipLengthSeconds + 1e-9);
        Assert.True(shape.MinimumLengthNoiseGuardSeconds < shape.MedianClipLengthSeconds);
    }

    [Fact]
    public void 復号の既定の格子は実クリップを捨てない最短長を使う()
    {
        var shape = new ClipShapeStatistics(
            ClipLengthsSeconds: new[] { 12.0, 12.0, 12.0 },
            ClipCountsPerRecording: new[] { 3, 3, 3 });

        var grid = Trainer.DefaultDecoderGrid(shape);

        Assert.NotEmpty(grid);
        foreach (var parameters in grid)
        {
            // 12 秒のクリップを 1 本ぶん要求してはいけない。
            Assert.True(
                parameters.MinimumLengthSeconds < shape.MedianClipLengthSeconds,
                "最短長がクリップ長の中央値以上になっている: " + parameters.MinimumLengthSeconds);

            // 隙間の結合幅も同じ理由で中央値を超えない。
            Assert.True(parameters.MergeGapSeconds < shape.MedianClipLengthSeconds);
        }
    }

    [Fact]
    public void 記録が無いときは最短長も結合幅もゼロ()
    {
        var shape = ClipShapeStatistics.Empty;

        Assert.Equal(0, shape.MinimumLengthNoiseGuardSeconds);

        foreach (var parameters in Trainer.DefaultDecoderGrid(shape))
        {
            Assert.Equal(0, parameters.MinimumLengthSeconds);
            Assert.Equal(0, parameters.MergeGapSeconds);
        }
    }

    [Fact]
    public void 合成データで計画書の再現率の目標を満たす()
    {
        // docs/auto-cut-learning-plan.md §8「合成データで CV クリップ再現率 0.9 以上」。
        // 合成データの信号とラベルの窓は同じ（8 秒前〜4 秒後）にそろえてある。
        var samples = SyntheticRecording.Create(30, seed: 777, secondsPerRecording: 120.0);
        var result = Trainer.Train(Trainer.TrainingInput.From(
            samples.Select(sample => sample.Example).ToList(),
            samples.Select(sample => sample.Signals).ToList()));

        Assert.NotNull(result);
        var metrics = result!.Model.Metrics;

        Assert.True(
            metrics.ClipRecall >= 0.9,
            "CV クリップ再現率が 0.9 未満: " + metrics.ClipRecall);
        Assert.True(
            metrics.BoundaryErrorMedianSegments <= 1.0,
            "境界誤差の中央値が 1 セグメントを超えている: " + metrics.BoundaryErrorMedianSegments);

        // 層 A だけ（素朴な基準）では当たらないので、層 B が効いていることの確認になる。
        Assert.True(metrics.ClipRecall > result.Baselines.ClipRecall);
    }
}
