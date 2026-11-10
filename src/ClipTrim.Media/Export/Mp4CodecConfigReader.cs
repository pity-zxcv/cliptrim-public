using System.Buffers.Binary;
using System.Text;

namespace ClipTrim.Media.Export;

/// <summary>MP4 のサンプルエントリーから読んだ codec config（hvcC / esds）。</summary>
internal sealed record Mp4CodecConfig(string Format, byte[] ConfigBytes, int ConfigSize);

/// <summary>MP4 のトラック種類ごとの codec config スナップショット。</summary>
internal sealed record Mp4CodecConfigSnapshot(
    IReadOnlyList<Mp4CodecConfig> Videos,
    IReadOnlyList<Mp4CodecConfig> Audios);

/// <summary>
/// MP4 の stsd を読み、映像の hvcC・音声の esds の実バイト列を取り出す。
/// <para>
/// ffprobe は extradata のバイト列を返さないため、codec config の維持を最終確認するには
/// コンテナーを直接読む必要がある（technical-spec §6）。読み取り専用で、元動画も出力も変更しない。
/// </para>
/// </summary>
internal static class Mp4CodecConfigReader
{
    private static readonly HashSet<string> ContainerBoxes = new(StringComparer.Ordinal)
    {
        "moov", "trak", "mdia", "minf", "stbl",
    };

    private static readonly HashSet<string> VideoFormats = new(StringComparer.Ordinal)
    {
        "hvc1", "hev1", "hvc2", "hev2",
    };

    public static Mp4CodecConfigSnapshot? TryRead(string path)
    {
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            var length = stream.Length;
            var videos = new List<Mp4CodecConfig>();
            var audios = new List<Mp4CodecConfig>();

            // トップレベルのボックスをシークで辿る。MP4 の moov は末尾にある場合があるため、
            // 先頭数十 MiB だけを見る方式にしない。
            var position = 0L;
            var guard = 0;
            while (position + 8 <= length && guard++ < 100_000)
            {
                stream.Position = position;
                var header = new byte[16];
                if (stream.Read(header, 0, 8) != 8) break;
                var size = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(0, 4));
                var type = Encoding.ASCII.GetString(header, 4, 4);
                long headerSize = 8;
                if (size == 1)
                {
                    if (stream.Read(header, 8, 8) != 8) break;
                    var largeSize = BinaryPrimitives.ReadUInt64BigEndian(header.AsSpan(8, 8));
                    size = largeSize > uint.MaxValue ? 0 : (uint)largeSize;
                    headerSize = 16;
                }
                else if (size == 0)
                {
                    size = (uint)Math.Min(length - position, uint.MaxValue);
                }

                if (size < headerSize) break;
                var boxEnd = Math.Min(position + size, length);
                if (type == "moov")
                {
                    ScanBoxes(stream, position + headerSize, boxEnd, videos, audios, depth: 0, out _);
                    break;
                }

                if (boxEnd <= position) break;
                position = boxEnd;
            }

            return new Mp4CodecConfigSnapshot(videos, audios);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or ArgumentException)
        {
            return null;
        }
    }

    private static void ScanBoxes(
        FileStream stream,
        long start,
        long end,
        List<Mp4CodecConfig> videos,
        List<Mp4CodecConfig> audios,
        int depth,
        out string? handlerType)
    {
        handlerType = null;
        if (depth > 12) return;
        var position = start;
        while (position + 8 <= end)
        {
            stream.Position = position;
            var header = new byte[16];
            if (stream.Read(header, 0, 8) != 8) return;
            var size = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(0, 4));
            var type = Encoding.ASCII.GetString(header, 4, 4);
            long headerSize = 8;
            if (size == 1)
            {
                if (stream.Read(header, 8, 8) != 8) return;
                size = BinaryPrimitives.ReadUInt64BigEndian(header.AsSpan(8, 8)) is var largeSize && largeSize <= long.MaxValue
                    ? (uint)Math.Min(largeSize, (ulong)end)
                    : 0;
                headerSize = 16;
            }
            else if (size == 0)
            {
                size = (uint)Math.Min(end - position, uint.MaxValue);
            }

            if (size < headerSize) return;
            var boxEnd = Math.Min(position + size, end);
            var payloadStart = position + headerSize;
            var payloadLength = boxEnd - payloadStart;
            if (payloadLength < 0) return;

            if (ContainerBoxes.Contains(type))
            {
                ScanBoxes(stream, payloadStart, boxEnd, videos, audios, depth + 1, out var childHandler);
                if (!string.IsNullOrEmpty(childHandler)) handlerType = childHandler;
            }
            else if (type == "hdlr" && payloadLength >= 12)
            {
                stream.Position = payloadStart + 8;
                var handler = new byte[4];
                if (stream.Read(handler, 0, 4) == 4) handlerType = Encoding.ASCII.GetString(handler);
            }
            else if (type == "stsd")
            {
                ReadSampleDescriptions(stream, payloadStart, boxEnd, handlerType ?? string.Empty, videos, audios);
            }

            position = boxEnd;
        }
    }

    private static void ReadSampleDescriptions(
        FileStream stream,
        long payloadStart,
        long boxEnd,
        string handlerType,
        List<Mp4CodecConfig> videos,
        List<Mp4CodecConfig> audios)
    {
        if (payloadStart + 8 > boxEnd) return;
        stream.Position = payloadStart + 4; // version/flags
        var countBytes = new byte[4];
        if (stream.Read(countBytes, 0, 4) != 4) return;
        var entryCount = BinaryPrimitives.ReadUInt32BigEndian(countBytes);
        var position = payloadStart + 8;
        for (var index = 0; index < entryCount && position + 8 <= boxEnd; index++)
        {
            stream.Position = position;
            var header = new byte[8];
            if (stream.Read(header, 0, 8) != 8) return;
            var entrySize = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(0, 4));
            var format = Encoding.ASCII.GetString(header, 4, 4);
            if (entrySize < 8) return;
            var entryEnd = Math.Min(position + entrySize, boxEnd);
            var entryPayload = position + 8;
            if (VideoFormats.Contains(format))
            {
                // VisualSampleEntry は 8 バイトヘッダーの後 70 バイトの固定部を持つ。
                var childStart = entryPayload + 70;
                var config = ReadChildConfig(stream, childStart, entryEnd, "hvcC");
                videos.Add(new Mp4CodecConfig(format, config ?? Array.Empty<byte>(), config?.Length ?? 0));
            }
            else if (format == "mp4a")
            {
                // AudioSampleEntry は 8 バイトヘッダーの後 20 バイトの固定部を持つ。
                var childStart = entryPayload + 20;
                var config = ReadChildConfig(stream, childStart, entryEnd, "esds");
                audios.Add(new Mp4CodecConfig(format, config ?? Array.Empty<byte>(), config?.Length ?? 0));
            }
            else if (handlerType == "vide")
            {
                videos.Add(new Mp4CodecConfig(format, Array.Empty<byte>(), 0));
            }
            else if (handlerType == "soun")
            {
                audios.Add(new Mp4CodecConfig(format, Array.Empty<byte>(), 0));
            }

            position = entryEnd;
        }
    }

    private static byte[]? ReadChildConfig(FileStream stream, long start, long end, string wantedType)
    {
        var position = start;
        while (position + 8 <= end)
        {
            stream.Position = position;
            var header = new byte[8];
            if (stream.Read(header, 0, 8) != 8) return null;
            var size = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(0, 4));
            var type = Encoding.ASCII.GetString(header, 4, 4);
            if (size < 8) return null;
            var boxEnd = Math.Min(position + size, end);
            if (type == wantedType)
            {
                var length = (int)Math.Max(0, boxEnd - position - 8);
                if (length == 0) return Array.Empty<byte>();
                var payload = new byte[length];
                stream.Position = position + 8;
                var read = 0;
                while (read < length)
                {
                    var chunk = stream.Read(payload, read, length - read);
                    if (chunk <= 0) return null;
                    read += chunk;
                }

                return payload;
            }

            position = boxEnd;
        }

        return null;
    }
}
