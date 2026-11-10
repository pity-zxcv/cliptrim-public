using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Index;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 索引の取得経路（CSV / JSON / 時間範囲の並行取得）が同じ索引を作ることを固定する。
/// 実素材の試験は CLIPTRIM_MEDIA_TESTS=1 のときだけ実行し、それ以外は同じ契約を小さい合成素材で検査する。
/// </summary>
public sealed class IndexContractTests
{
    private readonly ITestOutputHelper _output;

    public IndexContractTests(ITestOutputHelper output) => _output = output;

    private static FfprobePacketIndexer NewIndexer(PacketIndexFormat format, int partitions, string? cacheDirectory = null) =>
        new(new MediaToolLocator(), new FfprobeProbe(new MediaToolLocator()) { DiskCacheDirectory = cacheDirectory, EnableDiskCache = cacheDirectory is not null })
        {
            OutputFormat = format,
            ParallelPartitions = partitions,
            // 試験では小さい素材でも並行経路を通す。
            ParallelMinimumBytes = 0,
            ParallelMinimumSeconds = 0,
            EnableInMemoryReuse = false,
            EnableDiskCache = cacheDirectory is not null,
            DiskCacheDirectory = cacheDirectory,
        };

    private static void AssertIndexesEqual(PacketIndex expected, PacketIndex actual)
    {
        Assert.Equal(expected.MovieTimeBase, actual.MovieTimeBase);
        Assert.Equal(expected.SafeBoundaryPts, actual.SafeBoundaryPts);
        Assert.Equal(expected.Tracks.Count, actual.Tracks.Count);
        for (var trackIndex = 0; trackIndex < expected.Tracks.Count; trackIndex++)
        {
            var left = expected.Tracks[trackIndex];
            var right = actual.Tracks[trackIndex];
            Assert.Equal(left.Descriptor.Index, right.Descriptor.Index);
            Assert.Equal(left.Descriptor.CodecName, right.Descriptor.CodecName);
            Assert.Equal(left.Descriptor.TimeBase, right.Descriptor.TimeBase);
            Assert.Equal(left.Count, right.Count);
            for (var i = 0; i < left.Count; i++)
            {
                Assert.Equal(left.Packets[i], right.Packets[i]);
            }
        }
    }

    [Fact]
    public async Task Index_CSVとJSONと並行取得が同じ索引になる()
    {
        var path = await MediaFixtures.GetAsync();
        if (path is null)
        {
            _output.WriteLine("SKIP: 合成素材を作れません（ffmpeg / libx265）");
            return;
        }

        var json = await NewIndexer(PacketIndexFormat.Json, 1).BuildDetailedAsync(path);
        var csv = await NewIndexer(PacketIndexFormat.Csv, 1).BuildDetailedAsync(path);
        var parallel2 = await NewIndexer(PacketIndexFormat.Csv, 2).BuildDetailedAsync(path);
        var parallel4 = await NewIndexer(PacketIndexFormat.Csv, 4).BuildDetailedAsync(path);

        _output.WriteLine($"json packets={json.PacketsRead} csv packets={csv.PacketsRead} parallel2={parallel2.PacketsRead} parallel4={parallel4.PacketsRead}");
        _output.WriteLine($"boundaries json={json.Index.SafeBoundaryPts.Count} csv={csv.Index.SafeBoundaryPts.Count} parallel4={parallel4.Index.SafeBoundaryPts.Count}");
        _output.WriteLine($"movieTimeBase json={json.Index.MovieTimeBase} csv={csv.Index.MovieTimeBase}");

        AssertIndexesEqual(json.Index, csv.Index);
        AssertIndexesEqual(json.Index, parallel2.Index);
        AssertIndexesEqual(json.Index, parallel4.Index);

        Assert.Equal(json.PacketsRead, csv.PacketsRead);
        Assert.Equal(json.PacketPayloadBytes, csv.PacketPayloadBytes);
        Assert.Equal(json.Diagnostics.Count, csv.Diagnostics.Count);
        Assert.Equal(json.Eligibility.IsSupported, csv.Eligibility.IsSupported);
        Assert.Equal(json.Index.Video.Count, parallel4.Index.Video.Count);
        Assert.True(json.Index.SafeBoundaryPts.Count > 1, "キーフレームが 2 個以上の素材で確認する必要があります。");

        // AAC priming の先頭パケットは負の PTS を持つ（本 fixture では -1024）。分割取得でも欠けないこと。
        var audio = json.Index.AudioTracks.FirstOrDefault();
        if (audio is not null && audio.Count > 0 && audio.Packets[0].Pts < 0)
        {
            _output.WriteLine($"audio first pts={audio.Packets[0].Pts}");
            Assert.Equal(audio.Packets[0], csv.Index.AudioTracks[0].Packets[0]);
            Assert.Equal(audio.Packets[0], parallel2.Index.AudioTracks[0].Packets[0]);
            Assert.Equal(audio.Packets[0], parallel4.Index.AudioTracks[0].Packets[0]);
            Assert.Equal(audio.Count, parallel4.Index.AudioTracks[0].Count);
        }
    }

    [Fact]
    public async Task Index_進捗は単調に増え最後は総量へ近づく()
    {
        var path = await MediaFixtures.GetAsync();
        if (path is null)
        {
            _output.WriteLine("SKIP: 合成素材を作れません");
            return;
        }

        var reports = new List<IndexProgress>();
        var progress = new SynchronousProgress(reports.Add);
        await NewIndexer(PacketIndexFormat.Csv, 2).BuildDetailedAsync(path, progress);

        Assert.NotEmpty(reports);
        var previous = -1L;
        foreach (var report in reports)
        {
            Assert.True(report.BytesRead >= previous, $"進捗の BytesRead が減りました（{previous} → {report.BytesRead}）。");
            Assert.InRange(report.Fraction, 0d, 1d);
            previous = report.BytesRead;
        }

        var last = reports[^1];
        _output.WriteLine($"reports={reports.Count} last packets={last.PacketsRead} fraction={last.Fraction:0.000}");
        Assert.True(last.PacketsRead > 0);
        Assert.True(last.Fraction > 0.9, $"最終的な進捗が {last.Fraction:0.000} しかありません。");
    }

    [Fact]
    public async Task Index_キャンセルすると例外になり次の構築は成功する()
    {
        if (!MediaTestEnvironment.CanRunSample(out var reason))
        {
            _output.WriteLine("SKIP: " + reason);
            return;
        }

        using var cancellation = new CancellationTokenSource();
        var indexer = NewIndexer(PacketIndexFormat.Csv, 4);
        cancellation.CancelAfter(TimeSpan.FromMilliseconds(80));
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => indexer.BuildDetailedAsync(MediaTestEnvironment.SamplePath, null, cancellation.Token));

        // 中止の後に同じ実装で作り直せる（パイプや子プロセスが残っていない）。
        var result = await NewIndexer(PacketIndexFormat.Csv, 4).BuildDetailedAsync(MediaTestEnvironment.SamplePath);
        Assert.Equal(42976, result.Index.Video.Count);
    }

    [Fact]
    public async Task Index_ディスクキャッシュは同一内容で再利用し更新されたら作り直す()
    {
        var path = await MediaFixtures.GetAsync();
        if (path is null)
        {
            _output.WriteLine("SKIP: 合成素材を作れません");
            return;
        }

        using var cacheDirectory = new TemporaryOutputDirectory("index-cache");
        var cachePath = cacheDirectory.Combine("index");
        var log = new List<string>();

        var first = NewIndexer(PacketIndexFormat.Csv, 2, cachePath);
        first.CacheLog = log.Add;
        var cold = await first.BuildDetailedAsync(path);
        Assert.False(cold.FromCache);
        Assert.False(cold.FromDiskCache);
        Assert.Contains(log, message => message.Contains("ミス", StringComparison.Ordinal));

        var cacheFiles = Directory.GetFiles(cachePath);
        _output.WriteLine($"cache files={string.Join(", ", cacheFiles.Select(Path.GetFileName))}");
        Assert.Contains(cacheFiles, name => name.EndsWith(".index.json", StringComparison.Ordinal));
        Assert.Contains(cacheFiles, name => name.EndsWith(".probe.json", StringComparison.Ordinal));

        // 別インスタンス（再起動相当）でも同じ索引を返す。
        var secondLog = new List<string>();
        var second = NewIndexer(PacketIndexFormat.Csv, 2, cachePath);
        second.CacheLog = secondLog.Add;
        var warm = await second.BuildDetailedAsync(path);
        Assert.True(warm.FromDiskCache, "ディスクキャッシュが使われていません: " + string.Join(" / ", secondLog));
        Assert.Contains(secondLog, message => message.Contains("ヒット", StringComparison.Ordinal));
        AssertIndexesEqual(cold.Index, warm.Index);
        Assert.Equal(cold.PacketsRead, warm.PacketsRead);
        Assert.Equal(cold.Eligibility.IsSupported, warm.Eligibility.IsSupported);
        Assert.Equal(cold.Index.SafeBoundaryPts, warm.Index.SafeBoundaryPts);

        // 壊れたキャッシュは例外にせず作り直す。
        foreach (var file in cacheFiles.Where(name => name.EndsWith(".index.json", StringComparison.Ordinal)))
        {
            await File.WriteAllTextAsync(file, "{ this is not valid json");
        }

        var thirdLog = new List<string>();
        var third = NewIndexer(PacketIndexFormat.Csv, 2, cachePath);
        third.CacheLog = thirdLog.Add;
        var rebuilt = await third.BuildDetailedAsync(path);
        Assert.False(rebuilt.FromDiskCache);
        AssertIndexesEqual(cold.Index, rebuilt.Index);
        _output.WriteLine("rebuilt after corrupt cache: " + string.Join(" / ", thirdLog));

        // 同じ内容のコピーは別ファイル（別 ID）なので、キャッシュは共有されない。
        var copyPath = Path.Combine(Path.GetTempPath(), "cliptrim-index-copy-" + Guid.NewGuid().ToString("N") + ".mp4");
        try
        {
            Assert.NotNull(await MediaFixtures.CreateCopyAsync(copyPath));
        }
        catch (IOException)
        {
            copyPath = string.Empty;
        }

        if (copyPath.Length > 0 && File.Exists(copyPath))
        {
            var copy = await NewIndexer(PacketIndexFormat.Csv, 2, cachePath).BuildDetailedAsync(copyPath);
            Assert.False(copy.FromDiskCache);
            AssertIndexesEqual(cold.Index, copy.Index);
            File.Delete(copyPath);
        }

        // 更新時刻が変わったら（内容が同じでも）別の索引として作り直す。
        var originalTicks = File.GetLastWriteTimeUtc(path);
        File.SetLastWriteTimeUtc(path, originalTicks.AddSeconds(2));
        var fourthLog = new List<string>();
        var fourth = NewIndexer(PacketIndexFormat.Csv, 2, cachePath);
        fourth.CacheLog = fourthLog.Add;
        var afterTouch = await fourth.BuildDetailedAsync(path);
        Assert.False(afterTouch.FromDiskCache, "更新時刻が変わったのに古いキャッシュを使いました。");
        File.SetLastWriteTimeUtc(path, originalTicks);
    }

    [Fact]
    public void Indexer_既定はCSVでJSON経路と並行分割を切り替えられる()
    {
        var indexer = new FfprobePacketIndexer();
        Assert.Equal(PacketIndexFormat.Csv, indexer.OutputFormat);
        Assert.True(indexer.EnableDiskCache, "ディスクキャッシュは既定で有効です。");
        Assert.True(indexer.ParallelPartitions > 1, "並行取得は既定で有効です。");

        indexer.OutputFormat = PacketIndexFormat.Json;
        Assert.Equal(PacketIndexFormat.Json, indexer.OutputFormat);

        indexer.ParallelPartitions = 1;
        Assert.Equal(1, indexer.ParallelPartitions);
    }

    [Fact]
    public void CsvReader_列数が想定と違えば例外にする()
    {
        var reader = new PacketCsvStreamReader();
        var payload = Encoding.ASCII.GetBytes("0,0,0,64,100,44,K__\n0,64\n");
        payload.CopyTo(reader.GetWriteMemory(payload.Length));
        reader.Advance(payload.Length);

        var drafts = new List<PacketDraft>();
        var exception = Assert.Throws<MediaToolException>(() => reader.Parse(true, drafts.Add));
        _output.WriteLine(exception.Message);
        Assert.Single(drafts);
    }

    [Fact]
    public void CsvReader_正しい行をパケットへ変換する()
    {
        var reader = new PacketCsvStreamReader();
        var payload = Encoding.ASCII.GetBytes("1,1024,1024,1024,444,471592,KD_\n0,,5,64,10,40,\r\n");
        var memory = reader.GetWriteMemory(payload.Length);
        payload.CopyTo(memory);
        reader.Advance(payload.Length);

        var drafts = new List<PacketDraft>();
        reader.Parse(true, drafts.Add);

        Assert.Equal(2, drafts.Count);
        Assert.Equal(1, drafts[0].StreamIndex);
        Assert.True(drafts[0].HasStreamIndex);
        Assert.Equal(1024, drafts[0].Pts);
        Assert.Equal(1024, drafts[0].Dts);
        Assert.Equal(1024, drafts[0].Duration);
        Assert.Equal(444, drafts[0].Size);
        Assert.Equal(471592, drafts[0].Position);
        Assert.Equal(PacketFlags.Key | PacketFlags.Discard, drafts[0].Flags);

        Assert.Equal(0, drafts[1].StreamIndex);
        Assert.Null(drafts[1].Pts);
        Assert.Equal(5, drafts[1].Dts);
        Assert.Equal(64, drafts[1].Duration);
        Assert.Equal(10, drafts[1].Size);
        Assert.Equal(40, drafts[1].Position);
        Assert.Equal(PacketFlags.None, drafts[1].Flags);
    }

    [Fact]
    public void CsvReader_side_dataの追加列を読み飛ばす()
    {
        // 実測した ffprobe の出力そのまま（AAC priming の side data が 5 列追加される）。
        var reader = new PacketCsvStreamReader();
        var payload = Encoding.ASCII.GetBytes(
            "1,-1024,-1024,1024,288,44,KD_,Skip Samples,1024,0,0,0\n0,0,0,64,2976,332,K__\n");
        payload.CopyTo(reader.GetWriteMemory(payload.Length));
        reader.Advance(payload.Length);

        var drafts = new List<PacketDraft>();
        reader.Parse(true, drafts.Add);

        Assert.Equal(2, drafts.Count);
        Assert.Equal(1, drafts[0].StreamIndex);
        Assert.Equal(-1024, drafts[0].Pts);
        Assert.Equal(-1024, drafts[0].Dts);
        Assert.Equal(1024, drafts[0].Duration);
        Assert.Equal(288, drafts[0].Size);
        Assert.Equal(44, drafts[0].Position);
        Assert.Equal(PacketFlags.Key | PacketFlags.Discard, drafts[0].Flags);
        Assert.Equal(0, drafts[1].StreamIndex);
        Assert.Equal(2976, drafts[1].Size);
        Assert.Equal(PacketFlags.Key, drafts[1].Flags);
    }

    [Fact]
    public void CsvReader_引用符の中のカンマと改行で列が壊れない()
    {
        // 8 列目以降は side data。引用符の中にカンマや改行があっても先頭 7 列はそのまま読める。
        var reader = new PacketCsvStreamReader();
        var text = "0,0,0,64,100,44,K__,\"a,b\n c\"\n0,64,64,64,200,144,___\n";
        var payload = Encoding.ASCII.GetBytes(text);
        payload.CopyTo(reader.GetWriteMemory(payload.Length));
        reader.Advance(payload.Length);

        var drafts = new List<PacketDraft>();
        reader.Parse(true, drafts.Add);

        Assert.Equal(2, drafts.Count);
        Assert.Equal(0, drafts[0].StreamIndex);
        Assert.Equal(100, drafts[0].Size);
        Assert.Equal(0, drafts[1].StreamIndex);
        Assert.Equal(200, drafts[1].Size);
    }

    [Fact]
    public async Task Probe_ディスクキャッシュから同じ解析結果と適格性になる()
    {
        var path = await MediaFixtures.GetAsync();
        if (path is null)
        {
            _output.WriteLine("SKIP: 合成素材を作れません");
            return;
        }

        using var cacheDirectory = new TemporaryOutputDirectory("probe-cache");
        var cachePath = cacheDirectory.Combine("index");

        var liveLog = new List<string>();
        var live = new FfprobeProbe { DiskCacheDirectory = cachePath, CacheLog = liveLog.Add };
        var liveOutcome = await live.ProbeDocumentAsync(path);
        Assert.Contains(liveLog, message => message.Contains("ミス", StringComparison.Ordinal));

        var cachedLog = new List<string>();
        var cached = new FfprobeProbe { DiskCacheDirectory = cachePath, CacheLog = cachedLog.Add };
        var cachedOutcome = await cached.ProbeDocumentAsync(path);
        Assert.Contains(cachedLog, message => message.Contains("ヒット", StringComparison.Ordinal));

        Assert.Equal(liveOutcome.Result.Streams.Count, cachedOutcome.Result.Streams.Count);
        for (var i = 0; i < liveOutcome.Result.Streams.Count; i++)
        {
            var left = liveOutcome.Result.Streams[i];
            var right = cachedOutcome.Result.Streams[i];
            Assert.Equal(left.Index, right.Index);
            Assert.Equal(left.Kind, right.Kind);
            Assert.Equal(left.CodecName, right.CodecName);
            Assert.Equal(left.TimeBase, right.TimeBase);
            Assert.Equal(left.CodecConfigHash, right.CodecConfigHash);
            Assert.Equal(left.Video?.Width, right.Video?.Width);
            Assert.Equal(left.Video?.HasBFrames, right.Video?.HasBFrames);
            Assert.Equal(left.Audio?.SampleRate, right.Audio?.SampleRate);
        }

        Assert.Equal(liveOutcome.Result.MovieTimeBase, cachedOutcome.Result.MovieTimeBase);
        Assert.Equal(liveOutcome.Result.Eligibility.IsSupported, cachedOutcome.Result.Eligibility.IsSupported);
        Assert.Equal(
            liveOutcome.Result.Eligibility.Issues.Select(issue => (issue.Severity, issue.Code)),
            cachedOutcome.Result.Eligibility.Issues.Select(issue => (issue.Severity, issue.Code)));
        Assert.Equal(liveOutcome.Result.ToolName, cachedOutcome.Result.ToolName);
        Assert.Equal(liveOutcome.Result.ToolVersion, cachedOutcome.Result.ToolVersion);
        Assert.Equal(liveOutcome.Document.Streams.Count, cachedOutcome.Document.Streams.Count);
    }

    private sealed class SynchronousProgress : IProgress<IndexProgress>
    {
        private readonly Action<IndexProgress> _report;

        public SynchronousProgress(Action<IndexProgress> report) => _report = report;

        public void Report(IndexProgress value) => _report(value);
    }
}