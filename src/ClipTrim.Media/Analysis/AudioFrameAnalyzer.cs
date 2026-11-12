using ClipTrim.Core.Learning;

namespace ClipTrim.Media.Analysis;

/// <summary>
/// 1 トラック分の音声フレーム特徴（docs/auto-cut-learning-plan.md §4.2）。
/// <see cref="FrameStartSamples"/> は PCM 先頭からのサンプル番号。PTS への換算は呼び出し側が行う。
/// </summary>
internal sealed record AudioFrameFeatures(
    long[] FrameStartSamples,
    float[] RmsDb,
    float[] Peak,
    float[] ZeroCrossingRate,
    float[] BandEnergyDb,
    float[] SpectralFlux)
{
    public static readonly AudioFrameFeatures Empty = new(
        Array.Empty<long>(),
        Array.Empty<float>(),
        Array.Empty<float>(),
        Array.Empty<float>(),
        Array.Empty<float>(),
        Array.Empty<float>());

    public int FrameCount => FrameStartSamples.Length;
}

/// <summary>
/// 16bit リトルエンディアンのモノラル PCM から、学習用の音声フレーム特徴を作る純粋計算
/// （docs/auto-cut-learning-plan.md §4.2）。
/// </summary>
/// <remarks>
/// <para>
/// 窓 1024 サンプル・ホップ 800 サンプル（16 kHz なので 50 ms フレーム）、ハン窓、自前の radix-2 FFT。
/// 外部ライブラリを増やさない（計画書 §1-2: Core/Media は依存ゼロを維持する）。
/// </para>
/// <para>
/// 帯域は 150 / 400 / 1000 / 2500 / 6000 Hz で区切った 6 本。値は dBFS（フルスケールの正弦波が約 -3 dB）で、
/// 無音は <see cref="FloorDb"/> に丸める。0 除算・log(0) が起きないよう下限を置く。
/// </para>
/// <para>
/// 末尾の端数（1024 サンプル未満）はフレームにしない。窓をはみ出すフレームを作らないため。
/// </para>
/// </remarks>
internal static class AudioFrameAnalyzer
{
    /// <summary>解析に使うサンプルレート。ffmpeg 側の <c>-ar</c> と一致させる。</summary>
    public const int SampleRate = 16_000;

    /// <summary>窓の長さ（サンプル）。</summary>
    public const int WindowSamples = 1_024;

    /// <summary>ホップ幅（サンプル）。16 kHz で 50 ms。</summary>
    public const int HopSamples = 800;

    /// <summary>FFT の点数。<see cref="WindowSamples"/> と同じ。</summary>
    public const int FftSize = WindowSamples;

    /// <summary>dB の下限（無音）。</summary>
    public const double FloorDb = -100.0;

    /// <summary>帯域の本数（<see cref="BaseSignalAudio.BandCount"/> と一致させる）。</summary>
    public const int BandCount = BaseSignalAudio.BandCount;

    /// <summary>帯域の上限周波数（最後はナイキスト）。</summary>
    private static readonly double[] BandUpperHz = { 150, 400, 1000, 2500, 6000, SampleRate / 2.0 };

    /// <summary>ビン番号 → 帯域番号。初期化時に 1 回だけ作る。</summary>
    private static readonly int[] BinBands = BuildBinBands();

    /// <summary>ハン窓。毎フレーム作り直さない。</summary>
    private static readonly double[] HannWindow = BuildHannWindow();

    /// <summary>PCM（16bit リトルエンディアン、モノラル）を解析する。空・短すぎる入力では空の結果を返す。</summary>
    public static AudioFrameFeatures Analyze(ReadOnlySpan<byte> pcm16LittleEndian)
    {
        var sampleCount = pcm16LittleEndian.Length / 2;
        if (sampleCount < WindowSamples) return AudioFrameFeatures.Empty;

        var frameCount = ((sampleCount - WindowSamples) / HopSamples) + 1;
        var startSamples = new long[frameCount];
        var rmsDb = new float[frameCount];
        var peak = new float[frameCount];
        var zeroCrossing = new float[frameCount];
        var bandEnergyDb = new float[frameCount * BandCount];
        var flux = new float[frameCount];

        var re = new double[FftSize];
        var im = new double[FftSize];
        var magnitudes = new double[(FftSize / 2) + 1];
        var previous = new double[(FftSize / 2) + 1];
        var bandPowers = new double[BandCount];

        for (var frame = 0; frame < frameCount; frame++)
        {
            var start = frame * HopSamples;
            startSamples[frame] = start;

            // 時間領域（無窓）の統計。
            var sumSquares = 0.0;
            var maxMagnitude = 0.0;
            var crossings = 0;
            var previousSign = 0;
            for (var i = 0; i < WindowSamples; i++)
            {
                var offset = (start + i) * 2;
                var sample = (short)(pcm16LittleEndian[offset] | (pcm16LittleEndian[offset + 1] << 8));
                var normalized = sample / 32768.0;
                sumSquares += normalized * normalized;
                var magnitude = Math.Abs(normalized);
                if (magnitude > maxMagnitude) maxMagnitude = magnitude;

                var sign = sample > 0 ? 1 : sample < 0 ? -1 : 0;
                if (sign != 0)
                {
                    if (previousSign != 0 && sign != previousSign) crossings++;
                    previousSign = sign;
                }

                re[i] = normalized * HannWindow[i];
                im[i] = 0;
            }

            var rms = Math.Sqrt(sumSquares / WindowSamples);
            rmsDb[frame] = (float)ToDb(rms * rms);
            peak[frame] = (float)maxMagnitude;
            zeroCrossing[frame] = (float)((double)crossings / (WindowSamples - 1));

            // スペクトル。
            Forward(re, im);
            Array.Clear(bandPowers);
            var magnitudeSum = 0.0;
            for (var bin = 0; bin < magnitudes.Length; bin++)
            {
                var magnitude = Math.Sqrt((re[bin] * re[bin]) + (im[bin] * im[bin]));
                magnitudes[bin] = magnitude;
                magnitudeSum += magnitude;
                bandPowers[BinBands[bin]] += magnitude * magnitude;
            }

            for (var band = 0; band < BandCount; band++)
            {
                // フルスケール正弦波（1 ビンに振幅 N/2）が -3 dBFS になる正規化。
                var power = 2.0 * bandPowers[band] / ((double)FftSize * FftSize);
                bandEnergyDb[(frame * BandCount) + band] = (float)ToDb(power);
            }

            flux[frame] = (float)ComputeFlux(magnitudes, magnitudeSum, previous, frame == 0);

            // 次のフレームとの比較に使うのは正規化した振幅（大きさの違いを差として拾わないため）。
            if (magnitudeSum > double.Epsilon)
            {
                for (var bin = 0; bin < magnitudes.Length; bin++) previous[bin] = magnitudes[bin] / magnitudeSum;
            }
            else
            {
                Array.Clear(previous);
            }
        }

        return new AudioFrameFeatures(startSamples, rmsDb, peak, zeroCrossing, bandEnergyDb, flux);
    }

    /// <summary>
    /// スペクトルフラックス。正規化した振幅スペクトルの前フレームとの差の二乗和の平方根（0〜1 目安）。
    /// 立ち上がりの鋭さ（場面の変わり目）を測るために使う。
    /// </summary>
    private static double ComputeFlux(double[] magnitudes, double magnitudeSum, double[] previous, bool firstFrame)
    {
        if (firstFrame || magnitudeSum <= double.Epsilon) return 0;

        var sum = 0.0;
        for (var bin = 0; bin < magnitudes.Length; bin++)
        {
            var current = magnitudes[bin] / magnitudeSum;
            var before = previous[bin];
            var delta = current - before;
            sum += delta * delta;
        }

        var flux = Math.Sqrt(sum);
        return flux > 1.0 ? 1.0 : flux;
    }

    /// <summary>パワーを dB へ。0 以下は下限へ丸める（log(0) を作らない）。</summary>
    private static double ToDb(double power)
    {
        if (!(power > 0)) return FloorDb;
        var db = 10.0 * Math.Log10(power);
        return db < FloorDb ? FloorDb : db;
    }

    /// <summary>in-place の radix-2 FFT（ビット反転 → バタフライ）。点数は 2 のべき乗。</summary>
    internal static void Forward(double[] re, double[] im)
    {
        var n = re.Length;
        if (n <= 1) return;
        if ((n & (n - 1)) != 0) throw new ArgumentException("FFT の点数は 2 のべき乗である必要があります", nameof(re));
        if (im.Length != n) throw new ArgumentException("実部と虚部の長さが違います", nameof(im));

        // ビット反転並べ替え。
        for (int i = 1, j = 0; i < n; i++)
        {
            var bit = n >> 1;
            for (; (j & bit) != 0; bit >>= 1) j ^= bit;
            j ^= bit;
            if (i < j)
            {
                (re[i], re[j]) = (re[j], re[i]);
                (im[i], im[j]) = (im[j], im[i]);
            }
        }

        for (var length = 2; length <= n; length <<= 1)
        {
            var angle = -2.0 * Math.PI / length;
            var wReal = Math.Cos(angle);
            var wImaginary = Math.Sin(angle);
            for (var start = 0; start < n; start += length)
            {
                var curReal = 1.0;
                var curImaginary = 0.0;
                var half = length / 2;
                for (var k = 0; k < half; k++)
                {
                    var evenIndex = start + k;
                    var oddIndex = evenIndex + half;
                    var oddReal = (re[oddIndex] * curReal) - (im[oddIndex] * curImaginary);
                    var oddImaginary = (re[oddIndex] * curImaginary) + (im[oddIndex] * curReal);
                    re[oddIndex] = re[evenIndex] - oddReal;
                    im[oddIndex] = im[evenIndex] - oddImaginary;
                    re[evenIndex] += oddReal;
                    im[evenIndex] += oddImaginary;

                    var nextReal = (curReal * wReal) - (curImaginary * wImaginary);
                    curImaginary = (curReal * wImaginary) + (curImaginary * wReal);
                    curReal = nextReal;
                }
            }
        }
    }

    /// <summary>ビン番号ごとの帯域名。DC は帯域 0 に入れる（無音直流の漏れを 1 本目へ寄せる）。</summary>
    private static int[] BuildBinBands()
    {
        var bands = new int[(FftSize / 2) + 1];
        for (var bin = 0; bin < bands.Length; bin++)
        {
            var frequency = bin * (double)SampleRate / FftSize;
            var band = BandCount - 1;
            for (var candidate = 0; candidate < BandUpperHz.Length; candidate++)
            {
                if (frequency < BandUpperHz[candidate])
                {
                    band = candidate;
                    break;
                }
            }

            bands[bin] = band;
        }

        return bands;
    }

    private static double[] BuildHannWindow()
    {
        var window = new double[WindowSamples];
        for (var i = 0; i < window.Length; i++)
        {
            window[i] = 0.5 * (1.0 - Math.Cos(2.0 * Math.PI * i / (WindowSamples - 1)));
        }

        return window;
    }
}
