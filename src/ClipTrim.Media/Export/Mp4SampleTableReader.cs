using System.Buffers.Binary;
using System.Text;

namespace ClipTrim.Media.Export;

/// <summary>MP4 のサンプル1件（圧縮 payload の格納位置と時刻）。</summary>
public sealed record Mp4SampleEntry(long Pts, long Dts, int Duration, long Position, int Size, bool IsKey);

/// <summary>MP4 の編集情報（edts/elst）1件。提示範囲を決める。</summary>
public sealed record Mp4EditListEntry(long SegmentDuration, long MediaTime, int MediaRate);

/// <summary>
/// MP4 のトラック1本分のサンプル表。
/// </summary>
/// <remarks>
/// サンプルは構造体配列で持つ。レコードのリストにすると、長尺録画で
/// 「サンプル表」と「照合用のパケット列」が同時に実体化されメモリが二重になる。
/// 1サンプルあたり 28 バイト（PTS 8 + DTS 8 + duration 4 + 位置 8）で保持する。
/// </remarks>
public sealed class Mp4SampleTrack
{
    private readonly long[] _pts;
    private readonly long[] _dts;
    private readonly int[] _durations;
    private readonly long[] _positions;
    private readonly int[]? _sizes;
    private readonly int _uniformSize;
    private readonly bool[]? _sync;

    public Mp4SampleTrack(
        string handlerType,
        long timeScale,
        long[] pts,
        long[] dts,
        int[] durations,
        long[] positions,
        int[]? sizes,
        int uniformSize,
        bool[]? sync,
        IReadOnlyList<Mp4EditListEntry> editList)
    {
        HandlerType = handlerType;
        TimeScale = timeScale;
        _pts = pts;
        _dts = dts;
        _durations = durations;
        _positions = positions;
        _sizes = sizes;
        _uniformSize = uniformSize;
        _sync = sync;
        EditList = editList;
    }

    public string HandlerType { get; }

    public long TimeScale { get; }

    public IReadOnlyList<Mp4EditListEntry> EditList { get; }

    public bool HasEditList => EditList.Count > 0;

    /// <summary>サンプルの数。</summary>
    public int SampleCount => _pts.Length;

    /// <summary>指定した番目（0 始まり）のサンプル。</summary>
    public Mp4SampleEntry SampleAt(int ordinal) =>
        new(
            _pts[ordinal],
            _dts[ordinal],
            _durations[ordinal],
            _positions[ordinal],
            SizeAt(ordinal),
            IsKeyAt(ordinal));

    /// <summary>最後のサンプル。</summary>
    public Mp4SampleEntry LastSample => SampleAt(SampleCount - 1);

    /// <summary>payload の大きさ。固定サイズのときは配列を持たない。</summary>
    public int SizeAt(int ordinal) => _sizes is null ? _uniformSize : _sizes[ordinal];

    /// <summary>キーフレームか。stss が無いときは全部キーフレーム。</summary>
    public bool IsKeyAt(int ordinal) => _sync is null || _sync[ordinal];
}

/// <summary>MP4 のサンプル表（moov から読んだもの）。</summary>
public sealed class Mp4SampleTable
{
    public Mp4SampleTable(IReadOnlyList<Mp4SampleTrack> tracks, long movieTimeScale)
    {
        Tracks = tracks;
        MovieTimeScale = movieTimeScale;
    }

    public IReadOnlyList<Mp4SampleTrack> Tracks { get; }

    /// <summary>mvhd の timescale。編集情報の segment_duration の単位。</summary>
    public long MovieTimeScale { get; }

    public IReadOnlyList<Mp4SampleTrack> VideoTracks => Tracks.Where(track => track.HandlerType == "vide").ToList();

    public IReadOnlyList<Mp4SampleTrack> AudioTracks => Tracks.Where(track => track.HandlerType == "soun").ToList();

    /// <summary>
    /// 編集情報が提示範囲を変えないか（1 件で media_time=0・rate=1・長さがトラック全体以上）。
    /// これを満たすときだけサンプル表のパケット列を ffprobe の既定のパケット列と同じものとして扱う。
    /// </summary>
    public bool HasNoOpEditList(Mp4SampleTrack track)
    {
        if (track.EditList.Count == 0) return true;
        if (track.EditList.Count != 1) return false;
        var entry = track.EditList[0];
        if (entry.MediaTime != 0 || entry.MediaRate != 65_536) return false;
        if (entry.SegmentDuration == 0) return true;
        if (MovieTimeScale <= 0 || track.TimeScale <= 0 || track.SampleCount == 0) return false;
        var last = track.LastSample;
        var trackTicks = last.Dts + last.Duration;
        var inMovieScale = (trackTicks * MovieTimeScale + track.TimeScale - 1) / track.TimeScale;
        return entry.SegmentDuration >= inMovieScale;
    }
}

/// <summary>
/// MP4 の moov にあるサンプル表（stts / ctts / stsz / stsc / stco・co64 / stss）を直接読み、
/// 圧縮パケット列を組み立てる。
/// <para>
/// 検証で元動画のパケット列が要るのは「payload の格納位置・サイズ・PTS」だけで、
/// <c>ffprobe -show_packets</c> はそのために全 payload（実素材で 2.38GB）を read してしまう。
/// サンプル表は moov（数 MiB）だけなので、ここを直接読むと桁が変わる。
/// </para>
/// <para>
/// 読めない・想定外の構造（編集情報あり・fragmented・sample description が複数・
/// 表の整合が取れない）では null を返し、呼び出し側は ffprobe 経路へ戻す。
/// 間違った表を黙って使わないための安全側の設計。
/// </para>
/// </summary>
public static class Mp4SampleTableReader
{
    /// <summary>moov として読み込む上限。これを超えるファイルは ffprobe 経路へ回す。</summary>
    private const int MaxMoovBytes = 256 * 1024 * 1024;

    /// <summary>サンプル数の上限（壊れた表で巨大な配列を作らないため）。</summary>
    private const int MaxSamplesPerTrack = 50_000_000;

    /// <summary>
    /// サンプル表の展開に割り当てる上限。これを超える表は ffprobe 経路へ回す
    /// （壊れた stsz が大きなサンプル数を主張しても、巨大な配列を作らないようにする）。
    /// </summary>
    private const long MaxTableAllocationBytes = 768L * 1024 * 1024;

    /// <summary>サンプル1件あたりの展開サイズ（配列4本とエントリ列の概算）。</summary>
    private const long EstimatedBytesPerSample = 80;

    /// <summary>MP4 のサンプル表を読む。読めない場合は null。</summary>
    public static Mp4SampleTable? TryRead(string path)
    {
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 1 << 16, FileOptions.RandomAccess);
            var length = stream.Length;
            if (length < 8) return null;

            var data = ReadMoov(stream, length);
            if (data is null) return null;
            var tracks = new List<Mp4SampleTrack>();
            var movieTimeScale = 0L;
            foreach (var box in EnumerateBoxes(data, 0, data.Length))
            {
                if (box.Type == "mvhd")
                {
                    movieTimeScale = ReadMovieTimeScale(data, box);
                    continue;
                }

                if (box.Type != "trak") continue;
                if (!TryParseTrack(data, box, length, out var track)) return null;
                tracks.Add(track);
            }

            return tracks.Count == 0 ? null : new Mp4SampleTable(tracks, movieTimeScale);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or ArgumentException or OverflowException)
        {
            return null;
        }
    }

    /// <summary>トップレベルのボックスを辿って moov の中身を読む。moof があれば fragmented として扱わない。</summary>
    private static byte[]? ReadMoov(FileStream stream, long length)
    {
        var position = 0L;
        var guard = 0;
        var header = new byte[16];
        while (position + 8 <= length && guard++ < 100_000)
        {
            stream.Position = position;
            if (stream.Read(header, 0, 8) != 8) return null;
            var size = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(0, 4));
            var type = Encoding.ASCII.GetString(header, 4, 4);
            long headerSize = 8;
            if (size == 1)
            {
                if (stream.Read(header, 8, 8) != 8) return null;
                var large = BinaryPrimitives.ReadUInt64BigEndian(header.AsSpan(8, 8));
                if (large > long.MaxValue) return null;
                size = (uint)Math.Min((long)large, uint.MaxValue);
                headerSize = 16;
                if (large > uint.MaxValue)
                {
                    // 64bit size の大きなボックス（mdat）はヘッダーだけ読んで飛ばす
                    var bigEnd = position + (long)large;
                    if (bigEnd <= position || bigEnd > length) return null;
                    position = bigEnd;
                    continue;
                }
            }
            else if (size == 0)
            {
                size = (uint)Math.Min(length - position, uint.MaxValue);
            }

            if (size < headerSize) return null;
            var boxEnd = Math.Min(position + size, length);
            if (type == "moof") return null;
            if (type == "moov")
            {
                var boxLength = checked((int)(boxEnd - position));
                if (boxLength <= headerSize || boxLength > MaxMoovBytes) return null;
                stream.Position = position + headerSize;
                var data = new byte[boxLength - (int)headerSize];
                var read = 0;
                while (read < data.Length)
                {
                    var got = stream.Read(data, read, data.Length - read);
                    if (got <= 0) return null;
                    read += got;
                }

                return data;
            }

            if (boxEnd <= position) return null;
            position = boxEnd;
        }

        return null;
    }

    private static bool TryParseTrack(byte[] data, Box trak, long fileLength, out Mp4SampleTrack track)
    {
        track = null!;
        long timescale = 0;
        var handler = string.Empty;
        var editList = new List<Mp4EditListEntry>();
        SampleData? samples = null;

        foreach (var child in EnumerateBoxes(data, trak.Start, trak.End))
        {
            switch (child.Type)
            {
                case "edts":
                    foreach (var edit in EnumerateBoxes(data, child.Start, child.End))
                    {
                        if (edit.Type == "elst") ReadEditList(data, edit, editList);
                    }

                    break;
                case "mdia":
                    foreach (var media in EnumerateBoxes(data, child.Start, child.End))
                    {
                        switch (media.Type)
                        {
                            case "mdhd":
                                timescale = ReadMediaTimeScale(data, media);
                                break;
                            case "hdlr":
                                handler = ReadHandlerType(data, media);
                                break;
                            case "minf":
                                samples = FindSampleTable(data, media, fileLength);
                                break;
                        }
                    }

                    break;
            }
        }

        if (samples is null || timescale <= 0 || handler.Length != 4) return false;
        track = new Mp4SampleTrack(
            handler,
            timescale,
            samples.Pts,
            samples.Dts,
            samples.Durations,
            samples.Positions,
            samples.Sizes,
            samples.UniformSize,
            samples.Sync,
            editList);
        return true;
    }

    private static SampleData? FindSampleTable(byte[] data, Box minf, long fileLength)
    {
        foreach (var child in EnumerateBoxes(data, minf.Start, minf.End))
        {
            if (child.Type != "stbl") continue;
            return BuildSamples(data, child, fileLength);
        }

        return null;
    }

    private static SampleData? BuildSamples(byte[] data, Box stbl, long fileLength)
    {
        var timeToSample = new List<(uint Count, uint Delta)>();
        var compositionOffsets = new List<(uint Count, int Offset)>();
        var sampleToChunk = new List<(uint FirstChunk, uint SamplesPerChunk, uint DescriptionIndex)>();
        var chunkOffsets = new List<long>();
        HashSet<int>? syncSamples = null;
        int[]? sizes = null;
        long uniformSize = -1;
        uint sampleCount = 0;
        uint stsdEntries = 0;

        foreach (var box in EnumerateBoxes(data, stbl.Start, stbl.End))
        {
            var position = box.Start;
            switch (box.Type)
            {
                case "stsd":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 4 > box.End) return null;
                    stsdEntries = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    break;
                }

                case "stts":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 4 > box.End) return null;
                    var entries = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    position += 4;
                    for (var index = 0; index < entries; index++)
                    {
                        if (position + 8 > box.End) return null;
                        var count = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                        var delta = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 4, 4));
                        position += 8;
                        timeToSample.Add((count, delta));
                    }

                    break;
                }

                case "ctts":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 4 > box.End) return null;
                    var entries = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    position += 4;
                    for (var index = 0; index < entries; index++)
                    {
                        if (position + 8 > box.End) return null;
                        var count = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                        var offset = BinaryPrimitives.ReadInt32BigEndian(data.AsSpan(position + 4, 4));
                        position += 8;
                        compositionOffsets.Add((count, offset));
                    }

                    break;
                }

                case "stsz":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 8 > box.End) return null;
                    uniformSize = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    sampleCount = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 4, 4));
                    position += 8;
                    if (sampleCount > MaxSamplesPerTrack) return null;
                    // 壊れた表が巨大なサンプル数を主張しても、巨大な配列を作らないようにする。
                    // サンプル1件はファイル中に最低1バイト必要なので、ファイル長で上限を掛ける。
                    if (sampleCount > fileLength) return null;
                    if ((long)sampleCount * EstimatedBytesPerSample > MaxTableAllocationBytes) return null;
                    if (uniformSize == 0)
                    {
                        if (position + (long)sampleCount * 4 > box.End) return null;
                        sizes = new int[sampleCount];
                        for (var index = 0; index < sampleCount; index++)
                        {
                            sizes[index] = checked((int)BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4)));
                            position += 4;
                        }
                    }

                    break;
                }

                case "stsc":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 4 > box.End) return null;
                    var entries = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    position += 4;
                    for (var index = 0; index < entries; index++)
                    {
                        if (position + 12 > box.End) return null;
                        sampleToChunk.Add((
                            BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4)),
                            BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 4, 4)),
                            BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 8, 4))));
                        position += 12;
                    }

                    break;
                }

                case "stco":
                case "co64":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 4 > box.End) return null;
                    var entries = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    position += 4;
                    var entrySize = box.Type == "stco" ? 4 : 8;
                    if (position + (long)entries * entrySize > box.End) return null;
                    for (var index = 0; index < entries; index++)
                    {
                        var offset = entrySize == 4
                            ? BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4))
                            : checked((long)BinaryPrimitives.ReadUInt64BigEndian(data.AsSpan(position, 8)));
                        if (offset < 0 || offset > fileLength) return null;
                        chunkOffsets.Add(offset);
                        position += entrySize;
                    }

                    break;
                }

                case "stss":
                {
                    if (!TryReadFullBox(data, ref position, box.End, out _, out _)) return null;
                    if (position + 4 > box.End) return null;
                    var entries = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                    position += 4;
                    if (position + (long)entries * 4 > box.End) return null;
                    syncSamples = new HashSet<int>();
                    for (var index = 0; index < entries; index++)
                    {
                        syncSamples.Add(checked((int)BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4))));
                        position += 4;
                    }

                    break;
                }
            }
        }

        if (sampleCount == 0 || sampleToChunk.Count == 0 || chunkOffsets.Count == 0) return null;
        if (stsdEntries != 1) return null;
        if (sizes is null && uniformSize <= 0) return null;

        var durations = new int[sampleCount];
        var dtsValues = new long[sampleCount];
        var sampleIndex = 0;
        var dts = 0L;
        foreach (var (count, delta) in timeToSample)
        {
            for (var index = 0; index < count; index++)
            {
                if (sampleIndex >= sampleCount) return null;
                durations[sampleIndex] = checked((int)delta);
                dtsValues[sampleIndex] = dts;
                dts = checked(dts + delta);
                sampleIndex++;
            }
        }

        if (sampleIndex != sampleCount) return null;

        // 提示PTS は DTS + composition offset。composition が無いときは DTS そのもの。
        long[] ptsValues;
        if (compositionOffsets.Count == 0)
        {
            ptsValues = dtsValues;
        }
        else
        {
            var composition = new long[sampleCount];
            sampleIndex = 0;
            foreach (var (count, offset) in compositionOffsets)
            {
                for (var index = 0; index < count; index++)
                {
                    if (sampleIndex >= sampleCount) return null;
                    composition[sampleIndex] = offset;
                    sampleIndex++;
                }
            }

            if (sampleIndex != 0 && sampleIndex != sampleCount) return null;
            ptsValues = new long[sampleCount];
            for (var index = 0; index < sampleCount; index++)
            {
                ptsValues[index] = checked(dtsValues[index] + composition[index]);
            }
        }

        var positions = new long[sampleCount];
        sampleIndex = 0;
        // stsc の走査は単調に進める（chunk ごとに先頭から探すと O(chunk 数 × stsc エントリ数) になる）。
        var stscIndex = 0;
        if (sampleToChunk.Count == 0 || sampleToChunk[0].FirstChunk != 1) return null;
        for (var chunkIndex = 0; chunkIndex < chunkOffsets.Count && sampleIndex < sampleCount; chunkIndex++)
        {
            var chunkNumber = chunkIndex + 1;
            while (stscIndex + 1 < sampleToChunk.Count && sampleToChunk[stscIndex + 1].FirstChunk <= chunkNumber) stscIndex++;
            var entry = sampleToChunk[stscIndex];
            var perChunk = entry.SamplesPerChunk;
            // sample description は 1 種類だけを前提にする（複数あるファイルは高速経路を使わない）
            if (entry.DescriptionIndex != 1) return null;
            if (perChunk <= 0) return null;
            var offset = chunkOffsets[chunkIndex];
            for (var index = 0; index < perChunk && sampleIndex < sampleCount; index++)
            {
                positions[sampleIndex] = offset;
                var size = sizes is null ? uniformSize : sizes[sampleIndex];
                if (size <= 0) return null;
                offset = checked(offset + size);
                sampleIndex++;
            }
        }

        if (sampleIndex != sampleCount) return null;

        // stss が無いときは全部キーフレーム。配列を持たない。
        bool[]? sync = null;
        if (syncSamples is not null)
        {
            sync = new bool[sampleCount];
            foreach (var ordinal in syncSamples)
            {
                if (ordinal >= 1 && ordinal <= sampleCount) sync[ordinal - 1] = true;
            }
        }

        for (var index = 0; index < sampleCount; index++)
        {
            var size = sizes is null ? checked((int)uniformSize) : sizes[index];
            if (positions[index] < 0 || positions[index] + size > fileLength) return null;
        }

        return new SampleData(ptsValues, dtsValues, durations, positions, sizes, checked((int)uniformSize), sync);
    }

    /// <summary>サンプル表の展開結果（構造体配列で保持する）。</summary>
    private sealed record SampleData(
        long[] Pts,
        long[] Dts,
        int[] Durations,
        long[] Positions,
        int[]? Sizes,
        int UniformSize,
        bool[]? Sync);

    private static bool TryReadFullBox(byte[] data, ref int position, int end, out byte version, out uint flags)
    {
        version = 0;
        flags = 0;
        if (position + 4 > end) return false;
        version = data[position];
        flags = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4)) & 0x00FF_FFFFu;
        position += 4;
        return true;
    }

    /// <summary>edts/elst を読む。読めない場合は空のままにして呼び出し側が高速経路をあきらめる。</summary>
    private static void ReadEditList(byte[] data, Box elst, List<Mp4EditListEntry> entries)
    {
        var position = elst.Start;
        if (!TryReadFullBox(data, ref position, elst.End, out var version, out _)) return;
        if (position + 4 > elst.End) return;
        var count = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
        position += 4;
        var entrySize = version == 1 ? 20 : 12;
        if (position + (long)count * entrySize > elst.End) return;
        for (var index = 0; index < count; index++)
        {
            long segmentDuration;
            long mediaTime;
            if (version == 1)
            {
                segmentDuration = checked((long)BinaryPrimitives.ReadUInt64BigEndian(data.AsSpan(position, 8)));
                mediaTime = BinaryPrimitives.ReadInt64BigEndian(data.AsSpan(position + 8, 8));
                position += 16;
            }
            else
            {
                segmentDuration = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
                mediaTime = BinaryPrimitives.ReadInt32BigEndian(data.AsSpan(position + 4, 4));
                position += 8;
            }

            var mediaRate = BinaryPrimitives.ReadInt32BigEndian(data.AsSpan(position, 4));
            position += 4;
            entries.Add(new Mp4EditListEntry(segmentDuration, mediaTime, mediaRate));
        }
    }

    private static long ReadMovieTimeScale(byte[] data, Box mvhd)
    {
        var position = mvhd.Start;
        if (!TryReadFullBox(data, ref position, mvhd.End, out var version, out _)) return 0;
        if (version == 1)
        {
            if (position + 20 > mvhd.End) return 0;
            return BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 16, 4));
        }

        if (position + 12 > mvhd.End) return 0;
        return BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 8, 4));
    }

    private static long ReadMediaTimeScale(byte[] data, Box mdhd)
    {
        var position = mdhd.Start;
        if (!TryReadFullBox(data, ref position, mdhd.End, out var version, out _)) return 0;
        if (version == 1)
        {
            if (position + 20 > mdhd.End) return 0;
            return BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 16, 4));
        }

        if (position + 12 > mdhd.End) return 0;
        return BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position + 8, 4));
    }

    private static string ReadHandlerType(byte[] data, Box hdlr)
    {
        var position = hdlr.Start;
        if (!TryReadFullBox(data, ref position, hdlr.End, out _, out _)) return string.Empty;
        if (position + 8 > hdlr.End) return string.Empty;
        return Encoding.ASCII.GetString(data, position + 4, 4);
    }

    private static IEnumerable<Box> EnumerateBoxes(byte[] data, int start, int end)
    {
        var position = start;
        while (position + 8 <= end)
        {
            var size = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(position, 4));
            var type = Encoding.ASCII.GetString(data, position + 4, 4);
            var headerSize = 8;
            long boxSize = size;
            if (size == 1)
            {
                if (position + 16 > end) yield break;
                boxSize = checked((long)BinaryPrimitives.ReadUInt64BigEndian(data.AsSpan(position + 8, 8)));
                headerSize = 16;
            }
            else if (size == 0)
            {
                boxSize = end - position;
            }

            if (boxSize < headerSize || position + boxSize > end) yield break;
            yield return new Box(type, position + headerSize, (int)(position + boxSize));
            position += (int)boxSize;
        }
    }

    private readonly record struct Box(string Type, int Start, int End);
}
