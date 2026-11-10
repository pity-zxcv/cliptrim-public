using ClipTrim.Core;
using ClipTrim.Media.Probe;
using Xunit;

namespace ClipTrim.Media.Tests;

public sealed class EligibilityValidatorTests
{
    private static EligibilityResult Validate(string json) => EligibilityValidator.Validate(FfprobeDocument.Parse(json));

    [Fact]
    public void 実素材相当の構成は受け入れる()
    {
        var result = Validate(ProbeJson.Build());
        Assert.True(result.IsSupported);
        Assert.Empty(result.Blocking);
        Assert.Contains(result.Issues, i => i.Code == EligibilityCodes.VideoRandomAccessUnverified && i.Severity == EligibilitySeverity.Info);
    }

    [Theory]
    [InlineData("matroska,webm", EligibilityCodes.ContainerUnsupported)]
    public void 未対応コンテナーはBlocking(string formatName, string expectedCode)
    {
        var result = Validate(ProbeJson.Build(formatName: formatName));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == expectedCode);
    }

    [Fact]
    public void 未対応コンテナーの理由メッセージは日本語で具体的()
    {
        var result = Validate(ProbeJson.Build(formatName: "matroska,webm"));
        var issue = Assert.Single(result.Blocking, i => i.Code == EligibilityCodes.ContainerUnsupported);
        Assert.Contains("matroska", issue.Message);
        Assert.Contains("MP4", issue.Message);
    }

    [Theory]
    [InlineData("h264", EligibilityCodes.VideoCodecUnsupported)]
    [InlineData("av1", EligibilityCodes.VideoCodecUnsupported)]
    public void 未対応の映像コーデックはBlocking(string codec, string expectedCode)
    {
        var result = Validate(ProbeJson.Build(videoCodec: codec));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == expectedCode);
    }

    [Fact]
    public void HEVC_Main10はBlocking()
    {
        var result = Validate(ProbeJson.Build(videoProfile: "Main 10", pixelFormat: "yuv420p10le"));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoProfileUnsupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoPixelFormatUnsupported);
    }

    [Fact]
    public void Bフレームがある素材はBlocking()
    {
        var result = Validate(ProbeJson.Build(hasBFrames: 2));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoBFramesUnsupported);
    }

    [Fact]
    public void HDRの伝達特性はBlocking()
    {
        var result = Validate(ProbeJson.Build(colorTransfer: "smpte2084"));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoHdrUnsupported);
    }

    [Fact]
    public void 可変フレームレートはBlocking()
    {
        var result = Validate(ProbeJson.Build(rFrameRate: "240/1", averageFrameRate: "60/1"));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoVariableFrameRate);
    }

    [Theory]
    [InlineData("vp9", EligibilityCodes.VideoCodecTagUnsupported)]
    public void 未対応のcodec_tagはBlocking(string codecTag, string expectedCode)
    {
        var result = Validate(ProbeJson.Build(videoCodecTag: codecTag));
        Assert.Contains(result.Blocking, i => i.Code == expectedCode);
    }

    [Fact]
    public void hvc1は受け入れる()
    {
        var result = Validate(ProbeJson.Build(videoCodecTag: "hvc1"));
        Assert.True(result.IsSupported);
    }

    [Fact]
    public void 複数映像はBlocking()
    {
        var result = Validate(ProbeJson.Build(videoStreamCount: 2));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoMultiple);
    }

    [Fact]
    public void 映像なしはBlocking()
    {
        var result = Validate(ProbeJson.Build(videoStreamCount: 0));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.VideoMissing);
    }

    [Fact]
    public void 音声なしは警告だけ()
    {
        var result = Validate(ProbeJson.Build(audioStreamCount: 0));
        Assert.True(result.IsSupported);
        Assert.Contains(result.Warnings, i => i.Code == EligibilityCodes.AudioMissing);
    }

    [Fact]
    public void 複数AACは警告として残す()
    {
        var result = Validate(ProbeJson.Build(audioStreamCount: 2));
        Assert.True(result.IsSupported);
        Assert.Contains(result.Warnings, i => i.Code == EligibilityCodes.AudioMultiple);
    }

    [Fact]
    public void AAC以外の音声はBlocking()
    {
        var result = Validate(ProbeJson.Build(audioCodec: "opus", audioProfile: "-"));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.AudioCodecUnsupported);
    }

    [Fact]
    public void AAC_HEはBlocking()
    {
        var result = Validate(ProbeJson.Build(audioProfile: "HE-AAC"));
        Assert.False(result.IsSupported);
        Assert.Contains(result.Blocking, i => i.Code == EligibilityCodes.AudioProfileUnsupported);
    }

    [Theory]
    [InlineData(".mp4", false)]
    [InlineData(".MP4", false)]
    [InlineData(".mkv", true)]
    public void 拡張子は警告にだけ使う(string extension, bool expectWarning)
    {
        var document = FfprobeDocument.Parse(ProbeJson.Build());
        var result = EligibilityValidator.ValidateExtension("sample" + extension, document);
        Assert.True(result.IsSupported);
        Assert.Equal(expectWarning, result.Warnings.Any(i => i.Code == EligibilityCodes.ContainerExtensionMismatch));
    }

    [Fact]
    public void Combine_すべて成立するときだけ受け入れ()
    {
        var ok = new EligibilityResult(true, Array.Empty<EligibilityIssue>());
        var blocked = new EligibilityResult(false, new[]
        {
            new EligibilityIssue("x", EligibilitySeverity.Blocking, "x"),
        });
        Assert.True(EligibilityValidator.Combine(ok, ok).IsSupported);
        Assert.False(EligibilityValidator.Combine(ok, blocked).IsSupported);
        Assert.Single(EligibilityValidator.Combine(ok, blocked).Issues);
    }
}
