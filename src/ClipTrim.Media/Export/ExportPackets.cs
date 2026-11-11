using System.Text.Json;

namespace ClipTrim.Media.Export;

/// <summary>ffprobe が返す圧縮パケット1件（検証用）。payload は file offset とサイズで特定する。</summary>
internal sealed record ExportPacket(
    int StreamIndex,
    long Pts,
    long Dts,
    long Duration,
    long Position,
    int Size,
    string Flags,
    string? DataHash)
{
    public bool IsKey => Flags.Contains('K', StringComparison.Ordinal);

    public long EndPts => Pts + Duration;

    /// <summary>
    /// MP4 の編集情報で「提示しない」とされた先頭サンプル数（ffprobe の skip_samples）。
    /// 音声の priming を物理保持した出力では、先頭パケットが丸ごと非提示になるため、
    /// 提示原点を Pts + SkipSamples で確認する。
    /// </summary>
    public int SkipSamples { get; init; }

    /// <summary>ffprobe の data_hash（"SHA256:..." 形式）からハッシュ本体だけを返す。</summary>
    public string? Sha256 => NormalizeHash(DataHash);

    public static string? NormalizeHash(string? value)
    {
        if (string.IsNullOrEmpty(value)) return null;
        var colon = value.IndexOf(':');
        return colon >= 0 ? value[(colon + 1)..] : value;
    }

    /// <summary>
    /// ffprobe の compact 出力（`packet|stream_index=0|pts=0|...`）を読み取る（検証の高速経路）。
    /// <para>
    /// 列名を持つため、CSV のように列順の取り違えが起きない。パケットに付く side data は
    /// 同じ行に `side_datum/...` として足されるだけなので、必要なキーだけを拾えばよい。
    /// 必要なキーが欠ける・数値でない・pos+size がファイル長を超える、といった想定外では
    /// null を返し、呼び出し側は JSON 経路へ戻す（誤った値を黙って使わない）。
    /// </para>
    /// </summary>
    public static List<ExportPacket>? TryParsePacketsCompact(string text, long fileLength)
    {
        var packets = new List<ExportPacket>(64 * 1024);
        var cursor = 0;
        while (cursor < text.Length)
        {
            var lineEnd = text.IndexOf('\n', cursor);
            if (lineEnd < 0) lineEnd = text.Length;
            var line = text.AsSpan(cursor, lineEnd - cursor);
            cursor = lineEnd + 1;
            if (!line.IsEmpty && line[^1] == '\r') line = line[..^1];
            if (line.IsEmpty) continue;
            if (!line.StartsWith("packet|", StringComparison.Ordinal)) return null;

            long streamIndex = -1;
            long pts = 0;
            long dts = 0;
            long duration = 0;
            long size = -1;
            long position = -1;
            var skipSamples = 0;
            ReadOnlySpan<char> flags = default;
            var found = 0;

            var rest = line[7..];
            while (!rest.IsEmpty)
            {
                var separator = rest.IndexOf('|');
                var segment = separator < 0 ? rest : rest[..separator];
                rest = separator < 0 ? default : rest[(separator + 1)..];
                if (segment.IsEmpty) continue;
                var equals = segment.IndexOf('=');
                if (equals <= 0) return null;
                var key = segment[..equals];
                var value = segment[(equals + 1)..];
                if (key.SequenceEqual("stream_index")) { if (!TryParseLong(value, out streamIndex)) return null; found++; }
                else if (key.SequenceEqual("pts")) { if (!TryParseLong(value, out pts)) return null; found++; }
                else if (key.SequenceEqual("dts")) { if (!TryParseLong(value, out dts)) return null; found++; }
                else if (key.SequenceEqual("duration")) { if (!TryParseLong(value, out duration)) return null; found++; }
                else if (key.SequenceEqual("size")) { if (!TryParseLong(value, out size)) return null; found++; }
                else if (key.SequenceEqual("pos")) { if (!TryParseLong(value, out position)) return null; found++; }
                else if (key.SequenceEqual("flags")) { flags = value; found++; }
                else if (key.EndsWith(":skip_samples", StringComparison.Ordinal) || key.SequenceEqual("skip_samples"))
                {
                    // side data（編集情報による非提示サンプル数）。読めなくても致命的ではない。
                    if (TryParseLong(value, out var parsed) && parsed > 0 && parsed <= int.MaxValue) skipSamples = (int)parsed;
                }
            }

            if (found != 7) return null;
            if (streamIndex < 0 || size <= 0 || position < 0 || position + size > fileLength) return null;
            if (!LooksLikeFlags(flags)) return null;
            packets.Add(new ExportPacket(checked((int)streamIndex), pts, dts, duration, position, checked((int)size), flags.ToString(), null)
            {
                SkipSamples = skipSamples,
            });
        }

        return packets;
    }

    private static bool TryParseLong(ReadOnlySpan<char> text, out long value) =>
        long.TryParse(text, System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out value);

    private static bool TryParseInt(ReadOnlySpan<char> text, out int value)
    {
        value = 0;
        if (!long.TryParse(text, System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out var parsed)) return false;
        if (parsed < int.MinValue || parsed > int.MaxValue) return false;
        value = (int)parsed;
        return true;
    }

    /// <summary>ffprobe の flags は K/D/A/_ の短い並び（例 K__）。別物なら CSV 経路をあきらめる。</summary>
    private static bool LooksLikeFlags(ReadOnlySpan<char> flags)
    {
        if (flags.Length is < 1 or > 4) return false;
        foreach (var character in flags)
        {
            if (character is not ('K' or 'D' or 'A' or '_')) return false;
        }

        return true;
    }

    /// <summary>ffprobe のパケット JSON を読み取る。検証では data_hash 付きで読む。</summary>
    public static List<ExportPacket> ParsePackets(string json)
    {
        using var document = JsonDocument.Parse(json);
        var packets = new List<ExportPacket>(64 * 1024);
        if (!document.RootElement.TryGetProperty("packets", out var array)) return packets;
        foreach (var element in array.EnumerateArray())
        {
            packets.Add(new ExportPacket(
                ReadInt32(element, "stream_index"),
                ReadInt64(element, "pts"),
                ReadInt64(element, "dts"),
                ReadInt64(element, "duration"),
                ReadInt64(element, "pos"),
                ReadInt32(element, "size"),
                ReadString(element, "flags"),
                ReadString(element, "data_hash")));
        }

        return packets;
    }

    private static int ReadInt32(JsonElement element, string name) => (int)ReadInt64(element, name);

    private static long ReadInt64(JsonElement element, string name)
    {
        if (element.ValueKind != JsonValueKind.Object || !element.TryGetProperty(name, out var value)) return 0;
        if (value.ValueKind == JsonValueKind.Number && value.TryGetInt64(out var number)) return number;
        if (value.ValueKind == JsonValueKind.String
            && long.TryParse(value.GetString(), System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out var parsed))
        {
            return parsed;
        }

        return 0;
    }

    private static string ReadString(JsonElement element, string name)
    {
        if (element.ValueKind != JsonValueKind.Object || !element.TryGetProperty(name, out var value)) return string.Empty;
        return value.ValueKind == JsonValueKind.String ? value.GetString() ?? string.Empty : string.Empty;
    }
}

/// <summary>
/// 元動画のパケット列（stream 毎）。ordinal は ffprobe の読み出し順。
/// </summary>
/// <remarks>
/// moov のサンプル表から読む場合は、パケット列を実体化せず必要になった時点で
/// サンプル表から組み立てる。実体化すると、長尺録画で「サンプル表」と
/// 「パケット列」が同時にメモリ乗って二重になるため。
/// </remarks>
internal sealed class SourcePacketTable
{
    private readonly Dictionary<int, IReadOnlyList<ExportPacket>>? _tracks;
    private readonly Dictionary<int, Mp4SampleTrack>? _sampleTracks;

    public SourcePacketTable(IEnumerable<ExportPacket> packets)
    {
        var grouped = new Dictionary<int, List<ExportPacket>>();
        foreach (var packet in packets)
        {
            if (!grouped.TryGetValue(packet.StreamIndex, out var list))
            {
                list = new List<ExportPacket>();
                grouped.Add(packet.StreamIndex, list);
            }

            list.Add(packet);
        }

        _tracks = grouped.ToDictionary(pair => pair.Key, pair => (IReadOnlyList<ExportPacket>)pair.Value);
    }

    /// <summary>moov のサンプル表を直接引く（パケット列を作らない）。</summary>
    public SourcePacketTable(IReadOnlyDictionary<int, Mp4SampleTrack> sampleTracks)
    {
        _sampleTracks = new Dictionary<int, Mp4SampleTrack>(sampleTracks);
    }

    public ExportPacket? TryGet(int streamIndex, int ordinal)
    {
        if (_sampleTracks is not null)
        {
            if (!_sampleTracks.TryGetValue(streamIndex, out var track)) return null;
            if (ordinal < 0 || ordinal >= track.SampleCount) return null;
            var sample = track.SampleAt(ordinal);
            return new ExportPacket(
                streamIndex,
                sample.Pts,
                sample.Dts,
                sample.Duration,
                sample.Position,
                sample.Size,
                sample.IsKey ? "K__" : "___",
                null);
        }

        if (_tracks is null || !_tracks.TryGetValue(streamIndex, out var list)) return null;
        return ordinal >= 0 && ordinal < list.Count ? list[ordinal] : null;
    }
}
