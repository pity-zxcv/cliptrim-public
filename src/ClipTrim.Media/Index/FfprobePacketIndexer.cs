using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;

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
    bool FromCache = false)
{
    /// <summary>索引から分かる事実を含めた総合的な適格性。</summary>
    public EligibilityResult Eligibility => EligibilityValidator.Combine(
        Probe.Result.Eligibility,
        EligibilityValidator.ValidateIndex(Index, FirstVideoPacketIsKey));
}

/// <summary>
/// ffprobe のパケット一覧から <see cref="PacketIndex"/> を構築する（<see cref="IPacketIndexer"/> の実装）。
/// <para>
/// 標準出力を <see cref="Utf8JsonReader"/> で逐次解析し、パケット JSON 全体を文字列として保持しない。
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
public sealed class FfprobePacketIndexer : IPacketIndexer
{
    private const int ReadChunkSize = 64 * 1024;
    private const int ProgressIntervalPackets = 2048;
    private static readonly TimeSpan ProgressIntervalTime = TimeSpan.FromMilliseconds(100);

    /// <summary>メモリー内に保持する索引の最大件数。</summary>
    private const int MaximumCachedIndexes = 4;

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

        var probeOutcome = await _probe.ProbeDocumentAsync(fullPath, cancellationToken).ConfigureAwait(false);
        var totalBytes = new FileInfo(fullPath).Length;
        var tool = await _locator.ResolveAsync(MediaToolKind.Ffprobe, cancellationToken).ConfigureAwait(false);

        var arguments = new[]
        {
            "-hide_banner",
            "-v", "error",
            "-show_packets",
            "-show_entries", "packet=stream_index,pts,dts,duration,size,pos,flags",
            "-of", "json",
            fullPath,
        };

        var startInfo = ProcessRunner.CreateStartInfo(tool.ExecutablePath, arguments);
        var accumulator = new PacketAccumulator(probeOutcome.Document, totalBytes, progress);

        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);
        var standardErrorTask = process.StandardError.ReadToEndAsync(CancellationToken.None);

        var reader = new PacketJsonStreamReader();
        var stdout = process.StandardOutput.BaseStream;
        var isFinalBlock = false;

        try
        {
            while (!isFinalBlock)
            {
                var memory = reader.GetWriteMemory(ReadChunkSize);
                var read = await stdout.ReadAsync(memory[..ReadChunkSize], cancellationToken).ConfigureAwait(false);
                if (read <= 0)
                {
                    isFinalBlock = true;
                }
                else
                {
                    reader.Advance(read);
                }

                reader.Parse(isFinalBlock, accumulator.Add);
            }

            await ProcessRunner.WaitOrKillAsync(process, tool.ExecutablePath, _timeout, cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            if (!process.HasExited) ProcessRunner.Kill(process);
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
        return result;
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

    /// <summary>パケットをストリーム別に積み上げ、索引と事実を組み立てる。</summary>
    private sealed class PacketAccumulator
    {
        private readonly FfprobeDocument _document;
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
        private readonly Stopwatch _progressClock = Stopwatch.StartNew();

        public PacketAccumulator(FfprobeDocument document, long totalBytes, IProgress<IndexProgress>? progress)
        {
            _document = document;
            _totalBytes = totalBytes;
            _progress = progress;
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
                list = new List<PacketEntry>(EstimateCapacity(draft.StreamIndex));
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
            _progress?.Report(new IndexProgress(_packetsRead, Math.Min(_maxEndOffset, _totalBytes), _totalBytes));
        }

        public PacketIndexBuildResult CreateResult(ProbeOutcome probe, TimeSpan elapsed)
        {
            var tracks = new List<PacketTrack>();
            foreach (var stream in _document.Streams)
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
                if (_document.Streams.All(s => s.Index != streamIndex))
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

        private int EstimateCapacity(int streamIndex)
        {
            var stream = _document.Streams.FirstOrDefault(s => s.Index == streamIndex);
            var frames = stream?.FrameCount ?? 0;
            return frames is > 0 and <= int.MaxValue ? (int)Math.Min(frames, 4_000_000) : 4096;
        }
    }
}
