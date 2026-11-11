using ClipTrim.Core;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 実素材（D:\obs\Replay 2026-11-07 15-13-25.mp4）の数値に合わせた合成索引。実ファイルは読まない。
/// 映像 time_base 1/15360、1フレーム64 tick、安全境界間隔16000 tick（250フレーム）、42976フレーム、172境界。
/// 音声 AAC-LC 48kHz、1 access unit 1024 サンプル、time_base 1/48000。movie timescale 1/384000。
/// </summary>
internal static class TestMedia
{
    public const long VideoTicksPerSecond = 15360;
    public const long FrameDuration = 64;
    public const long BoundaryInterval = 16000;
    public const int RealFrameCount = 42976;
    public const int RealBoundaryCount = 172;
    public const int AudioSampleRate = 48000;
    public const int AudioUnitSamples = 1024;
    public const int RealAudioUnitCount = 8394;

    public static readonly TimeBase VideoTimeBase = new(1, 15360);
    public static readonly TimeBase AudioTimeBase = new(1, 48000);
    public static readonly TimeBase MovieTimeBase = new(1, 384000);

    /// <summary>実素材の10.20秒・20.10秒を映像 tick にした値。</summary>
    public const long RequestedInPts = 156672;   // 10.20s * 15360
    public const long RequestedOutPts = 308736;  // 20.10s * 15360

    /// <summary>仕様の fixture: Sin = 144000 (9.375s)、Sout = 320000 (20.833333...s)、2750フレーム。</summary>
    public const long ExpectedStartPts = 144000;
    public const long ExpectedEndPts = 320000;
    public const int ExpectedFrameCount = 2750;

    private static readonly Lazy<PacketIndex> RealIndex = new(() => Create(
        RealBoundaries(),
        RealFrameCount,
        videoPacketBytes: 55_000,
        audioTrackCount: 1,
        audioPacketBytes: 420));

    /// <summary>実素材と同じ形の索引。</summary>
    public static PacketIndex Real => RealIndex.Value;

    public static long[] RealBoundaries()
    {
        var boundaries = new long[RealBoundaryCount];
        for (var i = 0; i < RealBoundaryCount; i++) boundaries[i] = i * BoundaryInterval;
        return boundaries;
    }

    /// <summary>
    /// 小さい索引。境界 0,16000,...,80000、1300フレーム（映像終端 83200）。
    /// 最後の GOP は 80000〜83200 の 50 フレーム。
    /// </summary>
    public static PacketIndex Small(long videoPacketBytes = 1_000, int audioTrackCount = 1, long audioPacketBytes = 400) =>
        Create(
            new long[] { 0, 16000, 32000, 48000, 64000, 80000 },
            1300,
            videoPacketBytes,
            audioTrackCount,
            audioPacketBytes);

    public static PacketIndex Create(
        IReadOnlyList<long> boundaries,
        int videoFrameCount,
        long videoPacketBytes = 1_000,
        int audioTrackCount = 1,
        long audioPacketBytes = 400)
    {
        var boundarySet = new HashSet<long>(boundaries);
        var videoPackets = new PacketEntry[videoFrameCount];
        for (var i = 0; i < videoFrameCount; i++)
        {
            var pts = i * FrameDuration;
            var flags = boundarySet.Contains(pts) ? PacketFlags.Key : PacketFlags.None;
            videoPackets[i] = new PacketEntry(i, pts, pts, FrameDuration, i * videoPacketBytes, (int)videoPacketBytes, flags);
        }

        var videoEnd = videoFrameCount * FrameDuration;
        var videoDescriptor = new StreamDescriptor(
            Index: 0,
            Kind: StreamKind.Video,
            CodecName: "hevc",
            CodecTag: "hev1",
            TimeBase: VideoTimeBase,
            DurationTicks: videoEnd,
            CodecConfigHash: "sha256:video",
            Video: new VideoStreamInfo(2560, 1440, 2560, 1440, "yuv420p", "Main", 153, "tv", "bt709", "bt709", "bt709", "1:1", "16:9", false, "240/1", 1234),
            Audio: null,
            Language: null,
            HandlerName: "VideoHandler",
            IsDefault: true);

        var tracks = new List<PacketTrack> { new(videoDescriptor, videoPackets) };

        var audioEnd = MediaMath.Rescale(videoEnd, VideoTimeBase, AudioTimeBase);
        for (var trackIndex = 0; trackIndex < audioTrackCount; trackIndex++)
        {
            var audioPackets = new List<PacketEntry>();
            for (var ordinal = 0; ordinal * AudioUnitSamples < audioEnd; ordinal++)
            {
                var pts = (long)ordinal * AudioUnitSamples;
                audioPackets.Add(new PacketEntry(ordinal, pts, pts, AudioUnitSamples, ordinal * audioPacketBytes, (int)audioPacketBytes, PacketFlags.Key));
            }

            var streamIndex = 1 + trackIndex;
            var audioDescriptor = new StreamDescriptor(
                Index: streamIndex,
                Kind: StreamKind.Audio,
                CodecName: "aac",
                CodecTag: "mp4a",
                TimeBase: AudioTimeBase,
                DurationTicks: audioEnd,
                CodecConfigHash: "sha256:audio" + trackIndex,
                Video: null,
                Audio: new AudioStreamInfo(AudioSampleRate, 2, "stereo", "LC", null),
                Language: "und",
                HandlerName: "SoundHandler",
                IsDefault: trackIndex == 0);
            tracks.Add(new PacketTrack(audioDescriptor, audioPackets));
        }

        return new PacketIndex(Source(), tracks, boundaries, MovieTimeBase);
    }

    public static SourceIdentity Source() => new(
        @"D:\obs\Replay 2026-11-07 15-13-25.mp4",
        "volume-serial",
        "file-id",
        2_378_388_311,
        DateTimeOffset.Parse("2026-11-07T15:15:43+09:00", System.Globalization.CultureInfo.InvariantCulture),
        DateTimeOffset.Parse("2026-11-10T12:00:00+09:00", System.Globalization.CultureInfo.InvariantCulture),
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff");

    /// <summary>秒（10進）から映像 tick へ。テストの期待値を厳密に書くために使う。</summary>
    public static long VideoTicks(decimal seconds) => (long)(seconds * VideoTicksPerSecond);

    /// <summary>境界のない索引。</summary>
    public static PacketIndex WithoutBoundaries() => Create(Array.Empty<long>(), 1300);

    /// <summary>
    /// 分子が 1 でない time_base（例 1001/30000）を持つ索引。
    /// 映像は 1 フレーム = <paramref name="videoFrameDuration"/> tick、音声は 1 access unit = 1024 サンプル。
    /// </summary>
    public static PacketIndex WithTimeBases(
        TimeBase videoTimeBase,
        TimeBase audioTimeBase,
        int videoFrameCount = 300,
        long videoFrameDuration = 1,
        int audioUnitCount = 200)
    {
        var videoPackets = new PacketEntry[videoFrameCount];
        for (var i = 0; i < videoFrameCount; i++)
        {
            var pts = i * videoFrameDuration;
            videoPackets[i] = new PacketEntry(i, pts, pts, videoFrameDuration, i * 1000, 1000, PacketFlags.Key);
        }

        var videoEnd = videoFrameCount * videoFrameDuration;
        var videoDescriptor = new StreamDescriptor(
            Index: 0, Kind: StreamKind.Video, CodecName: "hevc", CodecTag: "hev1",
            TimeBase: videoTimeBase, DurationTicks: videoEnd, CodecConfigHash: "sha256:video",
            Video: new VideoStreamInfo(2560, 1440, 2560, 1440, "yuv420p", "Main", 153, "tv", "bt709", "bt709", "bt709", "1:1", "16:9", false, "30/1", 1234),
            Audio: null, Language: null, HandlerName: "VideoHandler", IsDefault: true);

        var audioPackets = new PacketEntry[audioUnitCount];
        for (var ordinal = 0; ordinal < audioUnitCount; ordinal++)
        {
            var pts = (long)ordinal * AudioUnitSamples;
            audioPackets[ordinal] = new PacketEntry(ordinal, pts, pts, AudioUnitSamples, ordinal * 400, 400, PacketFlags.Key);
        }

        var audioDescriptor = new StreamDescriptor(
            Index: 1, Kind: StreamKind.Audio, CodecName: "aac", CodecTag: "mp4a",
            TimeBase: audioTimeBase, DurationTicks: audioUnitCount * AudioUnitSamples, CodecConfigHash: "sha256:audio",
            Video: null, Audio: new AudioStreamInfo(AudioSampleRate, 2, "stereo", "LC", null),
            Language: "und", HandlerName: "SoundHandler", IsDefault: true);

        var tracks = new List<PacketTrack> { new(videoDescriptor, videoPackets), new(audioDescriptor, audioPackets) };
        var boundaries = new List<long>();
        for (var pts = 0L; pts < videoEnd; pts += 30 * videoFrameDuration) boundaries.Add(pts);

        return new PacketIndex(Source(), tracks, boundaries, MovieTimeBase);
    }
}
