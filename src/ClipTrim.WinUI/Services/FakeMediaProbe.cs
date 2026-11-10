using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// ffprobe の代わりに、実素材（Replay 2026-11-07 15-13-25.mp4）の実測値を返す Fake。
/// 画面レイアウトと状態遷移を実ファイルなしで確認するためのもの。実装が入ったら差し替える。
/// </summary>
public sealed class FakeMediaProbe : IMediaProbe
{
    public const string SamplePath = @"D:\obs\Replay 2026-11-07 15-13-25.mp4";

    public const long SampleSize = 2378388311L;

    public static readonly TimeBase SampleVideoTimeBase = new(1, 15360);

    public static readonly TimeBase SampleAudioTimeBase = new(1, 48000);

    public static readonly TimeBase SampleMovieTimeBase = new(384000, 1);

    public static readonly SourceIdentity SampleIdentity = new(
        SamplePath,
        "5854A1B2",
        "0000000000002AF7",
        SampleSize,
        new DateTimeOffset(2026, 11, 7, 15, 16, 24, TimeSpan.FromHours(9)),
        new DateTimeOffset(2026, 11, 10, 19, 0, 0, TimeSpan.FromHours(9)),
        new string('a', 64));

    public TimeSpan ProbeDelay { get; set; } = TimeSpan.FromMilliseconds(180);

    public async Task<ProbeResult> ProbeAsync(string path, CancellationToken cancellationToken = default)
    {
        if (ProbeDelay > TimeSpan.Zero) await Task.Delay(ProbeDelay, cancellationToken).ConfigureAwait(false);

        var identity = SampleIdentity with { CanonicalPath = path };
        var video = new StreamDescriptor(
            Index: 0,
            Kind: StreamKind.Video,
            CodecName: "hevc",
            CodecTag: "hev1",
            TimeBase: SampleVideoTimeBase,
            DurationTicks: 2750464,
            CodecConfigHash: "5f3d9c1e77a0",
            Video: new VideoStreamInfo(
                Width: 2560,
                Height: 1440,
                CodedWidth: 2560,
                CodedHeight: 1440,
                PixelFormat: "yuv420p",
                Profile: "Main",
                Level: 153,
                ColorRange: "tv",
                ColorSpace: "bt709",
                ColorTransfer: "bt709",
                ColorPrimaries: "bt709",
                SampleAspectRatio: "1:1",
                DisplayAspectRatio: "16:9",
                HasBFrames: false,
                AverageFrameRate: "240/1",
                ExtradataSize: 152),
            Audio: null,
            Language: null,
            HandlerName: "VideoHandler",
            IsDefault: true);

        var audio = new StreamDescriptor(
            Index: 1,
            Kind: StreamKind.Audio,
            CodecName: "aac",
            CodecTag: "mp4a",
            TimeBase: SampleAudioTimeBase,
            DurationTicks: 8595200,
            CodecConfigHash: "2b1c44d09faa",
            Video: null,
            Audio: new AudioStreamInfo(48000, 2, "stereo", "LC", 0),
            Language: "und",
            HandlerName: "SoundHandler",
            IsDefault: true);

        return new ProbeResult(
            path,
            identity,
            new[] { video, audio },
            SampleMovieTimeBase,
            EligibilityResult.Supported(),
            "ffprobe",
            "8.1.1");
    }
}
