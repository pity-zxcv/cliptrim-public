using ClipTrim.Media.Tools;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

public sealed class MediaToolLocatorTests
{
    private readonly ITestOutputHelper _output;

    public MediaToolLocatorTests(ITestOutputHelper output) => _output = output;

    [Theory]
    [InlineData("ffmpeg version 8.1.1-full_build-www.gyan.dev Copyright (c) 2000-2026 the FFmpeg developers", "8.1.1-full_build-www.gyan.dev")]
    [InlineData("ffprobe version 7.0.1 Copyright (c) 2007-2023", "7.0.1")]
    [InlineData("mpv v0.42.0-3-g902818753 Copyright (c) 2000-2026 mpv/MPlayer/mplayer2 projects", "0.42.0-3-g902818753")]
    [InlineData("mpv 0.38.0 Copyright", "0.38.0")]
    [InlineData("", "")]
    public void ParseVersion_先頭行からバージョンだけを取り出す(string output, string expected)
    {
        Assert.Equal(expected, MediaToolLocator.ParseVersion(output));
    }

    [Fact]
    public void ParseVersion_改行以降は見ない()
    {
        const string output = "ffmpeg version 8.1.1 Copyright\r\nbuilt with gcc 15.2.0";
        Assert.Equal("8.1.1", MediaToolLocator.ParseVersion(output));
    }

    [Fact]
    public void FindExecutable_この環境のffmpegとffprobeとmpvを見つける()
    {
        var locator = MediaToolLocator.CreateDefault();

        var ffmpeg = locator.FindExecutable(MediaToolKind.Ffmpeg);
        var ffprobe = locator.FindExecutable(MediaToolKind.Ffprobe);
        var mpv = locator.FindExecutable(MediaToolKind.Mpv);

        _output.WriteLine($"ffmpeg={ffmpeg}");
        _output.WriteLine($"ffprobe={ffprobe}");
        _output.WriteLine($"mpv={mpv}");

        // PATH に ffmpeg/ffprobe、Program Files に mpv がある前提の環境（本プロジェクトの実測環境）。
        Assert.NotNull(ffmpeg);
        Assert.NotNull(ffprobe);
        Assert.True(File.Exists(ffmpeg));
        Assert.True(File.Exists(ffprobe));
        if (mpv is not null) Assert.True(File.Exists(mpv));
    }

    [Fact]
    public async Task ResolveAsync_バージョン文字列まで取得する()
    {
        var locator = MediaToolLocator.CreateDefault();
        var tool = await locator.ResolveAsync(MediaToolKind.Ffprobe);
        _output.WriteLine($"ffprobe={tool.Version} source={tool.Source} path={tool.ExecutablePath}");

        Assert.Equal("ffprobe", tool.Name);
        Assert.False(string.IsNullOrWhiteSpace(tool.Version));
        Assert.Contains("8.", tool.Version);
    }

    [Fact]
    public async Task ResolveAsync_存在しないツールは日本語メッセージで例外()
    {
        var locator = new MediaToolLocator(
            applicationDirectory: Path.Combine(Path.GetTempPath(), "cliptrim-empty-" + Guid.NewGuid().ToString("N")),
            localAppDataDirectory: Path.Combine(Path.GetTempPath(), "cliptrim-empty-" + Guid.NewGuid().ToString("N")),
            pathVariable: string.Empty,
            toolsDirectoryOverride: Path.Combine(Path.GetTempPath(), "cliptrim-empty-" + Guid.NewGuid().ToString("N")));

        var exception = await Assert.ThrowsAsync<MediaToolException>(() => locator.ResolveAsync(MediaToolKind.Ffprobe));
        _output.WriteLine(exception.Message);
        Assert.Contains("ffprobe", exception.Message);
        Assert.Contains("見つかりません", exception.Message);
    }
}
