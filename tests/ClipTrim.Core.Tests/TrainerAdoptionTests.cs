using ClipTrim.Core.Learning;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 採用判定（チャンピオン/チャレンジャー。docs/auto-cut-learning-plan.md §5.5）。
/// </summary>
/// <remarks>
/// 保存のたびに全データで学習し直すので、<b>新モデルが現行より 0.02 以上悪ければ据え置き、
/// それ以外は採用</b>という差の付け方を試験で固定する。ここが曖昧だと、学習のたびに
/// 成績が少しずつ劣化していく（採用と据え置きの境目が動く）。
/// </remarks>
public sealed class TrainerAdoptionTests
{
    private static readonly DateTimeOffset Now = new(2026, 11, 13, 9, 0, 0, TimeSpan.FromHours(9));

    private static (Trainer.TrainingInput Input, TrainerOptions Options) Data()
    {
        // 少なめ・短めに作る（採用判定の試験であって、学習の質の試験ではない）。
        var samples = SyntheticRecording.Create(8, seed: 4242, secondsPerRecording: 20.0);
        var examples = samples.Select(sample => sample.Example).ToList();
        var signals = samples.Select(sample => sample.Signals).ToList();
        return (Trainer.TrainingInput.From(examples, signals), new TrainerOptions(MaximumTrees: 30, EnableBoostedTrees: false));
    }

    [Theory]
    [InlineData(0.80, 0.80, false)]      // 同じ成績 → 採用
    [InlineData(0.80, 0.79, false)]      // 0.01 低いだけ → 採用
    [InlineData(0.80, 0.781, false)]     // 0.019 低いだけ → 採用
    [InlineData(0.80, 0.779, true)]      // 0.021 低い → 据え置き
    [InlineData(0.80, 0.70, true)]       // 0.10 低い → 据え置き
    public void 現行より0_02以上悪ければ据え置き(double championRecall, double challengerRecall, bool expectedWorse)
    {
        var champion = EvaluationMetrics.Empty with { ClipRecall = championRecall };
        var challenger = EvaluationMetrics.Empty with { ClipRecall = challengerRecall };

        Assert.Equal(expectedWorse, Trainer.IsWorse(challenger, champion));
    }

    [Fact]
    public void 据え置きの余裕は0_02()
    {
        // 計画書 §5.5 の値（0.02）。ここを変えると「少し悪くなっただけ」で現行を捨て始める。
        Assert.Equal(0.02, Trainer.RejectionMargin, 6);
    }

    [Fact]
    public void 現行モデルが良すぎるとチャレンジャーは採用されない()
    {
        var (input, options) = Data();

        var first = Trainer.Train(input, currentModel: null, now: Now, options);
        Assert.NotNull(first);
        Assert.True(first!.Accepted, "現行モデルが無いので最初のモデルは採用する");

        // 現行がチャレンジャーより 0.5 も良ければ据え置き。合成データでは層 B-1 が再現率 1.0 に
        // 届くので「0.99」のような実測っぽい値では差が付かない。比較は保存された数値同士でしか
        // ないので、チャレンジャーの成績を必ず上回る値を置く。
        var strongChampion = first.Model with
        {
            Metrics = first.Model.Metrics with { ClipRecall = first.Model.Metrics.ClipRecall + 0.5 },
        };
        var rejected = Trainer.Train(input, strongChampion, Now, options);

        Assert.NotNull(rejected);
        Assert.False(rejected!.Accepted);
        Assert.Contains("据え置き", rejected.Reason, StringComparison.Ordinal);
        // モデル自体は作れている（捨てているのは採用だけ）。
        Assert.True(rejected.Model.IsValid());
    }

    [Fact]
    public void 現行モデルが悪ければチャレンジャーを採用する()
    {
        var (input, options) = Data();

        var first = Trainer.Train(input, currentModel: null, now: Now, options);
        Assert.NotNull(first);

        // 現行が 0.0（学習できていない）なら、同じ分割のチャレンジャーを使う。
        var weakChampion = first!.Model with { Metrics = first.Model.Metrics with { ClipRecall = 0.0 } };
        var accepted = Trainer.Train(input, weakChampion, Now, options);

        Assert.NotNull(accepted);
        Assert.True(accepted!.Accepted);
        Assert.DoesNotContain("据え置き", accepted.Reason, StringComparison.Ordinal);
    }

    [Fact]
    public void 同じデータなら同じモデルになる()
    {
        var (input, options) = Data();

        var left = Trainer.Train(input, currentModel: null, now: Now, options);
        var right = Trainer.Train(input, currentModel: null, now: Now, options);

        Assert.NotNull(left);
        Assert.NotNull(right);
        Assert.Equal(left!.Model.ModelId, right!.Model.ModelId);
        Assert.Equal(left.Model.Metrics.ClipRecall, right.Model.Metrics.ClipRecall, 9);
        Assert.Equal(left.Model.Weights, right.Model.Weights);
        Assert.Equal(left.Model.Decoder, right.Model.Decoder);
    }
}
