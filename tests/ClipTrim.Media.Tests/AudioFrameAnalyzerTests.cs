using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.Media.Analysis;
using Xunit;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 音声フレーム特徴の計算（docs/auto-cut-learning-plan.md §4.2）。
/// ffmpeg を使わず、PCM と合成索引だけで固定する。
/// </summary>
public sealed class AudioFrameAnalyzerTests
{
    [Fact]
    public void Analyze_無音は下限に張り付きピークもゼロ()
    {
        var pcm = new byte[AudioFrameAnalyzer.WindowSamples * 2 * 3];

        var features = AudioFrameAnalyzer.Analyze(pcm);

        Assert.Equal(3, features.FrameCount);
        Assert.All(features.RmsDb, value => Assert.Equal((float)AudioFrameAnalyzer.FloorDb, value, 3));
        Assert.All(features.Peak, value => Assert.Equal(0f, value, 5));
        Assert.All(features.ZeroCrossingRate, value => Assert.Equal(0f, value, 5));
        Assert.All(features.BandEnergyDb, value => Assert.Equal((float)AudioFrameAnalyzer.FloorDb, value, 3));
        Assert.All(features.SpectralFlux, value => Assert.Equal(0f, value, 5));
    }

    [Fact]
    public void Analyze_フルスケール正弦波のRMSと帯域が出る()
    {
        // 440 Hz（帯域 400–1000 Hz）のフルスケール正弦波を 1 秒。
        var sampleRate = AudioFrameAnalyzer.SampleRate;
        var samples = new short[sampleRate];
        for (var i = 0; i < samples.Length; i++)
        {
            samples[i] = (short)Math.Round(32767.0 * Math.Sin(2.0 * Math.PI * 440.0 * i / sampleRate));
        }

        var features = AudioFrameAnalyzer.Analyze(ToBytes(samples));

        Assert.True(features.FrameCount > 0);

        // RMS は振幅 32767/32768 の正弦波なので線形 0.7071 → 10*log10(rms^2) = -3.01 dBFS。
        // 0 番フレームは位相 0 から立ち上がるため窓端で減衰するので、1 番以降を見る。
        Assert.InRange(features.RmsDb[SteadyFrame], -3.5f, -2.5f);
        Assert.InRange(features.Peak[SteadyFrame], 0.99f, 1.0f);

        // 440 Hz は 3 本目の帯域（150–400 の次、400–1000）に最も強く出る。
        var band = DominantBand(features, SteadyFrame);
        Assert.Equal(2, band);

        // 帯域の値は Hann 窓をかけた FFT のパワー。窓の等価雑音帯域幅ぶんだけ理論的な
        // 単一ビン値より低く出るので、上限は「0 dB を超えない」だけを固定する。
        // 下限は隣の帯域との差（下の 20 dB）で担保する。
        Assert.True(features.BandEnergyDb[(SteadyFrame * AudioFrameAnalyzer.BandCount) + band] < 0.0f,
            "0 dBFS を超える値は出ないはず");

        // 隣の帯域は 20 dB 以上低い（正弦波が 1 本の帯域に集中している）。
        var second = features.BandEnergyDb[(SteadyFrame * AudioFrameAnalyzer.BandCount) + 1];
        Assert.True(features.BandEnergyDb[(SteadyFrame * AudioFrameAnalyzer.BandCount) + band] > second + 20,
            "440 Hz のエネルギーが帯域 2 に集中していません");
    }

    [Fact]
    public void Analyze_帯域の区切りは150_400_1000_2500_6000Hz()
    {
        // 1000 Hz は帯域 3（1000–2500）。区切りの値は上の帯域へ入れる。
        Assert.Equal(3, DominantBandOfTone(1000));
        Assert.Equal(1, DominantBandOfTone(150));
        Assert.Equal(0, DominantBandOfTone(100));
        Assert.Equal(4, DominantBandOfTone(3000));
        Assert.Equal(5, DominantBandOfTone(7000));

        // 帯域の境目は FFT のビン幅（16000/1024 = 15.625 Hz）より細かくは分けられない。
        // 999 Hz は 63.9 ビン、1000 Hz は 64.0 ビンで、どちらも同じ 64 番ビンに出る。
        // 「1000 Hz と 999 Hz が別の帯域に分かれる」ことを期待するのは FFT の分解能に対して無理があるので、
        // 代わりに 1 ビン下（984.375 Hz = 63 ビン）が帯域 2 に落ちることを固定する。
        Assert.Equal(2, DominantBandOfTone(984.375));
        Assert.Equal(3, DominantBandOfTone(1000));

        static int DominantBandOfTone(double frequency) => DominantBandOfToneCore(frequency);
    }

    [Fact]
    public void Analyze_ビン幅より細かい境目は分解できない()
    {
        // 150 / 400 / 1000 / 2500 / 6000 Hz の区切りは、FFT のビン幅 15.625 Hz の倍数ではない。
        // 区切りの直前と直後が同じビンに入ることを、文書ではなく試験で固定する。
        var binHz = (double)AudioFrameAnalyzer.SampleRate / AudioFrameAnalyzer.FftSize;

        // 1000 Hz の直下（63 ビン = 984.375 Hz）は帯域 2、1000 Hz は帯域 3。
        Assert.Equal(2, DominantBandOfTone(63 * binHz));
        Assert.Equal(3, DominantBandOfTone(64 * binHz));

        // 400 Hz の境目: 25 ビン = 390.625 Hz は帯域 1（150–400）、
        // 26 ビン = 406.25 Hz は帯域 2（400–1000）。1 ビン差で帯域が変わる。
        Assert.Equal(1, DominantBandOfTone(25 * binHz));
        Assert.Equal(2, DominantBandOfTone(26 * binHz));

        static int DominantBandOfTone(double frequency) => DominantBandOfToneCore(frequency);
    }

    [Fact]
    public void Analyze_ゼロ交差率が周波数に比例する()
    {
        // 440 Hz は 16 kHz で 1 秒あたり 880 回の符号反転 → 1024 サンプルあたり 0.055 程度。
        var features = DominantFeaturesOfTone(440);
        var expected = 2.0 * 440.0 / AudioFrameAnalyzer.SampleRate;
        Assert.InRange(features.ZeroCrossingRate[1], (float)(expected * 0.8), (float)(expected * 1.2));
    }

    [Fact]
    public void Analyze_フレーム数はホップで決まり末尾の端数は捨てる()
    {
        var samples = new short[AudioFrameAnalyzer.WindowSamples + (AudioFrameAnalyzer.HopSamples * 2) - 1];
        var features = AudioFrameAnalyzer.Analyze(ToBytes(samples));

        // (2047 - 1024) / 800 + 1 = 2 フレーム。
        Assert.Equal(2, features.FrameCount);
        Assert.Equal(0, features.FrameStartSamples[0]);
        Assert.Equal(AudioFrameAnalyzer.HopSamples, features.FrameStartSamples[1]);
    }

    [Fact]
    public void Analyze_窓より短い入力は空を返す()
    {
        var features = AudioFrameAnalyzer.Analyze(new byte[(AudioFrameAnalyzer.WindowSamples - 1) * 2]);

        Assert.Equal(0, features.FrameCount);
        Assert.Empty(features.RmsDb);
    }

    [Fact]
    public void Analyze_帯域配列はフレーム数かける6()
    {
        var features = DominantFeaturesOfTone(440);
        Assert.Equal(features.FrameCount * AudioFrameAnalyzer.BandCount, features.BandEnergyDb.Length);
        Assert.Equal(BaseSignalAudio.BandCount, AudioFrameAnalyzer.BandCount);
    }

    [Fact]
    public void Fft_既知の周波数が既知のビンに出る()
    {
        // 32 点 FFT で 4 ビンの余弦波。実部のピークが 4 と 28（対称）に出る。
        const int size = 32;
        var re = new double[size];
        var im = new double[size];
        for (var i = 0; i < size; i++) re[i] = Math.Cos(2.0 * Math.PI * 4 * i / size);

        AudioFrameAnalyzer.Forward(re, im);

        var magnitudes = new double[size];
        for (var bin = 0; bin < size; bin++) magnitudes[bin] = Math.Sqrt((re[bin] * re[bin]) + (im[bin] * im[bin]));
        Assert.InRange(magnitudes[4], size / 2.0 - 1e-6, size / 2.0 + 1e-6);
        Assert.InRange(magnitudes[28], size / 2.0 - 1e-6, size / 2.0 + 1e-6);
        Assert.InRange(magnitudes[0], 0.0, 1e-9);
        Assert.InRange(magnitudes[8], 0.0, 1e-9);
    }

    [Fact]
    public void Fft_インパルスは全ビンで同じ大きさになる()
    {
        const int size = 16;
        var re = new double[size];
        var im = new double[size];
        re[0] = 1.0;

        AudioFrameAnalyzer.Forward(re, im);

        for (var bin = 0; bin < size; bin++)
        {
            var magnitude = Math.Sqrt((re[bin] * re[bin]) + (im[bin] * im[bin]));
            Assert.InRange(magnitude, 1.0 - 1e-9, 1.0 + 1e-9);
        }
    }

    [Fact]
    public void Fft_2のべき乗以外は例外()
    {
        Assert.Throws<ArgumentException>(() => AudioFrameAnalyzer.Forward(new double[12], new double[12]));
    }

    // ---- 補助 ----

    private static int DominantBandOfToneCore(double frequency)
    {
        var features = DominantFeaturesOfTone(frequency);
        return DominantBand(features, 1);
    }

    /// <summary>
    /// 指定周波数の正弦波 1 秒を解析する。<b>0 番のフレームは使わない</b>。
    /// 窓はサンプル 0 から始まるので、位相 0 から立ち上がる正弦波の 0 番フレームは
    ///  Hann 窓の両端（ほぼ 0）に信号の山と谷が重なって減衰する。1 番以降は定常波そのもの。
    /// </summary>
    private static AudioFrameFeatures DominantFeaturesOfTone(double frequency)
    {
        var sampleRate = AudioFrameAnalyzer.SampleRate;
        var samples = new short[sampleRate];
        for (var i = 0; i < samples.Length; i++)
        {
            samples[i] = (short)Math.Round(16000.0 * Math.Sin(2.0 * Math.PI * frequency * i / sampleRate));
        }

        return AudioFrameAnalyzer.Analyze(ToBytes(samples));
    }

    /// <summary>1 秒の正弦波のうち、定常に達したフレーム番号（0 番は窓端の減衰を受ける）。</summary>
    private const int SteadyFrame = 1;

    private static int DominantBand(AudioFrameFeatures features, int frame)
    {
        var best = 0;
        var bestValue = float.MinValue;
        for (var band = 0; band < AudioFrameAnalyzer.BandCount; band++)
        {
            var value = features.BandEnergyDb[(frame * AudioFrameAnalyzer.BandCount) + band];
            if (value > bestValue)
            {
                bestValue = value;
                best = band;
            }
        }

        return best;
    }

    private static byte[] ToBytes(short[] samples)
    {
        var bytes = new byte[samples.Length * 2];
        for (var i = 0; i < samples.Length; i++)
        {
            bytes[i * 2] = (byte)(samples[i] & 0xFF);
            bytes[(i * 2) + 1] = (byte)((samples[i] >> 8) & 0xFF);
        }

        return bytes;
    }
}
