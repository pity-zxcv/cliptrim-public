using System.Diagnostics;
using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Cache;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;

namespace ClipTrim.Media.Index;

/// <summary>索引構築の結果と、判定に使った事実。</summary>
public sealed record PacketIndexBuildResult(
    PacketIndex Index,
    ProbeOutcome Probe,
    TimeSpan Elapsed,
    int PacketsRead,
    long PacketPayloadBytes,
    int NonMonotonicDtsPackets,
    int UnknownStreamPackets,
    bool FirstVideoPacketIsKey,
    bool HeadFrameBoundaryFallback,
    IReadOnlyList<string> Diagnostics,
    bool FromCache = false,
    bool FromDiskCache = false)
{
    /// <summary>索引から分かる事実を含めた総合的な適格性。</summary>
    public EligibilityResult Eligibility => EligibilityValidator.Combine(
        Probe.Result.Eligibility,
        EligibilityValidator.ValidateIndex(Index, FirstVideoPacketIsKey));
}

/// <summary>
/// ffprobe のパケット一覧から <see cref="PacketIndex"/> を構築する（<see cref="IPacketIndexer"/> の実装）。
/// <para>
/// 標準出力を逐次解析し、パケット一覧全体を文字列として保持しない。既定の出力形式は CSV
/// （<c>-of csv=p=0</c>）で、本素材では JSON の 11.97 MB に対して 2.15 MB になり、
/// ffprobe の出力書き出しとこちらの解析の両方が軽くなる。JSON 経路は
/// <see cref="OutputFormat"/> で切り替えられ、両経路の一致は試験で固定している（tests/ClipTrim.Media.Tests）。
/// </para>
/// <para>
/// 一定以上の大きさの入力では、<c>-read_intervals</c> で時間範囲を分割した ffprobe を並行に走らせて
/// 併合する（<see cref="ParallelPartitions"/>）。併合結果は位置の重複・DTS の単調性・
/// nb_frames との件数一致を検査し、1つでも想定外なら単一パスで作り直す。
/// 単一パスと完全に同じ索引になることは実素材の試験で固定している。
/// </para>
/// <para>
/// 進捗は <see cref="IProgress{IndexProgress}"/> で 2048 パケットごと、および 100ms ごとに通知する。
/// </para>
/// <para>
/// 安全境界は「映像パケットのうち ffprobe が K フラグを立てたもの」を候補集合とする。K フラグは
/// MOV/MP4 demuxer が stss（同期サンプル表）に基づいて立てる値で、HEVC では IRAP（IDR/CRA/BLA）に
/// 対応する。ただし B フレームが無い素材（本実録画は has_b_frames=0）でも、K フラグだけを
/// 独立復号可能の根拠にはしない。IRAP かどうか、VPS/SPS/PPS が直前にあるか、NAL type 20 が
/// 先頭に来るかは NAL 単位の解析で確認する必要があり、design §2 の実測（全172境界で NAL type
/// 35,32,33,34,20 を確認）もその手順で得ている。したがって本クラスが返す
/// <see cref="PacketIndex.SafeBoundaryPts"/> は「境界候補」であり、保存可否の最終判断は
/// 適格性判定と NAL 検査（Export/Verify 側）を合わせて行う。
/// </para>
/// <para>
/// 先頭フレームの扱い: 先頭の映像パケットは、K フラグが付いている場合に限り境界候補に含まれる
/// （本素材では PTS=0 のパケットに K フラグが付いており、これがそのまま先頭境界になる）。
/// K フラグが1つも無い素材では、UI が先頭に印を置けないため先頭パケットの PTS を表示用の
/// フォールバック境界として加えるが、その場合は <see cref="PacketIndexBuildResult.HeadFrameBoundaryFallback"/>
/// を真にし、<see cref="EligibilityValidator.ValidateIndex"/> が Blocking を返すので保存はできない。
/// PTS=0 が境界でない（先頭パケットの PTS が 0 以外、または先頭が非キーフレーム）素材では、
/// 0 を境界として捏造しない。捏造すると独立復号できない位置から保存を始めてしまう。
/// </para>
/// </summary>
public sealed class FfprobePacketIndexer : IPacketIndexer, IValidatedPacketIndexer
{
    /// <summary>パケット取得の読み取り単位。標準出力の受信バッファはこの大きさで回す。</summary>
    private const int ReadChunkSize = 256 * 1024;

    private const int ProgressIntervalPackets = 2048;
    private static readonly TimeSpan ProgressIntervalTime = TimeSpan.FromMilliseconds(100);

    /// <summary>パケットから取り出す列。順序は CSV 出力の列順の根拠になるので変えない。</summary>
    private const string PacketFields = "packet=stream_index,pts,dts,duration,size,pos,flags";

    /// <summary>メモリー内に保持する索引の最大件数。</summary>
    private const int MaximumCachedIndexes = 4;

    /// <summary>並行取得を既定で何分割するか。</summary>
    private const int DefaultParallelPartitions = 4;

    /// <summary>並行取得を使うと決める既定の最小ファイルサイズ。</summary>
    private const long DefaultParallelMinimumBytes = 8L * 1024 * 1024;

    /// <summary>並行取得を使うと決める既定の最小の長さ（秒）。</summary>
    private const double DefaultParallelMinimumSeconds = 5.0;

    private readonly MediaToolLocator _locator;
    private readonly FfprobeProbe _probe;
    private readonly TimeSpan _timeout;
    private readonly object _cacheLock = new();
    private readonly Dictionary<string, CacheEntry> _cache = new(StringComparer.OrdinalIgnoreCase);

    public FfprobePacketIndexer(MediaToolLocator? locator = null, FfprobeProbe? probe = null, TimeSpan? timeout = null)
    {
        _locator = locator ?? MediaToolLocator.CreateDefault();
        _probe = probe ?? new FfprobeProbe(_locator);
        _timeout = timeout ?? TimeSpan.FromMinutes(10);
    }

    /// <summary>
    /// パケット一覧の取得形式。既定は <see cref="PacketIndexFormat.Csv"/>。
    /// JSON は比較試験用に残している（出力内容は CSV 経路と完全に同じになる）。
    /// </summary>
    public PacketIndexFormat OutputFormat { get; set; } = PacketIndexFormat.Csv;

    /// <summary>
    /// パケット取得を何分割して並行実行するか。<c>1</c> で単一パスになる。既定は 4。
    /// <para>
    /// ffprobe の <c>-read_intervals</c> で時間範囲を分割し、複数プロセスで読んだ結果を
    /// ファイル位置（pos）順に併合する。併合結果は必ず検査し（位置の重複・DTS 逆行・
    /// nb_frames との件数一致）、1つでも想定外なら単一パスへ戻す。単一パスの結果と完全に
    /// 一致することは実素材の試験で固定している（tests/ClipTrim.Media.Tests）。
    /// </para>
    /// </summary>
    public int ParallelPartitions { get; set; } = DefaultParallelPartitions;

    /// <summary>
    /// 並行取得を使う最小ファイルサイズ。これ未満は単一パスにする（小さい入力ではプロセス起動の方が高い）。
    /// 試験で 0 にすると小さい素材でも並行経路を通せる。
    /// </summary>
    public long ParallelMinimumBytes { get; set; } = DefaultParallelMinimumBytes;

    /// <summary>並行取得を使う最小の長さ（秒）。試験では 0 にして小さい素材でも並行経路を通せる。</summary>
    public double ParallelMinimumSeconds { get; set; } = DefaultParallelMinimumSeconds;

    /// <summary>
    /// 索引のディスクキャッシュを使うか。既定は有効。
    /// <para>
    /// technical-spec §5 の「同一内容と分かる場合にだけ索引を再利用する」に対応する。
    /// 鍵は「ボリューム通し番号＋ファイル ID＋サイズ＋更新時刻＋ffprobe の実体＋スキーマ版」で、
    /// 1つでも変われば作り直す。置き場所は %LOCALAPPDATA%\ClipTrim\cache\index
    /// （環境変数 CLIPTRIM_DATA_DIR があればその下）。壊れたファイルは例外にせず作り直す。
    /// </para>
    /// </summary>
    public bool EnableDiskCache { get; set; } = true;

    /// <summary>索引ディスクキャッシュの置き場所。null なら既定の場所。</summary>
    public string? DiskCacheDirectory { get; set; }

    /// <summary>キャッシュのヒット・ミスを記録する先（ログ用）。null なら何もしない。</summary>
    public Action<string>? CacheLog { get; set; }

    /// <summary>
    /// 同一内容の索引をメモリー内で再利用するか。既定は有効。
    /// <para>
    /// technical-spec §5 の「同一内容と分かる場合にだけ索引を再利用する」に対応する。
    /// 判定はパスではなく、ボリューム通し番号＋ファイル ID＋サイズ＋更新時刻の一致で行う。
    /// ディスクへの永続キャッシュは Storage 側の責務（キャッシュ上限 256 MiB の管理も含む）。
    /// </para>
    /// </summary>
    public bool EnableInMemoryReuse { get; set; } = true;

    /// <summary>保持している索引を捨てる。</summary>
    public void ClearCache()
    {
        lock (_cacheLock) _cache.Clear();
    }

    public async Task<PacketIndex> BuildAsync(string path, IProgress<IndexProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        var result = await BuildDetailedAsync(path, progress, cancellationToken).ConfigureAwait(false);
        return result.Index;
    }

    public async Task<PacketIndexBuildOutcome> BuildValidatedAsync(
        string path,
        IProgress<IndexProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        var result = await BuildDetailedAsync(path, progress, cancellationToken).ConfigureAwait(false);
        return new PacketIndexBuildOutcome(result.Index, result.Eligibility);
    }

    /// <summary>索引と、判定に使った事実（先頭フレームの K フラグ、DTS 逆行数など）を返す。</summary>
    public async Task<PacketIndexBuildResult> BuildDetailedAsync(
        string path,
        IProgress<IndexProgress>? progress = null,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path)) throw new ArgumentException("パスが空です", nameof(path));
        var fullPath = Path.GetFullPath(path);
        if (!File.Exists(fullPath)) throw new MediaInputException($"ファイルが見つかりません: {fullPath}");

        var stopwatch = Stopwatch.StartNew();

        // 外部プロセスを起動する前に、同一内容の索引を再利用できないか確かめる（Win32 のファイル ID だけを見る）。
        if (EnableInMemoryReuse && TryReuse(fullPath, out var reused))
        {
            stopwatch.Stop();
            return reused with { FromCache = true, Elapsed = stopwatch.Elapsed };
        }

        var totalBytes = new FileInfo(fullPath).Length;

        // ディスクキャッシュの鍵に使う情報。ffprobe のバージョン取得（プロセス起動）は避け、
        // 実行ファイルの実体（パス・サイズ・更新時刻）で同一性を見る。
        var diskCache = EnableDiskCache ? MediaIndexCache.CreateDefault(DiskCacheDirectory) : null;
        var toolIdentity = diskCache is null ? null : MediaToolIdentity.TryRead(_locator.FindExecutable(MediaToolKind.Ffprobe));
        var fileIdentity = diskCache is null || toolIdentity is null ? null : Win32FileIdentityReader.TryRead(fullPath);

        // ヘッダー解析（probe）とパケット取得は同じ入力に対する独立した読み取りなので、ffprobe を 2 本
        // 同時に走らせて待ち時間を重ねる。probe は数十 ms で終わるため、パケット取得の裏に隠れる。
        var probeTask = _probe.ProbeDocumentAsync(fullPath, cancellationToken);

        // 同じ内容・同じ ffprobe の実体であれば、前回作った索引をそのまま使う（ffprobe を起動しない）。
        // キャッシュファイルが無いと分かっている場合は probe の完了を待たない
        // （パケット取得のプロセス起動を先に進め、待ち時間を重ねられる）。
        if (diskCache is not null && toolIdentity is not null && fileIdentity is not null)
        {
            if (diskCache.IndexCacheExists(fileIdentity, toolIdentity))
            {
                var cachedProbe = await probeTask.ConfigureAwait(false);
                if (diskCache.TryReadIndex(fileIdentity, toolIdentity, cachedProbe, out var cachedResult, out var cacheMissReason))
                {
                    stopwatch.Stop();
                    var fromDisk = cachedResult with { Elapsed = stopwatch.Elapsed };
                    CacheLog?.Invoke(
                        $"索引キャッシュ: ヒット（{cachedResult.PacketsRead} パケット、{stopwatch.Elapsed.TotalMilliseconds:0.0} ms）");
                    Remember(fullPath, fromDisk);
                    return fromDisk;
                }

                CacheLog?.Invoke("索引キャッシュ: ミス（" + (cacheMissReason ?? "内容が一致しません") + "）");

                // probe は済んでいるので、作り直しの経路ではその結果を使い回す。
                probeTask = Task.FromResult(cachedProbe);
            }
            else
            {
                CacheLog?.Invoke("索引キャッシュ: ミス（索引キャッシュがありません）");
            }
        }

        var tool = await _locator.ResolveAsync(MediaToolKind.Ffprobe, cancellationToken).ConfigureAwait(false);

        // 大きな入力では時間範囲を分割した並行取得を先に試す。検査に通らなければ単一パスで作り直す。
        if (OutputFormat == PacketIndexFormat.Csv
            && ParallelPartitions > 1
            && totalBytes >= ParallelMinimumBytes)
        {
            var parallel = await TryBuildParallelAsync(fullPath, totalBytes, tool, probeTask, progress, stopwatch, cancellationToken)
                .ConfigureAwait(false);
            if (parallel is not null)
            {
                Remember(fullPath, parallel);
                if (diskCache is not null && toolIdentity is not null && fileIdentity is not null)
                {
                    diskCache.TryWriteIndex(fileIdentity, toolIdentity, parallel, CacheLog);
                }

                return parallel;
            }
        }

        var useCsv = OutputFormat == PacketIndexFormat.Csv;
        var arguments = useCsv
            ? new[] { "-hide_banner", "-v", "error", "-show_packets", "-show_entries", PacketFields, "-of", "csv=p=0", fullPath }
            : new[] { "-hide_banner", "-v", "error", "-show_packets", "-show_entries", PacketFields, "-of", "json", fullPath };

        // パケット取得のプロセスを先に起動し、probe の完了をその裏で待つ。probe が終わった時点で
        // nb_frames が分かるため、索引のリストを最初から必要量で確保できる。
        using var process = ProcessRunner.StartProcess(ProcessRunner.CreateStartInfo(tool.ExecutablePath, arguments));
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);
        var standardErrorTask = process.StandardError.ReadToEndAsync(CancellationToken.None);

        ProbeOutcome probeOutcome;
        PacketAccumulator accumulator;
        IPacketStreamParser parser = useCsv ? new PacketCsvStreamReader() : new PacketJsonStreamReader();
        var stdout = process.StandardOutput.BaseStream;
        try
        {
            probeOutcome = await probeTask.ConfigureAwait(false);
            accumulator = new PacketAccumulator(totalBytes, progress, probeOutcome.Document);
            var isFinalBlock = false;
            try
            {
                while (!isFinalBlock)
                {
                    var memory = parser.GetWriteMemory(ReadChunkSize);
                    var read = await stdout.ReadAsync(memory[..ReadChunkSize], cancellationToken).ConfigureAwait(false);
                    if (read <= 0)
                    {
                        isFinalBlock = true;
                    }
                    else
                    {
                        parser.Advance(read);
                    }

                    parser.Parse(isFinalBlock, accumulator.Add);
                }

                await ProcessRunner.WaitOrKillAsync(process, tool.ExecutablePath, _timeout, cancellationToken).ConfigureAwait(false);
            }
            finally
            {
                if (!process.HasExited) ProcessRunner.Kill(process);
            }
        }
        catch
        {
            if (!process.HasExited) ProcessRunner.Kill(process);
            throw;
        }

        var standardError = await standardErrorTask.ConfigureAwait(false);
        if (process.ExitCode != 0)
        {
            throw new MediaToolException(
                $"パケット索引を作れませんでした（終了コード {process.ExitCode}）: {fullPath}",
                standardError);
        }

        accumulator.ReportFinal();
        stopwatch.Stop();
        var result = accumulator.CreateResult(probeOutcome, stopwatch.Elapsed);
        Remember(fullPath, result);

        if (diskCache is not null && toolIdentity is not null && fileIdentity is not null)
        {
            diskCache.TryWriteIndex(fileIdentity, toolIdentity, result, CacheLog);
            if (probeOutcome.RawJson.Length > 0)
            {
                // probe 側がキャッシュを書いていない構成（キャッシュ無効の probe を渡された場合など）でも、
                // 次回起動で probe を丸ごと省けるようにここでも保存しておく。
                diskCache.TryWriteProbe(
                    fileIdentity,
                    toolIdentity,
                    probeOutcome.RawJson,
                    probeOutcome.Result.ToolName,
                    probeOutcome.Result.ToolVersion,
                    CacheLog);
            }
        }

        return result;
    }

    /// <summary>
    /// 時間範囲を分割した並行取得。検査に通れば結果を返し、少しでも想定外なら null を返す
    /// （呼び出し側が単一パスで作り直す）。probe の失敗はここでも例外として伝わる。
    /// </summary>
    private async Task<PacketIndexBuildResult?> TryBuildParallelAsync(
        string fullPath,
        long totalBytes,
        MediaTool tool,
        Task<ProbeOutcome> probeTask,
        IProgress<IndexProgress>? progress,
        Stopwatch stopwatch,
        CancellationToken cancellationToken)
    {
        var probeOutcome = await probeTask.ConfigureAwait(false);
        if (!TryParseSeconds(probeOutcome.Document.Format.Duration, out var durationSeconds)) return null;
        if (durationSeconds < ParallelMinimumSeconds) return null;

        var partitions = Math.Clamp(ParallelPartitions, 2, 16);
        var estimatedPackets = 0;
        foreach (var stream in probeOutcome.Document.Streams)
        {
            estimatedPackets += (int)Math.Clamp(stream.FrameCount ?? 0, 0L, 4_000_000L);
        }

        var accumulator = new PacketAccumulator(totalBytes, progress, probeOutcome.Document);
        var perPartition = Math.Max(1024, (estimatedPackets / partitions) + 1024);
        var partitionTasks = new Task<List<MergedPacket>?>[partitions];
        for (var index = 0; index < partitions; index++)
        {
            var fromSeconds = durationSeconds * index / partitions;
            string interval;
            if (index == partitions - 1)
            {
                interval = FormatSeconds(fromSeconds) + "%";
            }
            else if (index == 0)
            {
                // 先頭の区間は開始を書かない（"%" + 終了）。0 秒から読むと、MP4 の AAC priming のように
                // 負の PTS を持つ先頭パケットが落ちるため。省略すると先頭から読む。
                interval = "%" + FormatSeconds(durationSeconds / partitions);
            }
            else
            {
                interval = FormatSeconds(fromSeconds) + "%" + FormatSeconds(durationSeconds * (index + 1) / partitions);
            }

            partitionTasks[index] = ReadPartitionAsync(tool.ExecutablePath, fullPath, interval, perPartition, cancellationToken);
        }

        await Task.WhenAll(partitionTasks).ConfigureAwait(false);

        var all = new List<MergedPacket>(Math.Max(estimatedPackets, 1024) + 1024);
        long partitionsPackets = 0;
        long payloadBytes = 0;
        for (var index = 0; index < partitions; index++)
        {
            var partition = await partitionTasks[index].ConfigureAwait(false);
            if (partition is null) return null;
            all.AddRange(partition);
            partitionsPackets += partition.Count;
            payloadBytes += partition.Sum(static packet => (long)packet.Size);
            accumulator.ReportProgress((int)partitionsPackets, payloadBytes);
        }

        if (!TryMergePartitions(all, probeOutcome.Document, accumulator)) return null;

        accumulator.ReportFinal();
        stopwatch.Stop();
        return accumulator.CreateResult(probeOutcome, stopwatch.Elapsed);
    }

    /// <summary>1 分割分の ffprobe を走らせ、パケット生値を読む。失敗（終了コード非 0 など）は null。</summary>
    private async Task<List<MergedPacket>?> ReadPartitionAsync(
        string executablePath,
        string fullPath,
        string interval,
        int capacity,
        CancellationToken cancellationToken)
    {
        var arguments = new[]
        {
            "-hide_banner", "-v", "error",
            "-show_packets", "-show_entries", PacketFields,
            "-of", "csv=p=0",
            "-read_intervals", interval,
            fullPath,
        };

        var startInfo = ProcessRunner.CreateStartInfo(executablePath, arguments);
        List<MergedPacket> packets = new(capacity);
        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);
        var standardErrorTask = process.StandardError.ReadToEndAsync(CancellationToken.None);

        var parser = new PacketCsvStreamReader();
        var stdout = process.StandardOutput.BaseStream;
        void OnPacket(PacketDraft draft) => packets.Add(MergedPacket.FromDraft(draft));

        try
        {
            var isFinalBlock = false;
            try
            {
                while (!isFinalBlock)
                {
                    var memory = parser.GetWriteMemory(ReadChunkSize);
                    var read = await stdout.ReadAsync(memory[..ReadChunkSize], cancellationToken).ConfigureAwait(false);
                    if (read <= 0)
                    {
                        isFinalBlock = true;
                    }
                    else
                    {
                        parser.Advance(read);
                    }

                    parser.Parse(isFinalBlock, OnPacket);
                }

                await ProcessRunner.WaitOrKillAsync(process, executablePath, _timeout, cancellationToken).ConfigureAwait(false);
            }
            finally
            {
                if (!process.HasExited) ProcessRunner.Kill(process);
            }

            await standardErrorTask.ConfigureAwait(false);
            if (process.ExitCode != 0) return null;
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (MediaToolException)
        {
            return null;
        }

        return packets;
    }

    /// <summary>
    /// 分割取得した生値を位置（pos）順に併合しながら <paramref name="accumulator"/> へ渡す。
    /// <para>検査は次の4点。1つでも満たさない場合は単一パスへ戻す（誤った索引を作らない）。</para>
    /// <list type="number">
    /// <item>全パケットが stream_index と pos を持つ</item>
    /// <item>同一 (stream, pos) の重複は内容も一致する</item>
    /// <item>位置順に並べた DTS が逆行しない</item>
    /// <item>probe の nb_frames と件数が一致する</item>
    /// </list>
    /// </summary>
    private static bool TryMergePartitions(List<MergedPacket> all, FfprobeDocument document, PacketAccumulator accumulator)
    {
        // 分割の境界では前後の区間が同じパケットを読む（ffprobe は開始時刻の直前キーフレームから読む）。
        // (stream, pos) で一意にし、位置順に並べれば demux 順（= DTS 順）に一致する。
        all.Sort(static (left, right) =>
        {
            var byStream = left.StreamIndex.CompareTo(right.StreamIndex);
            return byStream != 0 ? byStream : left.Position.CompareTo(right.Position);
        });

        var counts = new Dictionary<int, int>();
        var lastDts = new Dictionary<int, long>();
        MergedPacket? previous = null;
        foreach (var packet in all)
        {
            if (packet.Position < 0) return false;
            if (previous is { } prior && prior.StreamIndex == packet.StreamIndex && prior.Position == packet.Position)
            {
                if (!prior.SameContent(packet)) return false;
                continue;
            }

            previous = packet;
            if (lastDts.TryGetValue(packet.StreamIndex, out var dts) && packet.Dts < dts) return false;
            lastDts[packet.StreamIndex] = packet.Dts;
            counts[packet.StreamIndex] = counts.TryGetValue(packet.StreamIndex, out var count) ? count + 1 : 1;
            accumulator.Add(packet.ToDraft());
        }

        foreach (var stream in document.Streams)
        {
            if (stream.FrameCount is not { } frameCount || frameCount <= 0) continue;
            var actual = counts.TryGetValue(stream.Index, out var value) ? value : 0;
            if (actual != frameCount) return false;
        }

        return counts.Count > 0;
    }

    private static string FormatSeconds(double seconds) =>
        seconds.ToString("0.######", CultureInfo.InvariantCulture);

    private static bool TryParseSeconds(string? text, out double seconds)
    {
        seconds = 0;
        return !string.IsNullOrWhiteSpace(text)
            && double.TryParse(text, NumberStyles.Float, CultureInfo.InvariantCulture, out seconds)
            && seconds > 0;
    }

    private bool TryReuse(string fullPath, out PacketIndexBuildResult result)
    {
        result = null!;
        CacheEntry entry;
        lock (_cacheLock)
        {
            if (!_cache.TryGetValue(fullPath, out entry!)) return false;
        }

        var identity = Win32.Win32FileIdentityReader.TryRead(fullPath);
        if (!entry.Matches(identity)) return false;

        result = entry.Result;
        return true;
    }

    private void Remember(string fullPath, PacketIndexBuildResult result)
    {
        var identity = Win32.Win32FileIdentityReader.TryRead(fullPath);
        if (identity is null) return;

        lock (_cacheLock)
        {
            if (_cache.Count >= MaximumCachedIndexes) _cache.Clear();
            _cache[fullPath] = new CacheEntry(identity, result);
        }
    }

    private sealed record CacheEntry(Win32.Win32FileIdentity Identity, PacketIndexBuildResult Result)
    {
        public bool Matches(Win32.Win32FileIdentity? other) =>
            other is not null
            && string.Equals(Identity.VolumeSerial, other.VolumeSerial, StringComparison.OrdinalIgnoreCase)
            && string.Equals(Identity.FileId, other.FileId, StringComparison.OrdinalIgnoreCase)
            && Identity.Size == other.Size
            && Identity.LastWriteTimeUtc == other.LastWriteTimeUtc;
    }

    /// <summary>並行取得の併合に使う、位置を含むパケット生値。不要な null 許容を持たずに済む。</summary>
    private readonly record struct MergedPacket(
        int StreamIndex,
        long Pts,
        long Dts,
        long Duration,
        long Position,
        int Size,
        PacketFlags Flags)
    {
        public static MergedPacket FromDraft(PacketDraft draft) => new(
            draft.HasStreamIndex ? draft.StreamIndex : -1,
            draft.Pts ?? 0,
            draft.Dts ?? 0,
            draft.Duration ?? 0,
            draft.Position ?? -1,
            (int)Math.Clamp(draft.Size ?? 0, 0, int.MaxValue),
            draft.Flags);

        public PacketDraft ToDraft() => new()
        {
            StreamIndex = StreamIndex,
            HasStreamIndex = StreamIndex >= 0,
            Pts = Pts,
            Dts = Dts,
            Duration = Duration,
            Position = Position,
            Size = Size,
            Flags = Flags,
        };

        public bool SameContent(MergedPacket other) =>
            StreamIndex == other.StreamIndex
            && Pts == other.Pts
            && Dts == other.Dts
            && Duration == other.Duration
            && Position == other.Position
            && Size == other.Size
            && Flags == other.Flags;
    }

    /// <summary>パケットをストリーム別に積み上げ、索引と事実を組み立てる。</summary>
    private sealed class PacketAccumulator
    {
        private readonly long _totalBytes;
        private readonly IProgress<IndexProgress>? _progress;
        private readonly Dictionary<int, List<PacketEntry>> _tracks = new();
        private readonly Dictionary<int, int> _ordinals = new();
        private readonly List<string> _diagnostics = new();

        private int _packetsRead;
        private long _maxEndOffset;
        private long _payloadBytes;
        private int _unknownStreamPackets;
        private int _nonMonotonicDts;
        private int _sinceProgress;
        private int _lastReportedPackets;
        private long _lastReportedBytes;
        private readonly Stopwatch _progressClock = Stopwatch.StartNew();

        public PacketAccumulator(long totalBytes, IProgress<IndexProgress>? progress, FfprobeDocument document)
        {
            _totalBytes = totalBytes;
            _progress = progress;

            // nb_frames が分かっているストリームは最初から必要な容量を確保する（List の倍々拡張を避ける）。
            foreach (var stream in document.Streams)
            {
                if (stream.FrameCount is { } frameCount && frameCount is > 0 and <= 4_000_000)
                {
                    _tracks[stream.Index] = new List<PacketEntry>((int)frameCount);
                    _ordinals[stream.Index] = 0;
                }
            }
        }

        public void Add(PacketDraft draft)
        {
            if (!draft.HasStreamIndex)
            {
                _unknownStreamPackets++;
                return;
            }

            if (!_tracks.TryGetValue(draft.StreamIndex, out var list))
            {
                list = new List<PacketEntry>(InitialPacketCapacity);
                _tracks[draft.StreamIndex] = list;
                _ordinals[draft.StreamIndex] = 0;
            }

            var ordinal = _ordinals[draft.StreamIndex]++;
            var size = draft.Size ?? 0;
            var position = draft.Position ?? -1;
            var entry = new PacketEntry(
                ordinal,
                draft.Pts ?? 0,
                draft.Dts ?? 0,
                draft.Duration ?? 0,
                position,
                (int)Math.Clamp(size, 0, int.MaxValue),
                draft.Flags);

            if (list.Count > 0 && entry.Dts < list[^1].Dts) _nonMonotonicDts++;
            list.Add(entry);

            _packetsRead++;
            _payloadBytes += size;
            if (position >= 0) _maxEndOffset = Math.Max(_maxEndOffset, position + size);

            _sinceProgress++;
            if (_sinceProgress >= ProgressIntervalPackets || _progressClock.Elapsed >= ProgressIntervalTime)
            {
                Report();
            }
        }

        public void ReportFinal() => Report();

        private void Report()
        {
            _sinceProgress = 0;
            _progressClock.Restart();
            ReportProgress(_packetsRead, _maxEndOffset);
        }

        /// <summary>
        /// 進捗を通知する。並行取得では区間ごとの実測値を渡すため、単調に増えるよう丸める
        /// （分割の重複分を含む値と、実際の読み取り末端が前後しても戻らないようにする）。
        /// </summary>
        public void ReportProgress(int packetsRead, long bytesRead)
        {
            var clampedPackets = Math.Max(packetsRead, _lastReportedPackets);
            var clampedBytes = Math.Max(bytesRead, _lastReportedBytes);
            if (clampedPackets == _lastReportedPackets && clampedBytes == _lastReportedBytes && _sinceProgress == 0 && _packetsRead > 0)
            {
                // 同値の連続通知は避ける（2 回目以降）。
            }

            _lastReportedPackets = clampedPackets;
            _lastReportedBytes = clampedBytes;
            _progress?.Report(new IndexProgress(clampedPackets, Math.Min(clampedBytes, _totalBytes), _totalBytes));
        }

        public PacketIndexBuildResult CreateResult(ProbeOutcome probe, TimeSpan elapsed)
        {
            var document = probe.Document;
            var tracks = new List<PacketTrack>();
            foreach (var stream in document.Streams)
            {
                if (!_tracks.TryGetValue(stream.Index, out var packets) || packets.Count == 0)
                {
                    _diagnostics.Add($"ストリーム {stream.Index}（{stream.CodecType}）にパケットがありません。索引から除外しました。");
                    continue;
                }

                var descriptor = probe.Result.Streams.FirstOrDefault(s => s.Index == stream.Index)
                    ?? FfprobeProbe.MapStream(stream);
                tracks.Add(new PacketTrack(descriptor, packets));
            }

            foreach (var streamIndex in _tracks.Keys)
            {
                if (document.Streams.All(s => s.Index != streamIndex))
                {
                    _diagnostics.Add($"ffprobe の streams に無いストリーム {streamIndex} のパケットがありました。索引から除外しました。");
                }
            }

            var videoTrack = tracks.FirstOrDefault(t => t.Descriptor.IsVideo)
                ?? throw new MediaInputException("映像パケットが1件も取得できませんでした。");

            // 安全境界の候補: 映像の K フラグ付きパケット。PTS 昇順・重複なしで持つ。
            var boundaries = new List<long>();
            var seen = new HashSet<long>();
            foreach (var packet in videoTrack.Packets)
            {
                if (!packet.IsKey) continue;
                if (seen.Add(packet.Pts)) boundaries.Add(packet.Pts);
            }

            boundaries.Sort();

            var firstVideoPacketIsKey = videoTrack.Packets[0].IsKey;
            var headFallback = false;
            if (!firstVideoPacketIsKey)
            {
                _diagnostics.Add(
                    $"先頭の映像パケット（PTS {videoTrack.Packets[0].Pts}）にキーフレームの印がありません。"
                    + "この位置からの独立復号は未確認です。");
            }

            if (boundaries.Count == 0)
            {
                // K フラグが1つも無い素材。UI が先頭に印を置けないため表示用のフォールバック境界を1つだけ置く。
                // 保存は適格性判定（index.safe_boundary.none / index.first_frame.not_key）で Blocking になる。
                boundaries.Add(videoTrack.Packets[0].Pts);
                headFallback = true;
                _diagnostics.Add("K フラグ付きの映像パケットが無いため、先頭パケットを表示用の境界にした。保存は不可。");
            }

            if (_nonMonotonicDts > 0)
            {
                _diagnostics.Add($"DTS が逆行するパケットが {_nonMonotonicDts} 件ありました。");
            }

            if (_unknownStreamPackets > 0)
            {
                _diagnostics.Add($"stream_index を持たないパケットが {_unknownStreamPackets} 件ありました。");
            }

            var index = new PacketIndex(probe.Result.Identity, tracks, boundaries, probe.Result.MovieTimeBase);
            return new PacketIndexBuildResult(
                index,
                probe,
                elapsed,
                _packetsRead,
                _payloadBytes,
                _nonMonotonicDts,
                _unknownStreamPackets,
                firstVideoPacketIsKey,
                headFallback,
                _diagnostics);
        }

        /// <summary>ストリームごとの初期容量。足りなければ List が自動で拡張する。</summary>
        private const int InitialPacketCapacity = 4096;
    }
}
