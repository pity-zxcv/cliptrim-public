using System.Buffers;
using System.Buffers.Text;
using System.Text;
using System.Text.Json;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Index;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Win32;

namespace ClipTrim.Media.Cache;

/// <summary>索引キャッシュのキーに含める ffprobe の実体情報（バージョン取得のプロセス起動を避けるため）。</summary>
internal sealed record MediaToolIdentity(string Path, long Size, long LastWriteUtcTicks)
{
    public static MediaToolIdentity? TryRead(string? executablePath)
    {
        if (string.IsNullOrWhiteSpace(executablePath)) return null;
        try
        {
            var info = new FileInfo(executablePath);
            if (!info.Exists) return null;
            return new MediaToolIdentity(info.FullName, info.Length, info.LastWriteTimeUtc.Ticks);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or ArgumentException)
        {
            return null;
        }
    }
}

/// <summary>
/// 索引のディスクキャッシュ（technical-spec §5「同一内容と分かる場合にだけ索引を再利用する」・§10）。
/// <para>
/// 置き場所は <c>%LOCALAPPDATA%\ClipTrim\cache\index</c>（環境変数 <c>CLIPTRIM_DATA_DIR</c> があれば
/// その下の <c>cache\index</c>）。キャッシュ上限は Storage の CacheManager が管理し、ここでは
/// 1 素材あたりのサイズだけを抑える（巨大な入力では保存しない）。
/// </para>
/// <para>
/// 鍵は「ボリューム通し番号＋ファイル ID＋サイズ＋更新時刻＋ffprobe の実体＋スキーマ版」。
/// 1 つでも変われば別ファイルになり、内容が同一と確認できた場合だけ使う。
/// 壊れたファイル・スキーマ不一致・形式不一致はすべて「無い」と同じ扱いにして例外にしない。
/// 64bit 整数は JSON 文字列として保存する（technical-spec §4）。
/// </para>
/// </summary>
internal sealed class MediaIndexCache
{
    internal const string ProbeMagic = "ClipTrimProbeCache";
    internal const string IndexMagic = "ClipTrimIndexCache";

    /// <summary>保存形式の版。形式を変えたら上げる（古いファイルは読まれず作り直される）。</summary>
    internal const int ProbeSchema = 1;

    internal const int IndexSchema = 1;

    /// <summary>1 エントリの上限。これを超える入力はキャッシュしない（256 MiB の枠を圧迫しないため）。</summary>
    internal const long MaximumEntryBytes = 64L * 1024 * 1024;

    private const int KeyLength = 32;

    private readonly string _directory;

    private MediaIndexCache(string directory) => _directory = directory;

    /// <summary>保存先の既定ディレクトリー。環境変数 <c>CLIPTRIM_DATA_DIR</c> を尊重する。作れない場合は null。</summary>
    public static string? ResolveDefaultDirectory()
    {
        var root = Environment.GetEnvironmentVariable("CLIPTRIM_DATA_DIR");
        if (string.IsNullOrWhiteSpace(root))
        {
            var localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (string.IsNullOrWhiteSpace(localAppData)) return null;
            root = Path.Combine(localAppData, "ClipTrim");
        }

        try
        {
            return Path.GetFullPath(Path.Combine(root, "cache", "index"));
        }
        catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return null;
        }
    }

    /// <summary>既定の場所でキャッシュを作る。場所を決められない場合は null。</summary>
    public static MediaIndexCache? CreateDefault(string? directory = null)
    {
        var resolved = string.IsNullOrWhiteSpace(directory) ? ResolveDefaultDirectory() : directory;
        if (string.IsNullOrWhiteSpace(resolved)) return null;
        return new MediaIndexCache(resolved);
    }

    /// <summary>キャッシュの鍵。内容が同一と確認できない限り一致しない。</summary>
    internal static string ComputeKey(Win32FileIdentity identity, MediaToolIdentity tool, int schema)
    {
        var material = string.Join(
            '|',
            schema.ToString(System.Globalization.CultureInfo.InvariantCulture),
            identity.VolumeSerial,
            identity.FileId,
            identity.Size.ToString(System.Globalization.CultureInfo.InvariantCulture),
            identity.LastWriteTimeUtc.UtcTicks.ToString(System.Globalization.CultureInfo.InvariantCulture),
            tool.Path,
            tool.Size.ToString(System.Globalization.CultureInfo.InvariantCulture),
            tool.LastWriteUtcTicks.ToString(System.Globalization.CultureInfo.InvariantCulture));
        var hash = System.Security.Cryptography.SHA256.HashData(Encoding.UTF8.GetBytes(material));
        return Convert.ToHexString(hash).ToLowerInvariant()[..KeyLength];
    }

    private string ProbePath(string key) => Path.Combine(_directory, key + ".probe.json");

    private string IndexPath(string key) => Path.Combine(_directory, key + ".index.json");

    /// <summary>
    /// 索引キャッシュのファイルがあるかだけを調べる。無いと分かれば probe の完了を待たずに
    /// 索引の構築（ffprobe の起動）を始められるため、コールド時の待ち時間を重ねられる。
    /// </summary>
    public bool IndexCacheExists(Win32FileIdentity identity, MediaToolIdentity tool)
    {
        try
        {
            return File.Exists(IndexPath(ComputeKey(identity, tool, IndexSchema)));
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or ArgumentException)
        {
            return false;
        }
    }

    /// <summary>
    /// probe の結果を読む。読めない・内容が違う場合は false（例外にしない）。
    /// </summary>
    public bool TryReadProbe(
        Win32FileIdentity identity,
        MediaToolIdentity tool,
        out string documentJson,
        out string toolVersion,
        out string? reason)
    {
        documentJson = string.Empty;
        toolVersion = string.Empty;
        reason = null;

        var key = ComputeKey(identity, tool, ProbeSchema);
        var path = ProbePath(key);
        byte[] bytes;
        try
        {
            if (!File.Exists(path))
            {
                reason = "probe キャッシュがありません";
                return false;
            }

            bytes = File.ReadAllBytes(path);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            reason = "probe キャッシュを読めません";
            return false;
        }

        try
        {
            return TryParseProbe(bytes, key, identity, tool, out documentJson, out toolVersion, out reason);
        }
        catch (Exception exception) when (exception is JsonException or InvalidOperationException or FormatException)
        {
            reason = "probe キャッシュの形式が不正です";
            return false;
        }
    }

    private static bool TryParseProbe(
        byte[] bytes,
        string key,
        Win32FileIdentity identity,
        MediaToolIdentity tool,
        out string documentJson,
        out string toolVersion,
        out string? reason)
    {
        documentJson = string.Empty;
        toolVersion = string.Empty;
        reason = null;

        var reader = new Utf8JsonReader(bytes, new JsonReaderOptions { CommentHandling = JsonCommentHandling.Disallow });
        if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject)
        {
            reason = "probe キャッシュの先頭が JSON オブジェクトではありません";
            return false;
        }

        var okMagic = false;
        long schema = -1;
        string? readKey = null;
        var toolMatches = false;
        var identityMatches = false;

        while (reader.Read() && reader.TokenType == JsonTokenType.PropertyName)
        {
            var name = reader.GetString();
            reader.Read();
            switch (name)
            {
                case "magic":
                    okMagic = reader.TokenType == JsonTokenType.String
                        && string.Equals(reader.GetString(), ProbeMagic, StringComparison.Ordinal);
                    break;

                case "schema":
                    if (!TryReadInt64(ref reader, out schema)) return false;
                    break;

                case "key":
                    readKey = reader.TokenType == JsonTokenType.String ? reader.GetString() : null;
                    break;

                case "identity":
                    identityMatches = TryReadIdentity(ref reader, identity);
                    break;

                case "tool":
                    toolVersion = string.Empty;
                    if (!TryReadTool(ref reader, tool, out toolVersion, out toolMatches)) return false;
                    break;

                case "document":
                    if (reader.TokenType != JsonTokenType.StartObject)
                    {
                        reader.Skip();
                        reason = "probe キャッシュの document がオブジェクトではありません";
                        return false;
                    }

                    var start = reader.TokenStartIndex;
                    reader.Skip();
                    var end = reader.TokenStartIndex + 1;
                    documentJson = Encoding.UTF8.GetString(bytes, (int)start, (int)(end - start));
                    break;

                default:
                    reader.Skip();
                    break;
            }
        }

        if (!okMagic || schema != ProbeSchema)
        {
            reason = "probe キャッシュのスキーマが一致しません";
            return false;
        }

        if (!string.Equals(readKey, key, StringComparison.Ordinal) || !identityMatches || !toolMatches)
        {
            reason = "probe キャッシュの対象が一致しません";
            return false;
        }

        if (documentJson.Length == 0)
        {
            reason = "probe キャッシュに document がありません";
            return false;
        }

        return true;
    }

    /// <summary>probe の結果を保存する。失敗しても例外にしない（キャッシュは再生成できる）。</summary>
    public void TryWriteProbe(
        Win32FileIdentity identity,
        MediaToolIdentity tool,
        string documentJson,
        string toolName,
        string toolVersion,
        Action<string>? log)
    {
        try
        {
            var key = ComputeKey(identity, tool, ProbeSchema);
            var documentBytes = Encoding.UTF8.GetBytes(documentJson);
            var estimated = documentBytes.Length + 2048;
            if (estimated > MaximumEntryBytes) return;

            var buffer = new ArrayBufferWriter<byte>(estimated);
            using (var writer = new Utf8JsonWriter(buffer))
            {
                writer.WriteStartObject();
                writer.WriteString("magic", ProbeMagic);
                writer.WriteNumber("schema", ProbeSchema);
                writer.WriteString("key", key);
                WriteIdentity(writer, identity);
                WriteTool(writer, tool, toolName, toolVersion);
                writer.WriteString("capturedAtUtc", DateTimeOffset.UtcNow.ToString("O", System.Globalization.CultureInfo.InvariantCulture));
                writer.WritePropertyName("document");
                writer.WriteRawValue(documentBytes, skipInputValidation: false);
                writer.WriteEndObject();
            }

            WriteAtomically(ProbePath(key), buffer.WrittenSpan);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or JsonException or ArgumentException)
        {
            log?.Invoke("probe キャッシュを保存できません: " + exception.Message);
        }
    }

    /// <summary>索引を読み、<see cref="PacketIndexBuildResult"/> を復元する。1つでも不一致なら false。</summary>
    public bool TryReadIndex(
        Win32FileIdentity identity,
        MediaToolIdentity tool,
        ProbeOutcome probe,
        out PacketIndexBuildResult result,
        out string? reason)
    {
        result = null!;
        reason = null;

        var key = ComputeKey(identity, tool, IndexSchema);
        var path = IndexPath(key);
        byte[] bytes;
        try
        {
            if (!File.Exists(path))
            {
                reason = "索引キャッシュがありません";
                return false;
            }

            bytes = File.ReadAllBytes(path);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            reason = "索引キャッシュを読めません";
            return false;
        }

        try
        {
            return TryParseIndex(bytes, key, identity, tool, probe, out result, out reason);
        }
        catch (Exception exception) when (exception is JsonException or InvalidOperationException or FormatException or ArgumentException or OverflowException)
        {
            reason = "索引キャッシュの形式が不正です";
            result = null!;
            return false;
        }
    }

    private static bool TryParseIndex(
        byte[] bytes,
        string key,
        Win32FileIdentity identity,
        MediaToolIdentity tool,
        ProbeOutcome probe,
        out PacketIndexBuildResult result,
        out string? reason)
    {
        result = null!;
        reason = null;

        var reader = new Utf8JsonReader(bytes, new JsonReaderOptions { CommentHandling = JsonCommentHandling.Disallow });
        if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject) return false;

        var okMagic = false;
        long schema = -1;
        long indexVersion = -1;
        string? readKey = null;
        var identityMatches = false;
        var toolMatches = false;
        var movieTimeBase = default(TimeBase);
        var okMovieTimeBase = false;
        long videoEndPts = long.MinValue;
        List<long>? boundaries = null;
        var firstVideoPacketIsKey = true;
        var headFallback = false;
        long packetsRead = 0;
        long payloadBytes = 0;
        long nonMonotonicDts = 0;
        long unknownStreamPackets = 0;
        var diagnostics = new List<string>();

        var tracks = new List<PacketTrack>();
        var trackDescriptors = probe.Result.Streams.ToDictionary(stream => stream.Index);
        var streamCounts = new Dictionary<int, int>();

        while (reader.Read())
        {
            if (reader.TokenType == JsonTokenType.EndObject) break;
            if (reader.TokenType != JsonTokenType.PropertyName) continue;

            var name = reader.GetString();
            reader.Read();
            switch (name)
            {
                case "magic":
                    okMagic = reader.TokenType == JsonTokenType.String
                        && string.Equals(reader.GetString(), IndexMagic, StringComparison.Ordinal);
                    break;

                case "schema":
                    if (!TryReadInt64(ref reader, out schema)) return false;
                    break;

                case "indexVersion":
                    if (!TryReadInt64(ref reader, out indexVersion)) return false;
                    break;

                case "key":
                    readKey = reader.TokenType == JsonTokenType.String ? reader.GetString() : null;
                    break;

                case "identity":
                    identityMatches = TryReadIdentity(ref reader, identity);
                    break;

                case "tool":
                    if (!TryReadTool(ref reader, tool, out _, out toolMatches)) return false;
                    break;

                case "movieTimeBase":
                {
                    if (!TryReadTimeBase(ref reader, out movieTimeBase)) return false;
                    okMovieTimeBase = true;
                    break;
                }

                case "videoEndPts":
                    if (!TryReadInt64(ref reader, out videoEndPts)) return false;
                    break;

                case "safeBoundaryPts":
                {
                    if (reader.TokenType != JsonTokenType.String) return false;
                    boundaries = ParseLongList(reader.ValueSpan);
                    break;
                }

                case "firstVideoPacketIsKey":
                    firstVideoPacketIsKey = reader.TokenType == JsonTokenType.True;
                    break;

                case "headFrameBoundaryFallback":
                    headFallback = reader.TokenType == JsonTokenType.True;
                    break;

                case "packetsRead":
                    if (!TryReadInt64(ref reader, out packetsRead)) return false;
                    break;

                case "payloadBytes":
                    if (!TryReadInt64(ref reader, out payloadBytes)) return false;
                    break;

                case "nonMonotonicDts":
                    if (!TryReadInt64(ref reader, out nonMonotonicDts)) return false;
                    break;

                case "unknownStreamPackets":
                    if (!TryReadInt64(ref reader, out unknownStreamPackets)) return false;
                    break;

                case "diagnostics":
                    if (!TryReadStringArray(ref reader, diagnostics)) return false;
                    break;

                case "streams":
                {
                    if (reader.TokenType != JsonTokenType.StartArray) return false;
                    while (reader.Read() && reader.TokenType == JsonTokenType.StartObject)
                    {
                        if (!TryReadStream(ref reader, trackDescriptors, tracks, streamCounts)) return false;
                    }

                    break;
                }

                default:
                    reader.Skip();
                    break;
            }
        }

        if (!okMagic || schema != IndexSchema || indexVersion != PacketIndex.CurrentVersion) return false;
        if (!string.Equals(readKey, key, StringComparison.Ordinal) || !identityMatches || !toolMatches) return false;
        if (!okMovieTimeBase || movieTimeBase != probe.Result.MovieTimeBase) return false;
        if (boundaries is null || tracks.Count == 0) return false;

        // 映像の提示終端が保存値と一致することを確認する（保存した列の整合性の検査）。
        var video = tracks.FirstOrDefault(t => t.Descriptor.IsVideo);
        if (video is null) return false;
        if (videoEndPts != video.EndPts) return false;

        // 境界の並びを検査する（昇順・重複なし）。
        var previous = long.MinValue;
        foreach (var boundary in boundaries)
        {
            if (boundary <= previous) return false;
            previous = boundary;
        }

        foreach (var (streamIndex, expected) in streamCounts)
        {
            var track = tracks.FirstOrDefault(t => t.Descriptor.Index == streamIndex);
            if (track is null || track.Count != expected) return false;
        }

        var index = new PacketIndex(probe.Result.Identity, tracks, boundaries, movieTimeBase);
        result = new PacketIndexBuildResult(
            index,
            probe,
            TimeSpan.Zero,
            checked((int)packetsRead),
            payloadBytes,
            checked((int)nonMonotonicDts),
            checked((int)unknownStreamPackets),
            firstVideoPacketIsKey,
            headFallback,
            diagnostics,
            FromCache: false,
            FromDiskCache: true);
        return true;
    }

    private static bool TryReadStream(
        ref Utf8JsonReader reader,
        IReadOnlyDictionary<int, StreamDescriptor> descriptors,
        List<PacketTrack> tracks,
        Dictionary<int, int> counts)
    {
        var index = -1;
        var count = -1;
        List<PacketEntry>? packets = null;

        while (reader.Read() && reader.TokenType == JsonTokenType.PropertyName)
        {
            var name = reader.GetString();
            reader.Read();
            switch (name)
            {
                case "index":
                {
                    if (!TryReadInt64(ref reader, out var value)) return false;
                    index = (int)value;
                    break;
                }

                case "count":
                {
                    if (!TryReadInt64(ref reader, out var value)) return false;
                    count = (int)value;
                    break;
                }

                case "packets":
                {
                    if (reader.TokenType != JsonTokenType.String) return false;
                    packets = ParsePackets(reader.ValueSpan, count);
                    break;
                }

                default:
                    reader.Skip();
                    break;
            }
        }

        if (index < 0 || count < 0 || packets is null || packets.Count != count) return false;
        if (!descriptors.TryGetValue(index, out var descriptor)) return false;

        counts[index] = count;
        tracks.Add(new PacketTrack(descriptor, packets));
        return true;
    }

    /// <summary>
    /// パケット列（1 パケット 1 区切り、6 列: pts,dts,duration,pos,size,flags）を読む。
    /// ordinal は並び順から決まる。区切りは ';' で、JSON 文字列内でエスケープが発生しない。
    /// </summary>
    private static List<PacketEntry> ParsePackets(ReadOnlySpan<byte> span, int expectedCount)
    {
        var packets = new List<PacketEntry>(expectedCount > 0 ? expectedCount : 4096);
        var ordinal = 0;
        var offset = 0;
        Span<long> values = stackalloc long[6];
        while (offset < span.Length)
        {
            var separator = span[offset..].IndexOf((byte)';');
            var line = separator < 0 ? span[offset..] : span.Slice(offset, separator);
            offset += separator < 0 ? line.Length : separator + 1;
            if (line.IsEmpty) continue;

            values.Clear();
            var field = 0;
            var start = 0;
            for (var i = 0; i <= line.Length && field < 6; i++)
            {
                if (i != line.Length && line[i] != (byte)',') continue;
                if (!Utf8Parser.TryParse(line[start..i], out values[field], out var consumed) || consumed != i - start)
                {
                    throw new FormatException("索引キャッシュのパケット列が不正です");
                }

                field++;
                start = i + 1;
            }

            if (field != 6) throw new FormatException("索引キャッシュのパケット列が不正です");

            packets.Add(new PacketEntry(
                ordinal++,
                values[0],
                values[1],
                values[2],
                values[3],
                checked((int)values[4]),
                (PacketFlags)values[5]));
        }

        return packets;
    }

    private static List<long> ParseLongList(ReadOnlySpan<byte> span)
    {
        var values = new List<long>(180);
        var start = 0;
        for (var i = 0; i <= span.Length; i++)
        {
            if (i != span.Length && span[i] != (byte)',') continue;
            if (i == start) continue;
            if (!Utf8Parser.TryParse(span[start..i], out long value, out var consumed) || consumed != i - start)
            {
                throw new FormatException("索引キャッシュの数値列が不正です");
            }

            values.Add(value);
            start = i + 1;
        }

        return values;
    }

    /// <summary>索引を保存する。書き込み失敗は例外にしない（キャッシュは再生成できる）。</summary>
    public void TryWriteIndex(
        Win32FileIdentity identity,
        MediaToolIdentity tool,
        PacketIndexBuildResult build,
        Action<string>? log)
    {
        try
        {
            var key = ComputeKey(identity, tool, IndexSchema);

            // 書き込み前にサイズを見積もる。上限を超える索引はキャッシュしない
            // （巨大なバッファを確保してから捨てることを避ける）。
            var estimated = IndexHeaderEstimatedBytes;
            foreach (var track in build.Index.Tracks)
            {
                estimated += (long)track.Count * PacketContentEstimatedBytesPerPacket + PacketContentEstimatedOverheadBytes;
            }

            if (estimated > MaximumEntryBytes)
            {
                log?.Invoke("索引キャッシュ: サイズ上限を超えるため保存しません");
                return;
            }

            var limit = (int)Math.Min(MaximumEntryBytes, int.MaxValue);
            var buffer = new LimitedBufferWriter(limit);
            using (var writer = new Utf8JsonWriter(buffer))
            {
                writer.WriteStartObject();
                writer.WriteString("magic", IndexMagic);
                writer.WriteNumber("schema", IndexSchema);
                writer.WriteNumber("indexVersion", PacketIndex.CurrentVersion);
                writer.WriteString("key", key);
                WriteIdentity(writer, identity);
                WriteTool(writer, tool, build.Probe.Result.ToolName, build.Probe.Result.ToolVersion);
                writer.WritePropertyName("movieTimeBase");
                writer.WriteStartObject();
                writer.WriteString("numerator", build.Index.MovieTimeBase.Numerator.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteString("denominator", build.Index.MovieTimeBase.Denominator.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteEndObject();
                writer.WriteString("videoEndPts", build.Index.Video.EndPts.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteString("safeBoundaryPts", BuildBoundaryContent(build.Index.SafeBoundaryPts));
                writer.WriteBoolean("firstVideoPacketIsKey", build.FirstVideoPacketIsKey);
                writer.WriteBoolean("headFrameBoundaryFallback", build.HeadFrameBoundaryFallback);
                writer.WriteString("packetsRead", build.PacketsRead.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteString("payloadBytes", build.PacketPayloadBytes.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteString("nonMonotonicDts", build.NonMonotonicDtsPackets.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteString("unknownStreamPackets", build.UnknownStreamPackets.ToString(System.Globalization.CultureInfo.InvariantCulture));
                writer.WriteStartArray("diagnostics");
                foreach (var diagnostic in build.Diagnostics) writer.WriteStringValue(diagnostic);
                writer.WriteEndArray();
                writer.WriteStartArray("streams");
                foreach (var track in build.Index.Tracks)
                {
                    writer.WriteStartObject();
                    writer.WriteString("index", track.Descriptor.Index.ToString(System.Globalization.CultureInfo.InvariantCulture));
                    writer.WriteString("count", track.Count.ToString(System.Globalization.CultureInfo.InvariantCulture));
                    writer.WritePropertyName("packets");
                    writer.WriteStringValue(BuildPacketContent(track).WrittenSpan);
                    writer.WriteEndObject();
                }

                writer.WriteEndArray();
                writer.WriteEndObject();
            }

            if (buffer.WrittenCount > MaximumEntryBytes) return;
            WriteAtomically(IndexPath(key), buffer.WrittenSpan);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or JsonException or ArgumentException or IndexEntryTooLargeException)
        {
            log?.Invoke("索引キャッシュを保存できません: " + exception.Message);
        }
    }

    /// <summary>索引ヘッダ部分のサイズ見積もり（バイト）。</summary>
    private const long IndexHeaderEstimatedBytes = 8 * 1024;

    /// <summary>1 パケットあたりの索引テキストの見積もり（バイト）。</summary>
    private const long PacketContentEstimatedBytesPerPacket = 32;

    /// <summary>トラックごとの余剰（ヘッダ等）の見積もり（バイト）。</summary>
    private const long PacketContentEstimatedOverheadBytes = 512;

    /// <summary>エントリが上限を超えたことを表す例外。</summary>
    private sealed class IndexEntryTooLargeException : Exception
    {
        public IndexEntryTooLargeException(string message)
            : base(message)
        {
        }
    }

    /// <summary>
    /// 上限を超えたら書かなくするバッファ。
    /// <see cref="ArrayBufferWriter{T}"/> は伸びるだけなので、上限をここで守る。
    /// </summary>
    private sealed class LimitedBufferWriter : IBufferWriter<byte>
    {
        private readonly ArrayBufferWriter<byte> _inner = new(64 * 1024);
        private readonly int _limit;

        public LimitedBufferWriter(int limit) => _limit = limit;

        public int WrittenCount => _inner.WrittenCount;

        public ReadOnlySpan<byte> WrittenSpan => _inner.WrittenSpan;

        public void Advance(int count)
        {
            if (_inner.WrittenCount + count > _limit)
            {
                throw new IndexEntryTooLargeException("索引キャッシュがサイズ上限を超えました");
            }

            _inner.Advance(count);
        }

        public Memory<byte> GetMemory(int sizeHint = 0) => _inner.GetMemory(sizeHint);

        public Span<byte> GetSpan(int sizeHint = 0) => _inner.GetSpan(sizeHint);
    }

    private static ArrayBufferWriter<byte> BuildPacketContent(PacketTrack track)
    {
        // 1 パケット 1 行: pts,dts,duration,pos,size,flags
        var buffer = new ArrayBufferWriter<byte>(Math.Max(64, track.Count * 32));
        Span<byte> number = stackalloc byte[24];
        for (var i = 0; i < track.Count; i++)
        {
            var packet = track.Packets[i];
            // JSON 文字列内でエスケープが不要な区切りだけを使う（読み取り時に生の span をそのまま使える）。
            if (i > 0) Append(buffer, (byte)';');
            AppendNumber(buffer, packet.Pts, number);
            Append(buffer, (byte)',');
            AppendNumber(buffer, packet.Dts, number);
            Append(buffer, (byte)',');
            AppendNumber(buffer, packet.Duration, number);
            Append(buffer, (byte)',');
            AppendNumber(buffer, packet.FileOffset, number);
            Append(buffer, (byte)',');
            AppendNumber(buffer, packet.Size, number);
            Append(buffer, (byte)',');
            AppendNumber(buffer, (long)(packet.Flags), number);
        }

        return buffer;
    }

    private static string BuildBoundaryContent(IReadOnlyList<long> boundaries)
    {
        if (boundaries.Count == 0) return string.Empty;
        var builder = new StringBuilder(boundaries.Count * 8);
        Span<char> number = stackalloc char[24];
        for (var i = 0; i < boundaries.Count; i++)
        {
            if (i > 0) builder.Append(',');
            boundaries[i].TryFormat(number, out var written, provider: System.Globalization.CultureInfo.InvariantCulture);
            builder.Append(number[..written]);
        }

        return builder.ToString();
    }

    private static void AppendNumber(ArrayBufferWriter<byte> buffer, long value, Span<byte> scratch)
    {
        var written = 0;
        if (!Utf8Formatter.TryFormat(value, scratch, out written))
        {
            throw new FormatException("索引キャッシュの数値を書けません");
        }

        var destination = buffer.GetSpan(written);
        scratch[..written].CopyTo(destination);
        buffer.Advance(written);
    }

    private static void Append(ArrayBufferWriter<byte> buffer, byte value)
    {
        var destination = buffer.GetSpan(1);
        destination[0] = value;
        buffer.Advance(1);
    }

    private static void WriteAtomically(string path, ReadOnlySpan<byte> content)
    {
        var directory = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(directory)) Directory.CreateDirectory(directory);
        var tempPath = path + ".tmp-" + Guid.NewGuid().ToString("N");
        try
        {
            using (var stream = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                stream.Write(content);
                stream.Flush(flushToDisk: false);
            }

            File.Move(tempPath, path, overwrite: true);
        }
        finally
        {
            if (File.Exists(tempPath))
            {
                try
                {
                    File.Delete(tempPath);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                }
            }
        }
    }

    private static void WriteIdentity(Utf8JsonWriter writer, Win32FileIdentity identity)
    {
        writer.WriteStartObject("identity");
        writer.WriteString("volumeSerial", identity.VolumeSerial);
        writer.WriteString("fileId", identity.FileId);
        writer.WriteString("size", identity.Size.ToString(System.Globalization.CultureInfo.InvariantCulture));
        writer.WriteString("lastWriteUtcTicks", identity.LastWriteTimeUtc.UtcTicks.ToString(System.Globalization.CultureInfo.InvariantCulture));
        writer.WriteEndObject();
    }

    private static void WriteTool(Utf8JsonWriter writer, MediaToolIdentity tool, string toolName, string toolVersion)
    {
        writer.WriteStartObject("tool");
        writer.WriteString("name", toolName);
        writer.WriteString("version", toolVersion);
        writer.WriteString("path", tool.Path);
        writer.WriteString("size", tool.Size.ToString(System.Globalization.CultureInfo.InvariantCulture));
        writer.WriteString("lastWriteUtcTicks", tool.LastWriteUtcTicks.ToString(System.Globalization.CultureInfo.InvariantCulture));
        writer.WriteEndObject();
    }

    private static bool TryReadIdentity(ref Utf8JsonReader reader, Win32FileIdentity identity)
    {
        if (reader.TokenType != JsonTokenType.StartObject)
        {
            reader.Skip();
            return false;
        }

        var volumeSerial = string.Empty;
        var fileId = string.Empty;
        long size = -1;
        long ticks = -1;
        var hasSize = false;
        var hasTicks = false;
        while (reader.Read() && reader.TokenType == JsonTokenType.PropertyName)
        {
            var name = reader.GetString();
            reader.Read();
            switch (name)
            {
                case "volumeSerial":
                    volumeSerial = reader.TokenType == JsonTokenType.String ? reader.GetString() ?? string.Empty : string.Empty;
                    break;
                case "fileId":
                    fileId = reader.TokenType == JsonTokenType.String ? reader.GetString() ?? string.Empty : string.Empty;
                    break;
                case "size":
                    hasSize = TryReadInt64(ref reader, out size);
                    break;
                case "lastWriteUtcTicks":
                    hasTicks = TryReadInt64(ref reader, out ticks);
                    break;
                default:
                    reader.Skip();
                    break;
            }
        }

        return hasSize
            && hasTicks
            && size == identity.Size
            && ticks == identity.LastWriteTimeUtc.UtcTicks
            && string.Equals(volumeSerial, identity.VolumeSerial, StringComparison.OrdinalIgnoreCase)
            && string.Equals(fileId, identity.FileId, StringComparison.OrdinalIgnoreCase);
    }

    private static bool TryReadTool(ref Utf8JsonReader reader, MediaToolIdentity tool, out string version, out bool matches)
    {
        version = string.Empty;
        matches = false;
        if (reader.TokenType != JsonTokenType.StartObject)
        {
            reader.Skip();
            return false;
        }

        var path = string.Empty;
        long size = -1;
        long ticks = -1;
        var hasSize = false;
        var hasTicks = false;
        while (reader.Read() && reader.TokenType == JsonTokenType.PropertyName)
        {
            var name = reader.GetString();
            reader.Read();
            switch (name)
            {
                case "path":
                    path = reader.TokenType == JsonTokenType.String ? reader.GetString() ?? string.Empty : string.Empty;
                    break;
                case "version":
                    version = reader.TokenType == JsonTokenType.String ? reader.GetString() ?? string.Empty : string.Empty;
                    break;
                case "size":
                    hasSize = TryReadInt64(ref reader, out size);
                    break;
                case "lastWriteUtcTicks":
                    hasTicks = TryReadInt64(ref reader, out ticks);
                    break;
                default:
                    reader.Skip();
                    break;
            }
        }

        matches = hasSize
            && hasTicks
            && size == tool.Size
            && ticks == tool.LastWriteUtcTicks
            && string.Equals(path, tool.Path, StringComparison.OrdinalIgnoreCase);
        return true;
    }

    private static bool TryReadTimeBase(ref Utf8JsonReader reader, out TimeBase timeBase)
    {
        timeBase = default;
        if (reader.TokenType != JsonTokenType.StartObject)
        {
            reader.Skip();
            return false;
        }

        long numerator = 0;
        long denominator = 0;
        var hasNumerator = false;
        var hasDenominator = false;
        while (reader.Read() && reader.TokenType == JsonTokenType.PropertyName)
        {
            var name = reader.GetString();
            reader.Read();
            switch (name)
            {
                case "numerator":
                    hasNumerator = TryReadInt64(ref reader, out numerator);
                    break;
                case "denominator":
                    hasDenominator = TryReadInt64(ref reader, out denominator);
                    break;
                default:
                    reader.Skip();
                    break;
            }
        }

        if (!hasNumerator || !hasDenominator || denominator == 0) return false;
        timeBase = new TimeBase(numerator, denominator);
        return true;
    }

    private static bool TryReadStringArray(ref Utf8JsonReader reader, List<string> destination)
    {
        if (reader.TokenType != JsonTokenType.StartArray) return false;
        while (reader.Read() && reader.TokenType != JsonTokenType.EndArray)
        {
            if (reader.TokenType == JsonTokenType.String) destination.Add(reader.GetString() ?? string.Empty);
        }

        return true;
    }

    private static bool TryReadInt64(ref Utf8JsonReader reader, out long value)
    {
        value = 0;
        if (reader.TokenType == JsonTokenType.String)
        {
            return Utf8Parser.TryParse(reader.ValueSpan, out value, out var consumed) && consumed == reader.ValueSpan.Length;
        }

        if (reader.TokenType == JsonTokenType.Number) return reader.TryGetInt64(out value);
        return false;
    }
}