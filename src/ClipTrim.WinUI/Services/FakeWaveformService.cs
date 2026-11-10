using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>音声波形の Fake。無音区間と発話区間が交互に来る形を作る。</summary>
public sealed class FakeWaveformService : IWaveformService
{
    public TimeSpan Latency { get; set; } = TimeSpan.FromMilliseconds(90);

    public async Task<WaveformData?> GetAsync(string path, int buckets, CancellationToken cancellationToken = default)
    {
        if (Latency > TimeSpan.Zero) await Task.Delay(Latency, cancellationToken).ConfigureAwait(false);
        var count = Math.Clamp(buckets, 16, 8192);
        var peaks = new float[count];
        for (var i = 0; i < count; i++)
        {
            var phase = i / (double)count;
            var envelope = 0.25 + (0.75 * Math.Abs(Math.Sin(phase * 12.5)));
            var noise = 0.5 + (0.5 * Math.Sin(i * 1.7));
            peaks[i] = (float)Math.Clamp(envelope * noise, 0.02, 1.0);
        }
        return new WaveformData(peaks, count);
    }
}
