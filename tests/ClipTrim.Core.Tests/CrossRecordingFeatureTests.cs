using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 録画ごとの信号の水準が違っても特徴量が壊れないことの回帰試験
/// （docs/implementation-notes.md §0r）。
/// </summary>
/// <remarks>
/// <para>
/// 合成データで学習した層 B-1（ロジスティック回帰）を実素材に当てると提案が
/// <b>0 件</b>になった。原因は、キーフレーム比・最大フレーム比・無音率・帯域比・
/// 音声レートが生の値のまま特徴量に入り、文脈の窓にも生信号が流れていたこと。
/// 計画書 §5.1 は「信号系の特徴は録画内で正規化する」としているが、これらの列は
/// 漏れていた。実素材ではモデル側の標準化 z が 274 に達して確率が全域 0 に潰れた。
/// </para>
/// <para>
/// ここでは (1) 水準が違う同じ形の録画で特徴量が一致すること、
/// (2) 合成で学習したモデルが実素材のような水準の録画にも提案を出すこと、
/// (3) 復号の w_keep が「捨てる側」のコストに掛かること、を固定する。
/// </para>
/// </remarks>
public sealed class CrossRecordingFeatureTests
{
    [Fact]
    public void 信号の水準だけ違う録画は同じ特徴量になる()
    {
        // 形は同じで水準だけ違う 2 本（コーデック設定・音量・画質が違う録画を模す）。
        // 信号系はすべて録画内で正規化されるので、特徴量は一致しなければならない。
        var a = ShapedRecording(level: 1.0);
        var b = ShapedRecording(level: 2.0);

        var featuresA = FeatureBuilder.Build(a);
        var featuresB = FeatureBuilder.Build(b);

        Assert.Equal(featuresA.SegmentCount, featuresB.SegmentCount);
        for (var segment = 0; segment < featuresA.SegmentCount; segment++)
        {
            var rowA = featuresA[segment];
            var rowB = featuresB[segment];
            for (var column = 0; column < FeatureBuilder.FeatureCount; column++)
            {
                Assert.True(
                    Math.Abs(rowA[column] - rowB[column]) < 1e-3,
                    $"seg{segment} {FeatureBuilder.FeatureNames[column]}: {rowA[column]} vs {rowB[column]}");
            }
        }
    }

    [Fact]
    public void 合成で学習したモデルは実素材のような水準の録画でも提案を出す()
    {
        // 0r の再現条件: 合成データで学習した層 B-1 を実素材に当てると確率が全域 0 になり
        // 提案が 0 件だった。修正後は、録画内で相対的に目立つ見せ場があれば提案が出る。
        var samples = SyntheticRecording.Create(30, seed: 777, secondsPerRecording: 120.0);
        var result = Trainer.Train(
            Trainer.TrainingInput.From(
                samples.Select(sample => sample.Example).ToList(),
                samples.Select(sample => sample.Signals).ToList()),
            options: new TrainerOptions(EnableBoostedTrees: false));
        Assert.NotNull(result);
        Assert.Equal(TrainedModelKind.Logistic, result!.Model.Kind);

        var real = RealShapedRecording();
        var features = FeatureBuilder.Build(real);
        var secondsPerTick = (double)real.Header.VideoTimeBaseNumerator / real.Header.VideoTimeBaseDenominator;

        var prior = PositionPrior
            .Train(
                samples.Select(sample => sample.Example).ToList(),
                samples.Select(sample => sample.Signals).ToList())
            .WithPreferredAnchor(result.Model.Anchor);
        var probabilities = result.Model.Score(features, prior, secondsPerTick);
        var ranges = RangeDecoder.DecodeRanges(features, probabilities, result.Model.Decoder);

        Assert.True(
            probabilities.Max() >= result.Model.Decoder.KeepThreshold,
            $"実素材のような録画で最大確率がしきい値未満: max={probabilities.Max():F4}");
        Assert.True(ranges.Count > 0, "実素材のような録画で提案が 0 件");
    }

    [Fact]
    public void w_keepは捨てる側のコストを上げて取りこぼしを減らす()
    {
        // 「残すべきものを捨てる側のコストに w_keep を掛ける」（計画書 §5.4）。
        // 逆（残す側に掛ける）だと、迷う区間をより強く捨てる＝取りこぼしが増える。
        // p = 0.45（捨て気味だが保留したい領域）が一様に続くとき、w_keep = 2 なら残るはず。
        var signals = FlatRecording(segmentCount: 40);
        var features = FeatureBuilder.Build(signals);
        var probabilities = Enumerable.Repeat(0.45, features.SegmentCount).ToArray();

        var parameters = new DecoderParameters(
            OnPenalty: 0.5,
            OffPenalty: 0.5,
            KeepWeight: 2.0,
            KeepThreshold: 0.35,
            MinimumLengthSeconds: 0,
            MaximumClipCount: 10,
            MergeGapSeconds: 0);

        var mask = RangeDecoder.Decode(features, probabilities, parameters);

        Assert.True(
            mask.Count(kept => kept) > mask.Length / 2,
            "w_keep = 2 が『残す』側に掛かっているとこの確率では捨てられてしまう");
    }

    /// <summary>
    /// 「形は同じ・水準だけ違う」録画を作る。level = 1 が基準、2 でコーデック設定
    /// （バイト数・キーフレーム比・最大フレーム比・無音率・帯域比・音声レート・音量）の
    /// 水準が全部違う素材になる。
    /// </summary>
    private static BaseSignals ShapedRecording(double level)
    {
        const int segmentCount = 24;
        var grid = Grid(segmentCount);

        var totalBytes = new long[segmentCount];
        var keyBytes = new long[segmentCount];
        var maxFrame = new int[segmentCount];
        var frames = new int[segmentCount];
        var packets = new long[segmentCount];
        var silentFrames = new int[segmentCount];
        var bandLow = new double[segmentCount];
        var bandHigh = new double[segmentCount];

        for (var i = 0; i < segmentCount; i++)
        {
            // 録画内で変化する「形」。level で水準だけずらす（形は変えない）。
            var shape = 1.0 + (i % 3) * 0.4 + (i % 7) * 0.05;
            var keyShare = 0.02 + (i % 5) * 0.02 + (level - 1.0) * 0.28;
            var maxShare = 0.10 + (i % 4) * 0.06 + (level - 1.0) * 0.15;

            totalBytes[i] = (long)(20_000_000 * shape * level);
            keyBytes[i] = (long)(totalBytes[i] * keyShare);
            maxFrame[i] = (int)(totalBytes[i] * maxShare / 250);
            frames[i] = 250;
            packets[i] = (long)(900 * (1 + (i % 2) * 0.7) * level * 40);
            silentFrames[i] = (i % 3) * 5 + (int)((level - 1.0) * 5); // 無音率 +0.25 の形保存シフト
            bandLow[i] = 0.25 + (i % 3) * 0.1 + (level - 1.0) * 0.15;
            bandHigh[i] = 0.20 + (i % 2) * 0.05;
        }

        // 音量も +15 dB だけずらす（無音・非無音どちらも動かして「形」を保つ）。
        var audio = Audio(
            segmentCount,
            packets,
            silentFrames,
            bandLow,
            bandHigh,
            loudDb: -35 + (level - 1.0) * 15,
            silentDb: -80 + (level - 1.0) * 15,
            framesPerSegment: 20);
        var video = new BaseSignalVideo(segmentCount, totalBytes, keyBytes, maxFrame, frames);
        return new BaseSignals(grid, Header(grid), video, new[] { audio });
    }

    /// <summary>
    /// 実素材のような信号（合成とは別の水準・分布）で、録画内に局所的な音声の山が
    /// 2 箇所ある録画。OBS の実測値（RMS 中央 -52 dB・無音率 5 割・VBR 音声・
    /// 裾の重い最大フレーム比）を模す。
    /// </summary>
    private static BaseSignals RealShapedRecording()
    {
        const int segmentCount = 69;
        var grid = Grid(segmentCount);

        var totalBytes = new long[segmentCount];
        var keyBytes = new long[segmentCount];
        var maxFrame = new int[segmentCount];
        var frames = new int[segmentCount];
        var packets = new long[segmentCount];
        var silentFrames = new int[segmentCount];
        var bandLow = new double[segmentCount];
        var bandHigh = new double[segmentCount];
        var rmsDb = new double[segmentCount];

        var events = new[] { 12, 38 };
        for (var i = 0; i < segmentCount; i++)
        {
            // 実素材: VBR なのでばらつきが大きい。見せ場でわずかに上がる。
            var boost = events.Any(e => Math.Abs(i - e) <= 7) ? 1.6 : 1.0;
            totalBytes[i] = (long)(600000 * (1 + (i % 5) * 0.35) * boost);
            keyBytes[i] = (long)(totalBytes[i] * ((i % 2 == 0) ? 0.42 : 0.03));
            // 最大フレーム比は裾が重い（ほとんど 1 倍台、たまに数十倍）。
            maxFrame[i] = (i % 17 == 0)
                ? (int)(totalBytes[i] * 0.9 / 250)
                : (int)(totalBytes[i] * (0.01 + (i % 3) * 0.005) / 250);
            frames[i] = 250;
            packets[i] = (long)(1500 * (1 + (i % 4) * 0.9) * boost);
            silentFrames[i] = boost > 1.0 ? 4 : 12;
            bandLow[i] = boost > 1.0 ? 0.45 : 0.62 + (i % 2) * 0.04;
            bandHigh[i] = boost > 1.0 ? 0.25 : 0.08;
            rmsDb[i] = boost > 1.0 ? -30 : -42 + (i % 4) * 2;
        }

        var audio = Audio(
            segmentCount,
            packets,
            silentFrames,
            bandLow,
            bandHigh,
            loudDb: null,
            silentDb: -75,
            framesPerSegment: 20,
            loudDbPerSegment: rmsDb);
        var video = new BaseSignalVideo(segmentCount, totalBytes, keyBytes, maxFrame, frames);
        return new BaseSignals(grid, Header(grid), video, new[] { audio });
    }

    /// <summary>全部同じ信号の録画（復号の単体試験用）。</summary>
    private static BaseSignals FlatRecording(int segmentCount)
    {
        var grid = Grid(segmentCount);
        var totalBytes = Enumerable.Repeat(10000L, segmentCount).ToArray();
        var keyBytes = Enumerable.Repeat(500L, segmentCount).ToArray();
        var maxFrame = Enumerable.Repeat(200, segmentCount).ToArray();
        var frames = Enumerable.Repeat(250, segmentCount).ToArray();
        var packets = Enumerable.Repeat(2000L, segmentCount).ToArray();
        var audio = Audio(
            segmentCount,
            packets,
            Enumerable.Repeat(0, segmentCount).ToArray(),
            Enumerable.Repeat(0.4, segmentCount).ToArray(),
            Enumerable.Repeat(0.1, segmentCount).ToArray(),
            loudDb: -35,
            silentDb: -80,
            framesPerSegment: 20);
        var video = new BaseSignalVideo(segmentCount, totalBytes, keyBytes, maxFrame, frames);
        return new BaseSignals(grid, Header(grid), video, new[] { audio });
    }

    private const int Ticks = SyntheticRecording.TicksPerSecond;

    private static SegmentGrid Grid(int segmentCount)
    {
        var interval = SyntheticRecording.BoundaryInterval;
        var boundaries = new List<long>(segmentCount);
        for (var i = 0; i < segmentCount; i++) boundaries.Add(i * interval);
        return new SegmentGrid(boundaries, 0, segmentCount * interval);
    }

    private static BaseSignalHeader Header(SegmentGrid grid) => new(
        VideoTimeBaseNumerator: 1,
        VideoTimeBaseDenominator: Ticks,
        VideoEndPts: grid.EndPtsExclusive(grid.Count - 1),
        FileName: "Replay 2026-11-04 17-54-47.mp4",
        Directory: @"D:\obs",
        Width: 2560,
        Height: 1440,
        FrameRateNumerator: 240,
        FrameRateDenominator: 1,
        CapturedAt: new DateTimeOffset(2026, 11, 4, 17, 54, 47, TimeSpan.FromHours(9)));

    /// <summary>
    /// セグメントごとの指定値（無音フレーム数・帯域比・音量）から音声フレームを作る。
    /// 無音率ではなく無音フレーム数で指定するのは、セグメントあたりのフレーム数に
    /// 依らず「無音率の水準差」が一定になるようにするため。
    /// </summary>
    /// <param name="framesPerSegment">1 セグメントのフレーム数。800 tick で 20 なら境界と一致する。</param>
    private static BaseSignalAudio Audio(
        int segmentCount,
        long[] packets,
        int[] silentFrames,
        double[] bandLow,
        double[] bandHigh,
        double? loudDb,
        double silentDb,
        int framesPerSegment,
        double[]? loudDbPerSegment = null)
    {
        var frameLength = SyntheticRecording.BoundaryInterval / framesPerSegment;
        var frameCount = framesPerSegment * segmentCount;

        var starts = new long[frameCount];
        var rms = new float[frameCount];
        var peak = new float[frameCount];
        var zcr = new float[frameCount];
        var bands = new float[frameCount * BaseSignalAudio.BandCount];
        var flux = new float[frameCount];

        for (var frame = 0; frame < frameCount; frame++)
        {
            var segment = frame / framesPerSegment;
            var indexInSegment = frame % framesPerSegment;
            starts[frame] = frame * frameLength;

            var silent = indexInSegment < silentFrames[segment];
            var levelDb = silent
                ? silentDb
                : loudDbPerSegment is not null
                    ? Math.Max(loudDbPerSegment[segment], -45.0)
                    : loudDb ?? -35.0;

            rms[frame] = (float)levelDb;
            peak[frame] = (float)Math.Clamp((levelDb + 50) / 50, 0.02, 1.0);
            zcr[frame] = 0.1f;
            flux[frame] = 0.05f;

            // 帯域比: 低域（0-1）・高域（4-5）のシェアを dB で再現する。
            var lowShare = Math.Clamp(bandLow[segment], 0.05, 0.9);
            var highShare = Math.Clamp(bandHigh[segment], 0.02, 0.9);
            var midShare = Math.Max(1.0 - lowShare - highShare, 0.05);
            var baseLevel = levelDb - 3;
            for (var band = 0; band < BaseSignalAudio.BandCount; band++)
            {
                var share = band < 2 ? lowShare / 2 : band >= 4 ? highShare / 2 : midShare / 2;
                bands[(frame * BaseSignalAudio.BandCount) + band] =
                    (float)(baseLevel + 10 * Math.Log10(Math.Max(share, 1e-6)));
            }
        }

        return new BaseSignalAudio(
            segmentCount,
            packets,
            starts,
            frameLength,
            rms,
            peak,
            zcr,
            bands,
            flux);
    }
}
