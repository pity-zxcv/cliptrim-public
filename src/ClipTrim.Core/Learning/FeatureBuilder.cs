namespace ClipTrim.Core.Learning;

/// <summary>
/// 基礎信号からセグメント単位の学習用特徴ベクトルを作る（docs/auto-cut-learning-plan.md §5.1）。
/// </summary>
/// <remarks>
/// <para>
/// 入力は保存された基礎信号（<see cref="BaseSignals"/>）だけ。再生位置・希望位置・拡大率など
/// 推論時に存在しない値は一切見ない（漏洩の防止。計画書 §5.1「使ってはいけない特徴」）。
/// </para>
/// <para>
/// <b>録画内正規化は必須</b>。音量やビットレートは録画ごとに水準が違うので、生の値のまま学習すると
/// 「録画の違い」を覚えてしまい、別の録画で当たらない。信号系は録画内の中央値と MAD による頑健 z 値、
/// および録画内順位（0〜1）へ変換してから特徴量にする（<see cref="RobustScale"/>）。
/// </para>
/// <para>
/// 文脈の窓（[−10,−5] / [−5,0] / [0,+5] / [+5,+10] 秒）は「盛り上がりの数秒前から残す」癖を学ぶために置く。
/// 未来側の窓があるおかげで、層 B は「これから音が跳ねる区間」を残すことを学習できる。
/// </para>
/// <para>
/// 列の並びは <see cref="FeatureNames"/> が正本。変えたら <see cref="BaseSignals.FeatureSchemaVersion"/> を上げ、
/// 古いモデルを捨てる（列の意味が変わったモデルは使えない）。
/// </para>
/// </remarks>
public static class FeatureBuilder
{
    /// <summary>文脈の窓の境界（秒、セグメントの中央からの相対）。</summary>
    public static readonly IReadOnlyList<double> ContextEdges = new[] { -10.0, -5.0, 0.0, 5.0, 10.0 };

    /// <summary>窓の平均・最大に使う信号の並び（文脈特徴の順序）。すべて録画内順位。</summary>
    private static readonly string[] ContextSignalNames =
    {
        "video_rate_rank",
        "video_max_rank",
        "audio0_rms_rank",
        "audio0_peak_rank",
        "audio0_flux_rank",
        "audio0_band_low_rank",
    };

    /// <summary>特徴量定義の版。<see cref="BaseSignals.FeatureSchemaVersion"/> と一致させる。</summary>
    public const int FeatureSetVersion = BaseSignals.FeatureSchemaVersion;

    /// <summary>無音とみなす RMS（dBFS）。</summary>
    public const double SilenceThresholdDb = -50.0;

    /// <summary>位置の特徴の数。</summary>
    public const int PositionFeatureCount = 8;

    /// <summary>映像の特徴の数。</summary>
    public const int VideoFeatureCount = 4;

    /// <summary>音声トラック 1 本あたりの特徴の数。</summary>
    public const int AudioFeatureCount = 8;

    /// <summary>文脈を作る信号の数。</summary>
    public const int ContextSignalCount = 6;

    /// <summary>1 信号あたりの文脈特徴の数（4 窓 × 平均・最大 ＋ 前後差）。</summary>
    public const int ContextFeatureCountPerSignal = 9;

    /// <summary>文脈特徴の総数。</summary>
    public const int ContextFeatureCount = ContextSignalCount * ContextFeatureCountPerSignal;

    /// <summary>特徴名（モデルの列順）。</summary>
    public static readonly IReadOnlyList<string> FeatureNames = BuildNames();

    /// <summary>1 セグメントあたりの次元。</summary>
    public static int FeatureCount => FeatureNames.Count;

    private const int TrackCount = BaseSignals.MaximumAudioTracks;

    private const double DecibelsPerBel = 10.0;

    /// <summary>録画の総時間が 0 のときの代用（秒）。0 除算を避ける。</summary>
    private const double MinimumDurationSeconds = 1.0;

    /// <summary>基礎信号から特徴量を作る。録画の文脈（時間長・音声トラック数）も一緒に返す。</summary>
    public static RecordingFeatures Build(BaseSignals signals)
    {
        ArgumentNullException.ThrowIfNull(signals);

        var grid = signals.Grid;
        var segmentCount = grid.Count;
        var durationSeconds = DurationSeconds(signals);
        var segmentSeconds = MedianSegmentSeconds(grid);
        var context = new RecordingFeatureContext(
            grid,
            durationSeconds,
            segmentSeconds,
            signals.HasAudio,
            Math.Min(signals.Audio.Count, TrackCount));

        var rows = new float[segmentCount][];
        if (segmentCount == 0) return new RecordingFeatures(context, rows);

        var tickSeconds = TickSeconds(signals.Header);
        var originPts = grid.StartPts(0);

        // ---- セグメント単位の生信号（録画内正規化の前）----
        var segmentStart = new double[segmentCount];
        var segmentEnd = new double[segmentCount];
        var segmentMid = new double[segmentCount];
        var segmentLength = new double[segmentCount];
        for (var i = 0; i < segmentCount; i++)
        {
            segmentStart[i] = (grid.StartPts(i) - originPts) * tickSeconds;
            segmentEnd[i] = (grid.EndPtsExclusive(i) - originPts) * tickSeconds;
            segmentMid[i] = (segmentStart[i] + segmentEnd[i]) / 2;
            segmentLength[i] = Math.Max(segmentEnd[i] - segmentStart[i], 0);
        }

        var videoRate = new double[segmentCount];
        var videoKeyRatio = new double[segmentCount];
        var videoMaxRatio = new double[segmentCount];
        BuildVideoSignals(signals.Video, segmentLength, videoRate, videoKeyRatio, videoMaxRatio);

        var audio = new AudioSignals[TrackCount];
        for (var track = 0; track < TrackCount; track++)
        {
            audio[track] = track < signals.Audio.Count
                ? BuildAudioSignals(signals.Audio[track], segmentStart, segmentEnd, segmentLength, tickSeconds, originPts)
                : AudioSignals.Empty(segmentCount);
        }

        // ---- 録画内正規化（信号系は録画ごとの水準差を吸収する）----
        // 比やレートも含めて信号はすべて正規化する。生の比（キーフレーム比など）は
        // 録画ごとのコーデック設定で桁が変わり、モデルの標準化では桁違いの外れ値になる
        // （実測: 実素材で z=274 → 確率が全域で 0 に潰れ提案 0 件）。
        var videoRateZ = RobustScale.Normalize(videoRate);
        var videoRateRank = RobustScale.Ranks(videoRate);
        var videoKeyZ = RobustScale.Normalize(videoKeyRatio);
        var videoMaxZ = RobustScale.Normalize(videoMaxRatio);
        var videoMaxRank = RobustScale.Ranks(videoMaxRatio);

        var audioRmsZ = new double[TrackCount][];
        var audioRmsRank = new double[TrackCount][];
        var audioPeakZ = new double[TrackCount][];
        var audioFluxZ = new double[TrackCount][];
        var audioSilenceZ = new double[TrackCount][];
        var audioBandLowZ = new double[TrackCount][];
        var audioBandHighZ = new double[TrackCount][];
        var audioPacketZ = new double[TrackCount][];
        for (var track = 0; track < TrackCount; track++)
        {
            audioRmsZ[track] = RobustScale.Normalize(audio[track].RmsDb);
            audioRmsRank[track] = RobustScale.Ranks(audio[track].RmsDb);
            audioPeakZ[track] = RobustScale.Normalize(audio[track].Peak);
            audioFluxZ[track] = RobustScale.Normalize(audio[track].Flux);
            audioSilenceZ[track] = RobustScale.Normalize(audio[track].SilenceRate);
            audioBandLowZ[track] = RobustScale.Normalize(audio[track].BandLowRatio);
            audioBandHighZ[track] = RobustScale.Normalize(audio[track].BandHighRatio);
            var packetLog = new double[segmentCount];
            for (var i = 0; i < segmentCount; i++)
            {
                packetLog[i] = Log1Plus(Math.Max(audio[track].PacketBytesPerSecond[i], 0));
            }

            audioPacketZ[track] = RobustScale.Normalize(packetLog);
        }

        // ---- 文脈の窓 ----
        // 窓へ入れる信号は録画内順位にする。比率やピーク値は録画ごとに分布の裾が大きく違い、
        // 頑健 z 値で正規化しても「録画内でどのくらい突出しているか」の分布が素材間で
        // ずれる（実測: 合成データ学習モデルを実素材に当てると文脈列のモデル側 z が -20 に
        // 飛んで確率が全域 0 になった）。順位は分布の形に依らず「上位何%か」を表すので、
        // 素材をまたいだ比較が安定する。
        var contextValues = new[]
        {
            videoRateRank,
            videoMaxRank,
            audioRmsRank[0],
            RobustScale.Ranks(audio[0].Peak),
            RobustScale.Ranks(audio[0].Flux),
            RobustScale.Ranks(audio[0].BandLowRatio),
        };

        var normalizedContext = new double[ContextSignalCount][];
        for (var signal = 0; signal < ContextSignalCount; signal++)
        {
            // 窓の値も録画内で正規化してから使う（録画間の水準差を吸収する）。
            // ばらつきの無い信号（音声なしの全ゼロなど）は 0 のままでよく、「その信号が無い」を表す。
            normalizedContext[signal] = RobustScale.Normalize(BuildWindowFeatures(contextValues[signal], segmentMid));
        }

        // ---- 行の組み立て ----
        var totalSeconds = Math.Max(durationSeconds, MinimumDurationSeconds);
        for (var i = 0; i < segmentCount; i++)
        {
            var row = new float[FeatureCount];
            var column = 0;

            // 位置。「末尾からの秒」はリプレイ終端から何秒前かで、癖が最も出るところ。
            var fromStart = segmentStart[i];
            var fromEnd = Math.Max(totalSeconds - segmentMid[i], 0);
            row[column++] = Safe(fromStart);
            row[column++] = Safe(fromEnd);
            row[column++] = Safe(Log1Plus(Math.Max(fromStart, 0)));
            row[column++] = Safe(Log1Plus(fromEnd));
            row[column++] = Safe(totalSeconds > 0 ? Math.Clamp(fromStart / totalSeconds, 0, 1) : 0);
            row[column++] = Safe(totalSeconds > 0 ? Math.Clamp(fromEnd / totalSeconds, 0, 1) : 0);
            row[column++] = Safe(Log1Plus(totalSeconds));
            row[column++] = Safe(segmentLength[i]);

            // 映像
            row[column++] = Safe(videoRateZ[i]);
            row[column++] = Safe(videoRateRank[i]);
            row[column++] = Safe(videoKeyZ[i]);
            row[column++] = Safe(videoMaxZ[i]);

            // 音声（トラックごと。無いトラックは全ゼロ）
            for (var track = 0; track < TrackCount; track++)
            {
                row[column++] = Safe(audioRmsZ[track][i]);
                row[column++] = Safe(audioRmsRank[track][i]);
                row[column++] = Safe(audioPeakZ[track][i]);
                row[column++] = Safe(audioFluxZ[track][i]);
                row[column++] = Safe(audioSilenceZ[track][i]);
                row[column++] = Safe(audioBandLowZ[track][i]);
                row[column++] = Safe(audioBandHighZ[track][i]);
                row[column++] = Safe(audioPacketZ[track][i]);
            }

            // 文脈
            for (var signal = 0; signal < ContextSignalCount; signal++)
            {
                var source = normalizedContext[signal];
                var offset = i * ContextFeatureCountPerSignal;
                for (var k = 0; k < ContextFeatureCountPerSignal; k++)
                {
                    row[column++] = Safe(source[offset + k]);
                }
            }

            rows[i] = row;
        }

        return new RecordingFeatures(context, rows);
    }

    /// <summary>文脈の窓の列番号（<see cref="FeatureNames"/> 上の位置）。</summary>
    public static int ContextColumn(int signal, int window, bool maximum)
    {
        var start = PositionFeatureCount + VideoFeatureCount + (TrackCount * AudioFeatureCount);
        return start + (signal * ContextFeatureCountPerSignal) + (window * 2) + (maximum ? 1 : 0);
    }

    /// <summary>4 窓の平均・最大（8）＋ 前後差（1）をセグメントごとに並べる。</summary>
    private static double[] BuildWindowFeatures(double[] values, double[] segmentMid)
    {
        var segmentCount = values.Length;
        var result = new double[segmentCount * ContextFeatureCountPerSignal];
        var edges = ContextEdges;

        for (var i = 0; i < segmentCount; i++)
        {
            var center = segmentMid[i];
            var offset = i * ContextFeatureCountPerSignal;
            for (var window = 0; window + 1 < edges.Count; window++)
            {
                var (mean, max) = Window(values, segmentMid, center + edges[window], center + edges[window + 1]);
                result[offset + (window * 2)] = mean;
                result[offset + (window * 2) + 1] = max;
            }

            // 前後差: 直後 5 秒と直前 5 秒の平均の差。「これから盛り上がる」向きを明示的に渡す。
            result[offset + 8] = result[offset + 4] - result[offset + 2];
        }

        return result;
    }

    private static (double Mean, double Max) Window(double[] values, double[] segmentMid, double fromSeconds, double toSeconds)
    {
        var first = LowerBound(segmentMid, fromSeconds);
        var last = LowerBound(segmentMid, toSeconds);
        if (last <= first) return (0, 0);

        var sum = 0.0;
        var max = double.NegativeInfinity;
        for (var i = first; i < last; i++)
        {
            sum += values[i];
            if (values[i] > max) max = values[i];
        }

        return (sum / (last - first), max);
    }

    /// <summary><paramref name="sorted"/> 内で <paramref name="value"/> 以上の最初の添字。</summary>
    private static int LowerBound(double[] sorted, double value)
    {
        var lo = 0;
        var hi = sorted.Length;
        while (lo < hi)
        {
            var mid = lo + ((hi - lo) / 2);
            if (sorted[mid] < value) lo = mid + 1;
            else hi = mid;
        }

        return lo;
    }

    private static void BuildVideoSignals(BaseSignalVideo video, double[] segmentLength, double[] rate, double[] keyRatio, double[] maxRatio)
    {
        for (var i = 0; i < segmentLength.Length; i++)
        {
            var totalBytes = Value(video.TotalBytes, i);
            var keyBytes = Value(video.KeyFrameBytes, i);
            var frameCount = Math.Max(Value(video.FrameCount, i), 0);
            var maxFrame = Math.Max(Value(video.MaxFrameBytes, i), 0);
            var seconds = segmentLength[i];

            rate[i] = seconds > 0 ? totalBytes / seconds : 0;
            keyRatio[i] = totalBytes > 0 ? (double)keyBytes / totalBytes : 0;
            var averageFrame = frameCount > 0 ? (double)totalBytes / frameCount : 0;
            maxRatio[i] = averageFrame > 0 ? maxFrame / averageFrame : 0;
        }
    }

    /// <summary>音声フレーム（50 ms）をセグメント単位へ集計する。</summary>
    /// <param name="track">音声トラックの基礎信号。</param>
    /// <param name="segmentStart">セグメント開始の秒（録画先頭基準）。</param>
    /// <param name="segmentEnd">セグメント終了の秒（排他）。</param>
    /// <param name="segmentLength">セグメント長の秒。</param>
    /// <param name="tickSeconds">映像 time_base の 1 tick の秒。</param>
    /// <param name="originPts">秒の基準にした PTS（映像先頭）。</param>
    private static AudioSignals BuildAudioSignals(
        BaseSignalAudio track,
        double[] segmentStart,
        double[] segmentEnd,
        double[] segmentLength,
        double tickSeconds,
        long originPts)
    {
        var segmentCount = segmentStart.Length;
        var signals = AudioSignals.Empty(segmentCount);
        var frameCount = track.FrameCount;
        if (frameCount == 0) return signals;

        var bandCount = BaseSignalAudio.BandCount;
        var halfFrame = Math.Max(track.FrameLengthPts, 0) / 2.0;

        // フレームの中心時刻（秒、録画先頭基準）。FrameStartPts は映像 time_base へ換算済み。
        var centers = new double[frameCount];
        for (var i = 0; i < frameCount; i++)
        {
            centers[i] = ((track.FrameStartPts[i] + halfFrame) - originPts) * tickSeconds;
        }

        // 中心時刻の昇順に並べ替える（壊れた記録でも区間抜き出しが破綻しないように）。
        var order = new int[frameCount];
        for (var i = 0; i < frameCount; i++) order[i] = i;
        Array.Sort(centers, order);

        var sortedRms = new double[frameCount];
        var sortedPeak = new double[frameCount];
        var sortedFlux = new double[frameCount];
        var sortedSilence = new double[frameCount];
        var sortedBand = new double[frameCount * bandCount];
        for (var i = 0; i < frameCount; i++)
        {
            var source = order[i];
            sortedRms[i] = Value(track.RmsDb, source);
            sortedPeak[i] = Value(track.Peak, source);
            sortedFlux[i] = Value(track.SpectralFlux, source);
            sortedSilence[i] = sortedRms[i] < SilenceThresholdDb ? 1 : 0;
            for (var band = 0; band < bandCount; band++)
            {
                sortedBand[(i * bandCount) + band] = Value(track.BandEnergyDb, (source * bandCount) + band);
            }
        }

        for (var segment = 0; segment < segmentCount; segment++)
        {
            var first = LowerBound(centers, segmentStart[segment]);
            var last = LowerBound(centers, segmentEnd[segment]);
            var count = last - first;
            if (count > 0)
            {
                var rmsSum = 0.0;
                var peakMax = 0.0;
                var fluxMax = 0.0;
                var silenceSum = 0.0;
                var low = 0.0;
                var high = 0.0;
                var total = 0.0;

                for (var frame = first; frame < last; frame++)
                {
                    rmsSum += sortedRms[frame];
                    if (sortedPeak[frame] > peakMax) peakMax = sortedPeak[frame];
                    if (sortedFlux[frame] > fluxMax) fluxMax = sortedFlux[frame];
                    silenceSum += sortedSilence[frame];

                    // dB は対数なので、帯域比は電力へ戻してから足す。
                    for (var band = 0; band < bandCount; band++)
                    {
                        var power = Math.Pow(10, sortedBand[(frame * bandCount) + band] / DecibelsPerBel);
                        if (double.IsNaN(power) || double.IsInfinity(power)) continue;
                        total += power;
                        if (band < 2) low += power;
                        else if (band >= 4) high += power;
                    }
                }

                signals.RmsDb[segment] = rmsSum / count;
                signals.Peak[segment] = peakMax;
                signals.Flux[segment] = fluxMax;
                signals.SilenceRate[segment] = silenceSum / count;
                signals.BandLowRatio[segment] = total > 0 ? low / total : 0;
                signals.BandHighRatio[segment] = total > 0 ? high / total : 0;
            }

            var seconds = segmentLength[segment];
            signals.PacketBytesPerSecond[segment] = seconds > 0 ? Value(track.PacketBytes, segment) / seconds : 0;
        }

        return signals;
    }

    private static double DurationSeconds(BaseSignals signals)
    {
        var grid = signals.Grid;
        if (grid.Count == 0) return 0;
        var start = grid.StartPts(0);
        var end = grid.EndPtsExclusive(grid.Count - 1);
        return (end - start) * TickSeconds(signals.Header);
    }

    private static double MedianSegmentSeconds(SegmentGrid grid)
    {
        if (grid.Count == 0) return 0;
        var lengths = new double[grid.Count];
        for (var i = 0; i < grid.Count; i++) lengths[i] = grid.LengthTicks(i);
        return RobustScale.Median(lengths);
    }

    private static double TickSeconds(BaseSignalHeader header)
    {
        var numerator = header.VideoTimeBaseNumerator > 0 ? header.VideoTimeBaseNumerator : 1;
        var denominator = header.VideoTimeBaseDenominator > 0 ? header.VideoTimeBaseDenominator : 1;
        return (double)numerator / denominator;
    }

    private static long Value(long[] values, int index) => (uint)index < (uint)values.Length ? values[index] : 0;

    private static int Value(int[] values, int index) => (uint)index < (uint)values.Length ? values[index] : 0;

    private static float Value(float[] values, int index) => (uint)index < (uint)values.Length ? values[index] : 0;

    /// <summary>log(1 + x)。x が 0 でも精度を落とさない。</summary>
    private static double Log1Plus(double value) => value <= 0 ? 0 : Math.Log(1 + value);

    /// <summary>NaN・無限大を 0 に潰す。特徴量は必ず有限にする（学習の決定性と数値安定のため）。</summary>
    private static float Safe(double value)
    {
        if (double.IsNaN(value) || double.IsInfinity(value)) return 0;
        // float の範囲外も 0 にする（壊れた入力で発散させない）。
        if (value > float.MaxValue || value < float.MinValue) return 0;
        return (float)value;
    }

    private static IReadOnlyList<string> BuildNames()
    {
        var names = new List<string>(256);

        names.Add("pos_from_start_s");
        names.Add("pos_from_end_s");
        names.Add("pos_from_start_log");
        names.Add("pos_from_end_log");
        names.Add("pos_from_start_ratio");
        names.Add("pos_from_end_ratio");
        names.Add("pos_duration_log");
        names.Add("pos_segment_s");

        names.Add("video_rate_z");
        names.Add("video_rate_rank");
        names.Add("video_key_z");
        names.Add("video_max_z");

        for (var track = 0; track < TrackCount; track++)
        {
            names.Add($"audio{track}_rms_z");
            names.Add($"audio{track}_rms_rank");
            names.Add($"audio{track}_peak_z");
            names.Add($"audio{track}_flux_z");
            names.Add($"audio{track}_silence_z");
            names.Add($"audio{track}_band_low_z");
            names.Add($"audio{track}_band_high_z");
            names.Add($"audio{track}_packet_z");
        }

        for (var signal = 0; signal < ContextSignalCount; signal++)
        {
            for (var window = 0; window + 1 < ContextEdges.Count; window++)
            {
                var from = ContextEdges[window];
                var to = ContextEdges[window + 1];
                names.Add(string.Create(System.Globalization.CultureInfo.InvariantCulture, $"{ContextSignalNames[signal]}_w{from:0}_{to:0}_mean"));
                names.Add(string.Create(System.Globalization.CultureInfo.InvariantCulture, $"{ContextSignalNames[signal]}_w{from:0}_{to:0}_max"));
            }

            names.Add($"{ContextSignalNames[signal]}_delta");
        }

        return names;
    }

    /// <summary>セグメント単位に集計した音声信号の入れ物（特徴量化の中間値）。</summary>
    private sealed class AudioSignals
    {
        public double[] RmsDb = Array.Empty<double>();
        public double[] Peak = Array.Empty<double>();
        public double[] Flux = Array.Empty<double>();
        public double[] SilenceRate = Array.Empty<double>();
        public double[] BandLowRatio = Array.Empty<double>();
        public double[] BandHighRatio = Array.Empty<double>();
        public double[] PacketBytesPerSecond = Array.Empty<double>();

        public static AudioSignals Empty(int count) => new()
        {
            RmsDb = new double[count],
            Peak = new double[count],
            Flux = new double[count],
            SilenceRate = new double[count],
            BandLowRatio = new double[count],
            BandHighRatio = new double[count],
            PacketBytesPerSecond = new double[count],
        };
    }
}