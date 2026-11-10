using ClipTrim.Media.Index;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

/// <summary>実素材での probe / index の実測。CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。</summary>
[Collection(MediaIntegrationCollection.Name)]
public sealed class SmokeTests
{
    private readonly ITestOutputHelper _output;

    public SmokeTests(ITestOutputHelper output) => _output = output;

    [Fact]
    public async Task Probe_実素材の基本情報を読める()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var probe = new FfprobeProbe();
        var started = System.Diagnostics.Stopwatch.StartNew();
        var outcome = await probe.ProbeDocumentAsync(MediaTestEnvironment.SamplePath);
        started.Stop();

        var result = outcome.Result;
        _output.WriteLine($"probe_ms={started.ElapsedMilliseconds}");
        _output.WriteLine($"tool={result.ToolName} {result.ToolVersion}");
        _output.WriteLine($"path={result.Path}");
        _output.WriteLine($"size={result.Identity.Size} volume={result.Identity.VolumeSerial} fileId={result.Identity.FileId}");
        _output.WriteLine($"mtime={result.Identity.LastWriteTime:O} sha256='{result.Identity.Sha256}'");
        _output.WriteLine($"movieTimeBase={result.MovieTimeBase}");
        _output.WriteLine($"eligibility={result.Eligibility.IsSupported} issues={result.Eligibility.Issues.Count}");
        foreach (var issue in result.Eligibility.Issues)
        {
            _output.WriteLine($"  [{issue.Severity}] {issue.Code}: {issue.Message}");
        }

        foreach (var stream in result.Streams)
        {
            _output.WriteLine($"stream {stream.Index} {stream.Kind} {stream.CodecName}/{stream.CodecTag} tb={stream.TimeBase} cfg={stream.CodecConfigHash[..12]}");
            if (stream.Video is { } v)
            {
                _output.WriteLine($"  video {v.Width}x{v.Height} {v.PixelFormat} {v.Profile} level={v.Level} bframes={v.HasBFrames} fps={v.AverageFrameRate} extra={v.ExtradataSize}");
            }

            if (stream.Audio is { } a)
            {
                _output.WriteLine($"  audio {a.SampleRate}Hz {a.Channels}ch {a.ChannelLayout} profile={a.Profile} pad={a.InitialPadding}");
            }
        }

        Assert.Equal(2, result.Streams.Count);
        Assert.Equal(384000, result.MovieTimeBase.Denominator);
        Assert.True(result.Eligibility.IsSupported, string.Join("; ", result.Eligibility.Issues.Select(i => i.Code)));
        Assert.Equal(2378388311, result.Identity.Size);
    }

    [Fact]
    public async Task Index_実素材のパケット数と境界数を一致させる()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        var indexer = new FfprobePacketIndexer();
        var started = System.Diagnostics.Stopwatch.StartNew();
        var build = await indexer.BuildDetailedAsync(MediaTestEnvironment.SamplePath);
        started.Stop();

        var index = build.Index;
        _output.WriteLine($"index_ms={started.ElapsedMilliseconds} (measured={build.Elapsed.TotalMilliseconds:0.0})");
        _output.WriteLine($"packets={build.PacketsRead} payloadBytes={build.PacketPayloadBytes}");
        _output.WriteLine($"video packets={index.Video.Count} audio packets={index.AudioTracks[0].Count}");
        _output.WriteLine($"safe boundaries={index.SafeBoundaryPts.Count}");
        _output.WriteLine($"firstVideoPacketIsKey={build.FirstVideoPacketIsKey} headFallback={build.HeadFrameBoundaryFallback}");
        _output.WriteLine($"nominalFrameDuration={index.NominalFrameDuration}");
        _output.WriteLine($"videoEnd={index.VideoEnd} audioEnd={index.AudioEnd}");
        _output.WriteLine($"movieTimeBase={index.MovieTimeBase}");
        _output.WriteLine($"eligibility={build.Eligibility.IsSupported}");
        foreach (var issue in build.Eligibility.Issues)
        {
            _output.WriteLine($"  [{issue.Severity}] {issue.Code}: {issue.Message}");
        }

        foreach (var diagnostic in build.Diagnostics) _output.WriteLine("diag: " + diagnostic);

        Assert.Equal(42976, index.Video.Count);
        Assert.Equal(8393, index.AudioTracks[0].Count);
        Assert.Equal(172, index.SafeBoundaryPts.Count);
        Assert.Equal(64, index.NominalFrameDuration);
        Assert.True(build.Eligibility.IsSupported, string.Join("; ", build.Eligibility.Blocking.Select(i => i.Code)));
        Assert.True(started.Elapsed.TotalSeconds < 5.0, $"索引に {started.Elapsed.TotalSeconds:0.00} 秒かかりました（目標 5 秒以内）");

        // 同一内容と確認できた場合の再利用。2 回目は外部プロセスを起動せずに同じ索引を返す。
        var reuseStopwatch = System.Diagnostics.Stopwatch.StartNew();
        var reused = await indexer.BuildDetailedAsync(MediaTestEnvironment.SamplePath);
        reuseStopwatch.Stop();
        _output.WriteLine($"reuse_ms={reuseStopwatch.Elapsed.TotalMilliseconds:0.00} fromCache={reused.FromCache}");
        Assert.True(reused.FromCache, "同じ内容の索引が再利用されていません。");
        Assert.Same(build.Index, reused.Index);
        Assert.True(reuseStopwatch.Elapsed < started.Elapsed, "再利用が初回より遅いのは異常です。");
    }
}
