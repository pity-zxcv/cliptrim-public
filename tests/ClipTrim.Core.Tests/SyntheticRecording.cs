using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 学習のテスト用に合成の録画（基礎信号＋学習例）を作る（docs/auto-cut-learning-plan.md §8「合成データ」）。
/// </summary>
/// <remarks>
/// <para>
/// 「音の急増＋ビットレート上昇」を埋め、その 8 秒前〜4 秒後（安全境界へ吸着）を正解にする。
/// 学習すべき規則がはっきりしているので、再現率が出なければ実装が壊れていると分かる。
/// </para>
/// <para>
/// 実素材と同じ形（映像 time_base 1/15360、安全境界間隔 16000 tick = 1.0417 秒）を使う。
/// 乱数は固定 seed で、同じ引数なら同じ録画になる（決定性）。
/// </para>
/// <para>
/// <b>陰性対照</b>（<paramref name="randomLabels"/> = true）は、正解をランダムに振る。
/// 信号とラベルの対応が無いので、学習しても一般化しない。ここでレベル 1 に昇格したら
/// 漏洩（推論時に存在しない特徴）か過学習がある。
/// </para>
/// </remarks>
internal static class SyntheticRecording
{
    /// <summary>映像 time_base（1/15360）。</summary>
    public const int TicksPerSecond = 15360;

    /// <summary>安全境界の間隔（tick）。実素材と同じ約 1.0417 秒。</summary>
    public const long BoundaryInterval = 16000;

    /// <summary>映像フレームの duration（tick）。</summary>
    public const long FrameDuration = 64;

    /// <summary>音声フレームの長さ（tick、映像基準）。50 ms。</summary>
    public const long AudioFrameLengthPts = 768;

    /// <summary>1 本の合成録画。</summary>
    /// <param name="Example">学習例（正解ラベル付き）。</param>
    /// <param name="Signals">基礎信号。</param>
    public sealed record Sample(LearningExample Example, BaseSignals Signals);

    /// <summary>
    /// 合成の録画を <paramref name="count"/> 本作る。
    /// </summary>
    /// <param name="count">本数。</param>
    /// <param name="seed">乱数の種（固定）。</param>
    /// <param name="secondsPerRecording">1 本の長さ（秒）。テストでは短めにして速度を確保する。</param>
    /// <param name="randomLabels">陰性対照。正解をランダムに振る。</param>
    public static IReadOnlyList<Sample> Create(int count, int seed = 12345, double secondsPerRecording = 179.0, bool randomLabels = false)
    {
        var samples = new List<Sample>(count);
        for (var index = 0; index < count; index++)
        {
            samples.Add(CreateOne(index, seed + index, secondsPerRecording, randomLabels));
        }

        return samples;
    }

    private static Sample CreateOne(int index, int seed, double secondsPerRecording, bool randomLabels)
    {
        var random = new Random(seed);
        var totalSeconds = Math.Max(secondsPerRecording, 40.0);
        var videoEndPts = (long)(totalSeconds * TicksPerSecond);

        // 安全境界: 0 から BoundaryInterval 刻み（映像終端の手前まで）。
        var boundaries = new List<long>();
        for (var pts = 0L; pts < videoEndPts; pts += BoundaryInterval) boundaries.Add(pts);

        var grid = new SegmentGrid(boundaries, 0, videoEndPts);
        var segmentCount = grid.Count;
        var segmentSeconds = (double)BoundaryInterval / TicksPerSecond;

        // ---- 見せ場（音の急増＋ビットレート上昇）----
        // 盛り上がりは「8 秒前〜4 秒後」で、それをそのまま正解の範囲にする。
        //
        // **信号の窓も正解の範囲とそろえる**（8 秒前〜4 秒後。EventLeadSeconds / EventLagSeconds）。
        // 以前は信号の窓を ±5.5 秒にしていたため、正解の最初の 2.5 秒には信号が
        // まったく無く、そこは原理的に当てられなかった。境界誤差の中央値が
        // ちょうど 2 セグメントだったのはそれが原因（実測で確認）。
        // 信号と正解が食い違ったまま「学習の質」を測っても、実装のせいか
        // 合成データのせいか分からなくなる。
        var eventCount = Math.Max(1, segmentCount / 25);
        var events = new List<int>(eventCount);
        for (var i = 0; i < eventCount; i++)
        {
            // 端に寄りすぎないように内側へ置く（最初と最後の見せ場は必ず内側）。
            var min = 10;
            var max = Math.Max(min + 1, segmentCount - 12);
            events.Add(min + random.Next(max - min));
        }

        events.Sort();

        // 正解のセグメント範囲（8 秒前 〜 4 秒後。信号と同じ窓）。
        var keepRanges = new List<LearningRange>(eventCount);
        foreach (var center in events)
        {
            var fromSeconds = (center * segmentSeconds) - 8.0;
            var toSeconds = (center * segmentSeconds) + 4.0;
            var startPts = SnapFloor(grid, fromSeconds);
            var endPts = SnapCeiling(grid, toSeconds);
            if (endPts > startPts) keepRanges.Add(new LearningRange(startPts, endPts));
        }

        var merged = LearningExample.Merge(keepRanges, new LearningRange(0, 0));

        if (randomLabels)
        {
            // ---- 陰性対照: 正解をランダムに振る（信号とは無関係）----
            merged = RandomRanges(random, grid, eventCount);
        }

        // ---- 映像パケット統計 ----
        var totalBytes = new long[segmentCount];
        var keyFrameBytes = new long[segmentCount];
        var maxFrameBytes = new int[segmentCount];
        var frameCount = new int[segmentCount];
        var baseFrameBytes = 9000;

        for (var segment = 0; segment < segmentCount; segment++)
        {
            var boost = IsNearEvent(events, segment, segmentSeconds) ? 2.6 : 1.0;
            var frames = (int)Math.Max(1, BoundaryInterval / FrameDuration);
            frameCount[segment] = frames;
            var bytesPerFrame = (int)(baseFrameBytes * boost);
            keyFrameBytes[segment] = (segment % 30 == 0) ? bytesPerFrame * 4L : 0;
            maxFrameBytes[segment] = (int)(bytesPerFrame * 2.2);
            totalBytes[segment] = (long)bytesPerFrame * frames;
        }

        // ---- 音声フレーム（50 ms）----
        var audioFrames = (int)(videoEndPts / AudioFrameLengthPts);
        var frameStartPts = new long[audioFrames];
        var rmsDb = new float[audioFrames];
        var peak = new float[audioFrames];
        var zeroCrossing = new float[audioFrames];
        var bandEnergy = new float[audioFrames * BaseSignalAudio.BandCount];
        var flux = new float[audioFrames];

        var previousLowBand = -60.0;
        for (var frame = 0; frame < audioFrames; frame++)
        {
            var seconds = (double)frame * AudioFrameLengthPts / TicksPerSecond;
            frameStartPts[frame] = frame * AudioFrameLengthPts;

            var boost = IsNearEventSeconds(events, seconds, segmentSeconds) ? 1.0 : 0.0;
            var level = -42.0 + (boost * 22.0) + (random.NextDouble() * 3.0);
            rmsDb[frame] = (float)level;
            peak[frame] = (float)Math.Clamp((level + 46.0) / 46.0, 0.02, 1.0);
            zeroCrossing[frame] = (float)(0.1 + (boost * 0.15));

            // 帯域: 急増のときは低域〜中域を持ち上げる。
            for (var band = 0; band < BaseSignalAudio.BandCount; band++)
            {
                var bandOffset = band < 2 ? (boost * 8.0) : (band >= 4 ? (boost * 14.0) : (boost * 5.0));
                bandEnergy[(frame * BaseSignalAudio.BandCount) + band] = (float)(level - 6.0 + bandOffset);
            }

            // フラックス: 直前の低域との差（立ち上がりの鋭さ）。
            var low = bandEnergy[(frame * BaseSignalAudio.BandCount) + 1];
            flux[frame] = (float)Math.Clamp((low - previousLowBand) / 30.0, 0, 1);
            previousLowBand = low;
        }

        var packetBytes = new long[segmentCount];
        for (var segment = 0; segment < segmentCount; segment++)
        {
            var boost = IsNearEvent(events, segment, segmentSeconds) ? 2.2 : 1.0;
            packetBytes[segment] = (long)(420 * boost * (BoundaryInterval / (double)AudioFrameLengthPts));
        }

        var header = new BaseSignalHeader(
            VideoTimeBaseNumerator: 1,
            VideoTimeBaseDenominator: TicksPerSecond,
            VideoEndPts: videoEndPts,
            FileName: $"Replay 2026-11-{7 + (index % 20):00} 15-13-{index:00}.mp4",
            Directory: @"D:\obs",
            Width: 2560,
            Height: 1440,
            FrameRateNumerator: 240,
            FrameRateDenominator: 1,
            CapturedAt: DateTimeOffset.Parse("2026-11-07T15:15:43+09:00", System.Globalization.CultureInfo.InvariantCulture));

        var video = new BaseSignalVideo(segmentCount, totalBytes, keyFrameBytes, maxFrameBytes, frameCount);
        var audio = new BaseSignalAudio(
            segmentCount,
            packetBytes,
            frameStartPts,
            AudioFrameLengthPts,
            rmsDb,
            peak,
            zeroCrossing,
            bandEnergy,
            flux);

        var signals = new BaseSignals(grid, header, video, new[] { audio });
        var example = new LearningExample(
            SourceSha256: SyntheticSha(index, randomLabels),
            FileName: header.FileName,
            Directory: header.Directory,
            ProfileKey: @"D:\obs|Replay *",
            FeatureSchemaVersion: BaseSignals.FeatureSchemaVersion,
            KeptRanges: merged,
            Commits: Array.Empty<LearningCommit>(),
            ExcludedFromTraining: false,
            FirstRecordedAt: header.CapturedAt,
            UpdatedAt: header.CapturedAt);

        return new Sample(example, signals);
    }

    /// <summary>
    /// 見せ場の中心から <see cref="EventLeadSeconds"/> 秒前〜<see cref="EventLagSeconds"/> 秒後の
    /// セグメントか（正解の範囲と同じ非対称の窓）。
    /// </summary>
    private static bool IsNearEvent(IReadOnlyList<int> events, int segment, double segmentSeconds)
    {
        var seconds = segment * segmentSeconds;
        return IsNearEventSeconds(events, seconds, segmentSeconds);
    }

    /// <summary>見せ場の中心から <paramref name="seconds"/> 秒の位置が窓に入っているか。</summary>
    private static bool IsNearEventSeconds(IReadOnlyList<int> events, double seconds, double segmentSeconds)
    {
        foreach (var center in events)
        {
            var centerSeconds = center * segmentSeconds;
            if (seconds >= centerSeconds - EventLeadSeconds && seconds <= centerSeconds + EventLagSeconds)
            {
                return true;
            }
        }

        return false;
    }

    /// <summary>見せ場の何秒前から信号を上げるか（正解の開始と同じ）。</summary>
    private const double EventLeadSeconds = 8.0;

    /// <summary>見せ場の何秒後まで信号を上げるか（正解の終了と同じ）。</summary>
    private const double EventLagSeconds = 4.0;

    private static long SnapFloor(SegmentGrid grid, double seconds)
    {
        var pts = (long)(seconds * TicksPerSecond);
        if (pts <= grid.StartPts(0)) return grid.StartPts(0);
        for (var i = 0; i < grid.Count; i++)
        {
            if (grid.StartPts(i) >= pts) return grid.StartPts(i);
        }

        return grid.EndPtsExclusive(grid.Count - 1);
    }

    private static long SnapCeiling(SegmentGrid grid, double seconds)
    {
        var pts = (long)(seconds * TicksPerSecond);
        for (var i = 0; i < grid.Count; i++)
        {
            if (grid.EndPtsExclusive(i) >= pts) return grid.EndPtsExclusive(i);
        }

        return grid.EndPtsExclusive(grid.Count - 1);
    }

    /// <summary>陰性対照の正解: 信号と無関係にランダムな範囲を選ぶ。</summary>
    private static IReadOnlyList<LearningRange> RandomRanges(Random random, SegmentGrid grid, int count)
    {
        var ranges = new List<LearningRange>(count);
        for (var i = 0; i < count; i++)
        {
            var start = random.Next(0, Math.Max(grid.Count - 2, 1));
            var length = random.Next(2, Math.Max(3, grid.Count / 12));
            var end = Math.Min(start + length, grid.Count - 1);
            if (end <= start) continue;
            ranges.Add(new LearningRange(grid.StartPts(start), grid.EndPtsExclusive(end)));
        }

        if (ranges.Count == 0) ranges.Add(new LearningRange(grid.StartPts(0), grid.EndPtsExclusive(Math.Min(3, grid.Count - 1))));
        return ranges;
    }

    private static string SyntheticSha(int index, bool randomLabels)
    {
        var prefix = randomLabels ? "ffff" : "0000";
        return prefix + index.ToString("x4", System.Globalization.CultureInfo.InvariantCulture) + new string('a', 56);
    }
}
