using ClipTrim.Core.Time;

namespace ClipTrim.Core;

public enum StreamKind
{
    Video = 0,
    Audio = 1,
    Other = 2,
}

public sealed record VideoStreamInfo(
    int Width,
    int Height,
    int CodedWidth,
    int CodedHeight,
    string PixelFormat,
    string Profile,
    int? Level,
    string ColorRange,
    string ColorSpace,
    string ColorTransfer,
    string ColorPrimaries,
    string SampleAspectRatio,
    string DisplayAspectRatio,
    bool HasBFrames,
    string AverageFrameRate,
    int ExtradataSize);

public sealed record AudioStreamInfo(
    int SampleRate,
    int Channels,
    string ChannelLayout,
    string Profile,
    int? InitialPadding);

/// <summary>
/// 元のトラック仕様。保存時に codec config・色・geometry・音声設定を維持する対象。
/// </summary>
public sealed record StreamDescriptor(
    int Index,
    StreamKind Kind,
    string CodecName,
    string CodecTag,
    TimeBase TimeBase,
    long? DurationTicks,
    string CodecConfigHash,
    VideoStreamInfo? Video,
    AudioStreamInfo? Audio,
    string? Language,
    string? HandlerName,
    bool IsDefault)
{
    public bool IsVideo => Kind == StreamKind.Video;

    public bool IsAudio => Kind == StreamKind.Audio;
}
