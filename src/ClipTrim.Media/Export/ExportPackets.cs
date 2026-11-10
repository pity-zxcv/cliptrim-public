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

    /// <summary>ffprobe の data_hash（"SHA256:..." 形式）からハッシュ本体だけを返す。</summary>
    public string? Sha256 => NormalizeHash(DataHash);

    public static string? NormalizeHash(string? value)
    {
        if (string.IsNullOrEmpty(value)) return null;
        var colon = value.IndexOf(':');
        return colon >= 0 ? value[(colon + 1)..] : value;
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

/// <summary>元動画のパケット列（stream 毎）。ordinal は ffprobe の読み出し順。</summary>
internal sealed class SourcePacketTable
{
    private readonly Dictionary<int, IReadOnlyList<ExportPacket>> _tracks;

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

    public IReadOnlyList<ExportPacket> Track(int streamIndex) =>
        _tracks.TryGetValue(streamIndex, out var track) ? track : Array.Empty<ExportPacket>();

    public int Count(int streamIndex) => Track(streamIndex).Count;

    public ExportPacket? TryGet(int streamIndex, int ordinal)
    {
        var track = Track(streamIndex);
        return ordinal >= 0 && ordinal < track.Count ? track[ordinal] : null;
    }
}
