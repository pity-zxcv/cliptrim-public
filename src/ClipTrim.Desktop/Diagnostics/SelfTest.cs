using System.Diagnostics;
using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Planning;
using ClipTrim.Desktop.Interop;
using ClipTrim.Media.Index;
using ClipTrim.Media.Playback;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;

namespace ClipTrim.Desktop.Diagnostics;

/// <summary>
/// UI を介さずに「解析 → 索引 → 再生 → シーク」を通しで確認する診断モード。
/// 実装の結合（Media と Desktop ホスト）が成立しているかを実素材で確かめるために使う。
/// </summary>
internal static class SelfTest
{
    public static async Task<int> RunAsync(string? path, IntPtr videoHostHandle, TextWriter output, CancellationToken cancellationToken)
    {
        if (string.IsNullOrWhiteSpace(path) || !File.Exists(path))
        {
            output.WriteLine("selftest: ファイルが見つかりません: " + path);
            return 2;
        }

        var locator = MediaToolLocator.CreateDefault();
        var probe = new FfprobeProbe(locator);
        var indexer = new FfprobePacketIndexer(locator);

        var sw = Stopwatch.StartNew();
        var probeResult = await probe.ProbeAsync(path, cancellationToken).ConfigureAwait(false);
        output.WriteLine($"probe: {sw.ElapsedMilliseconds} ms tool={probeResult.ToolName} {probeResult.ToolVersion} eligible={probeResult.Eligibility.IsSupported}");

        sw.Restart();
        var build = await indexer.BuildDetailedAsync(path, null, cancellationToken).ConfigureAwait(false);
        var index = build.Index;
        output.WriteLine($"index: {sw.ElapsedMilliseconds} ms packets={build.PacketsRead} video={index.Video.Count} audio={index.AudioTracks.Sum(t => t.Count)} boundaries={index.SafeBoundaryPts.Count} movieTimeBase={index.MovieTimeBase}");
        output.WriteLine($"eligibility: supported={build.Eligibility.IsSupported} blocking={build.Eligibility.Blocking.Count()}");

        var planner = new CutPlanner(index);
        var sin = planner.SnapStartPts(index.Video.TimeBase.FromSeconds(10.2));
        var sout = planner.SnapEndPts(index.Video.TimeBase.FromSeconds(20.1), index.NominalFrameDuration);
        output.WriteLine($"snap: in={sin} ({index.Video.TimeBase.ToSeconds(sin):0.######}s) out={sout} ({index.Video.TimeBase.ToSeconds(sout):0.######}s) frames={planner.CountFrames(sin, sout)}");

        // 再生: 実装が使うのと同じ mpv 埋め込み経路。
        var playback = new MpvPlaybackController(locator: locator);
        playback.AttachVideoHost(videoHostHandle);
        playback.Configure(index.Video.TimeBase, index.NominalFrameDuration);

        var positions = new List<PlaybackPosition>();
        playback.PositionChanged += (_, p) =>
        {
            lock (positions) positions.Add(p);
        };

        await playback.LoadAsync(path, sin, paused: false, cancellationToken).ConfigureAwait(false);
        await Task.Delay(TimeSpan.FromSeconds(3), cancellationToken).ConfigureAwait(false);
        var diagnostics = await playback.GetDiagnosticsAsync(cancellationToken).ConfigureAwait(false);
        await playback.SeekAsync(sout, cancellationToken).ConfigureAwait(false);
        await Task.Delay(TimeSpan.FromMilliseconds(600), cancellationToken).ConfigureAwait(false);
        await playback.PauseAsync(cancellationToken).ConfigureAwait(false);

        int positionCount;
        lock (positions) positionCount = positions.Count;
        output.WriteLine($"playback: state={playback.State} positions={positionCount} hwdec={diagnostics.HwdecCurrent} vo={diagnostics.VideoOutput} mpv={diagnostics.MpvVersion}");
        output.WriteLine($"playback: pid={playback.ProcessId} pipe={playback.PipePath}");
        await playback.DisposeAsync().ConfigureAwait(false);
        return 0;
    }
}