using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 実素材の索引（42,976 映像パケット、172 の安全境界、8,394 音声パケット）を模した Fake。
/// 構築に要する時間を <see cref="BuildDelay"/> で再現し、索引完成までの UI を確認できるようにする。
/// </summary>
public sealed class FakePacketIndexer : IPacketIndexer
{
    public const int VideoFrameCount = 42976;

    public const int FramesPerGop = 250;

    public const int AudioPacketSamples = 1024;

    public const int AudioPacketCount = 8394;

    /// <summary>映像1フレームの tick（1/15360 で 64 tick = 4.1667ms）。</summary>
    public const long FrameTicks = 64;

    public TimeSpan BuildDelay { get; set; } = TimeSpan.FromMilliseconds(1200);

    public async Task<PacketIndex> BuildAsync(string path, IProgress<IndexProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        var video = BuildVideoTrack();
        var audio = BuildAudioTrack();
        var boundaries = BuildBoundaries();

        // 実素材の索引構築と同じく、時間がかかる処理として段階的に進捗を出す。
        const int steps = 24;
        var stepDelay = TimeSpan.FromMilliseconds(Math.Max(1, BuildDelay.TotalMilliseconds / steps));
        var totalBytes = FakeMediaProbe.SampleSize;
        for (var i = 1; i <= steps; i++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            progress?.Report(new IndexProgress(
                VideoFrameCount * i / steps,
                totalBytes * i / steps,
                totalBytes));
            await Task.Delay(stepDelay, cancellationToken).ConfigureAwait(false);
        }

        var identity = FakeMediaProbe.SampleIdentity with { CanonicalPath = path };
        return new PacketIndex(identity, new[] { video, audio }, boundaries, FakeMediaProbe.SampleMovieTimeBase);
    }

    public static PacketTrack BuildVideoTrack()
    {
        var descriptor = new StreamDescriptor(
            0,
            StreamKind.Video,
            "hevc",
            "hev1",
            FakeMediaProbe.SampleVideoTimeBase,
            VideoFrameCount * FrameTicks,
            "5f3d9c1e77a0",
            null,
            null,
            null,
            "VideoHandler",
            true);

        var packets = new PacketEntry[VideoFrameCount];
        var offset = 4096L;
        for (var i = 0; i < VideoFrameCount; i++)
        {
            var isKey = i % FramesPerGop == 0;
            // 実素材の平均ビットレート（約106Mbps / 240fps）に合わせたパケット長。
            var size = isKey ? 1_180_000 : 54_000 + ((i * 2654435761L) % 8_000);
            var flags = isKey ? PacketFlags.Key : PacketFlags.None;
            packets[i] = new PacketEntry(i, i * FrameTicks, i * FrameTicks, FrameTicks, offset, (int)size, flags);
            offset += size;
        }
        return new PacketTrack(descriptor, packets);
    }

    public static PacketTrack BuildAudioTrack()
    {
        var descriptor = new StreamDescriptor(
            1,
            StreamKind.Audio,
            "aac",
            "mp4a",
            FakeMediaProbe.SampleAudioTimeBase,
            AudioPacketCount * AudioPacketSamples,
            "2b1c44d09faa",
            null,
            null,
            null,
            "SoundHandler",
            true);

        var packets = new PacketEntry[AudioPacketCount];
        var offset = 64_000_000L;
        for (var i = 0; i < AudioPacketCount; i++)
        {
            var size = 420 + (int)((i * 40503L) % 90);
            packets[i] = new PacketEntry(i, i * AudioPacketSamples, i * AudioPacketSamples, AudioPacketSamples, offset, size, PacketFlags.Key);
            offset += size;
        }
        return new PacketTrack(descriptor, packets);
    }

    /// <summary>172 個の安全境界（250 フレーム = 16000 tick 間隔）。</summary>
    public static long[] BuildBoundaries()
    {
        var list = new List<long>((VideoFrameCount / FramesPerGop) + 1);
        for (var frame = 0; frame < VideoFrameCount; frame += FramesPerGop)
        {
            list.Add(frame * FrameTicks);
        }
        return list.ToArray();
    }

    /// <summary>索引を使わずに最小限の PacketIndex を作る（ヘッドレス検証用）。</summary>
    public static PacketIndex BuildIndex(string path = FakeMediaProbe.SamplePath) =>
        new(
            FakeMediaProbe.SampleIdentity with { CanonicalPath = path },
            new[] { BuildVideoTrack(), BuildAudioTrack() },
            BuildBoundaries(),
            FakeMediaProbe.SampleMovieTimeBase);
}
