using ClipTrim.Media.Imaging;
using Xunit;

namespace ClipTrim.Media.Tests;

public sealed class WaveformUnitTests
{
    [Fact]
    public void BuildPeaks_バケットごとの最大振幅を返す()
    {
        // 4 サンプルを 2 バケットに分ける。前半は振幅 1000、後半は 32767。
        var raw = new byte[8];
        WriteSample(raw, 0, 1000);
        WriteSample(raw, 1, -500);
        WriteSample(raw, 2, 32767);
        WriteSample(raw, 3, -32768);

        var data = FfmpegWaveformService.BuildPeaks(raw, 2);
        Assert.NotNull(data);
        Assert.Equal(2, data!.BucketCount);
        Assert.Equal(1000f / 32768f, data.Peaks[0]);
        Assert.Equal(1f, data.Peaks[1]);
    }

    [Fact]
    public void BuildPeaks_空や不正な引数ではnull()
    {
        Assert.Null(FfmpegWaveformService.BuildPeaks(Array.Empty<byte>(), 10));
        Assert.Null(FfmpegWaveformService.BuildPeaks(new byte[] { 1 }, 10));
        var raw = new byte[4];
        Assert.Null(FfmpegWaveformService.BuildPeaks(raw, 0));
    }

    [Fact]
    public void BuildPeaks_バケット数がサンプル数より多くても落ちない()
    {
        var raw = new byte[4];
        WriteSample(raw, 0, 1234);
        WriteSample(raw, 1, 5678);

        var data = FfmpegWaveformService.BuildPeaks(raw, 100);
        Assert.NotNull(data);
        Assert.Equal(100, data!.BucketCount);
        // サンプル数 < バケット数 のときは 1 サンプル = 1 バケットとして先頭から詰める。
        Assert.Equal(1234f / 32768f, data.Peaks[0]);
        Assert.Equal(5678f / 32768f, data.Peaks[1]);
        Assert.Equal(0f, data.Peaks[2]);
    }

    private static void WriteSample(byte[] target, int index, short value)
    {
        target[index * 2] = (byte)(value & 0xFF);
        target[(index * 2) + 1] = (byte)((value >> 8) & 0xFF);
    }
}
