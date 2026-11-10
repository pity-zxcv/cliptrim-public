using ClipTrim.Core.Time;
using ClipTrim.Media.Probe;
using Xunit;

namespace ClipTrim.Media.Tests;

public sealed class FfprobeDocumentTests
{
    [Fact]
    public void Parse_実素材と同じ形を読める()
    {
        var document = FfprobeDocument.Parse(ProbeJson.Build());

        Assert.Equal("mov,mp4,m4a,3gp,3g2,mj2", document.Format.FormatName);
        Assert.Equal(2378388311L, document.Format.Size);
        Assert.Equal(2, document.Streams.Count);

        var video = document.PrimaryVideo;
        Assert.NotNull(video);
        Assert.Equal(0, video!.Index);
        Assert.Equal("hevc", video.CodecName);
        Assert.Equal("hev1", video.CodecTagString);
        Assert.Equal("Main", video.Profile);
        Assert.Equal(2560, video.Width);
        Assert.Equal(1440, video.Height);
        Assert.Equal("yuv420p", video.PixelFormat);
        Assert.Equal(0, video.HasBFrames);
        Assert.Equal(156, video.Level);
        Assert.Equal(119, video.ExtradataSize);
        Assert.Equal(new TimeBase(1, 15360), video.TimeBase);
        Assert.Equal(42976, video.FrameCount);
        Assert.True(video.IsDefault);
        Assert.Equal("und", video.Language);
        Assert.Equal("VideoHandler", video.HandlerName);

        var audio = document.AudioStreams[0];
        Assert.Equal(1, audio.Index);
        Assert.Equal("aac", audio.CodecName);
        Assert.Equal("LC", audio.Profile);
        Assert.Equal(48000, audio.SampleRate);
        Assert.Equal(2, audio.Channels);
        Assert.Equal("stereo", audio.ChannelLayout);
        Assert.Equal(new TimeBase(1, 48000), audio.TimeBase);
    }

    [Fact]
    public void ParseTimeBase_不正な値は例外()
    {
        Assert.Equal(new TimeBase(1, 15360), FfprobeDocument.ParseTimeBase("1/15360"));
        Assert.Throws<MediaInputException>(() => FfprobeDocument.ParseTimeBase("0/0"));
        Assert.Throws<MediaInputException>(() => FfprobeDocument.ParseTimeBase("abc"));
        Assert.Throws<MediaInputException>(() => FfprobeDocument.ParseTimeBase(null));
    }

    [Fact]
    public void ParseRational_フレームレート表記を数値にする()
    {
        Assert.Equal(240.0, FfprobeStreamInfo.ParseRational("240/1"));
        Assert.Equal(29.97, FfprobeStreamInfo.ParseRational("30000/1001")!.Value, 2);
        Assert.Null(FfprobeStreamInfo.ParseRational("0/0"));
        Assert.Null(FfprobeStreamInfo.ParseRational(null));
    }

    [Fact]
    public void ComputeMovieTimeBase_映像と音声の最小公倍数を採る()
    {
        var document = FfprobeDocument.Parse(ProbeJson.Build());
        var movieTimeBase = FfprobeProbe.ComputeMovieTimeBase(document.Streams);
        Assert.Equal(384000, movieTimeBase.Denominator);
        Assert.Equal(1, movieTimeBase.Numerator);
    }

    [Fact]
    public void ComputeCodecConfigHash_同じ入力から同じ値を返す()
    {
        var document = FfprobeDocument.Parse(ProbeJson.Build());
        var first = FfprobeProbe.ComputeCodecConfigHash(document.PrimaryVideo!);
        var second = FfprobeProbe.ComputeCodecConfigHash(document.PrimaryVideo!);
        Assert.Equal(first, second);
        Assert.Equal(64, first.Length);

        var other = FfprobeDocument.Parse(ProbeJson.Build(extradataSize: 120));
        Assert.NotEqual(first, FfprobeProbe.ComputeCodecConfigHash(other.PrimaryVideo!));
    }

    [Fact]
    public void MapStream_映像と音声をCoreの型へ移す()
    {
        var document = FfprobeDocument.Parse(ProbeJson.Build());
        var video = FfprobeProbe.MapStream(document.PrimaryVideo!);
        Assert.True(video.IsVideo);
        Assert.Equal(ClipTrim.Core.StreamKind.Video, video.Kind);
        Assert.NotNull(video.Video);
        Assert.Equal(2560, video.Video!.Width);
        Assert.Null(video.Audio);

        var audio = FfprobeProbe.MapStream(document.AudioStreams[0]);
        Assert.True(audio.IsAudio);
        Assert.NotNull(audio.Audio);
        Assert.Equal(48000, audio.Audio!.SampleRate);
    }
}
