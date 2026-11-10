using ClipTrim.Media.Imaging;
using Xunit;

namespace ClipTrim.Media.Tests;

public sealed class ThumbnailParsingTests
{
    private const string RealLine =
        "[Parsed_showinfo_1 @ 00000136721af080] n:   0 pts: 144000 pts_time:9.375   duration:     64 duration_time:0.00416667 fmt:bgra cl:unspecified sar:1/1 s:160x90 i:P iskey:1 type:I checksum:E7CFF2B9 plane_checksum:[E7CFF2B9] mean:[160] stdev:[69.9]";

    [Fact]
    public void ParseShowInfo_実素材の出力からptsと寸法を読む()
    {
        var parsed = FfmpegThumbnailService.ParseShowInfo(RealLine + "\r\n");
        Assert.Equal(9.375, parsed.Seconds);
        Assert.Equal(160, parsed.Width);
        Assert.Equal(90, parsed.Height);
    }

    [Fact]
    public void ParseShowInfo_先頭フレームだけを見る()
    {
        const string second =
            "[Parsed_showinfo_1 @ 0x1] n:   1 pts: 144064 pts_time:9.379167 duration: 64 duration_time:0.00416667 fmt:bgra s:160x90 i:P";
        var parsed = FfmpegThumbnailService.ParseShowInfo(RealLine + "\r\n" + second + "\r\n");
        Assert.Equal(9.375, parsed.Seconds);
    }

    [Fact]
    public void ParseShowInfo_空や無関係な行では0を返す()
    {
        var empty = FfmpegThumbnailService.ParseShowInfo(string.Empty);
        Assert.Null(empty.Seconds);
        Assert.Equal(0, empty.Width);

        var unrelated = FfmpegThumbnailService.ParseShowInfo("[out#0/rawvideo @ 0x1] video:56KiB audio:0KiB");
        Assert.Null(unrelated.Seconds);
    }

    [Fact]
    public void ParseShowInfo_pts_timeだけあって寸法が無い場合もptsを返す()
    {
        const string line = "[Parsed_showinfo_1 @ 0x1] n:0 pts: 0 pts_time:0 duration: 64";
        var parsed = FfmpegThumbnailService.ParseShowInfo(line);
        Assert.Equal(0.0, parsed.Seconds);
        Assert.Equal(0, parsed.Width);
    }
}
