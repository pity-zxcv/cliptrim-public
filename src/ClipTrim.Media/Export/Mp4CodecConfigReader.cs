using System.Buffers.Binary;
using System.Text;

namespace ClipTrim.Media.Export;

/// <summary>MP4 のサンプルエントリーから読んだ codec config。</summary>
/// <param name="Format">サンプルエントリーの形式（"hev1" / "mp4a" など）。</param>
/// <param name="ConfigBytes">
/// 比較対象の実バイト。映像は hvcC の payload、音声は esds 内の
/// AudioSpecificConfig（DecoderSpecificInfo の実バイト）。
/// </param>
/// <param name="ConfigSize"><paramref name="ConfigBytes"/> の長さ。</param>
/// <param name="HandlerType">
/// トラックの handler 種別（"vide" / "soun" / "hint" など）。stsd のsample entry 形式から
/// 判別できないときの所属の手掛かりになる。
/// </param>
/// <param name="TrackOrdinal">
/// 同じ handler 種別の中でのトラックの並び番号。照合を添字ではなくトラックで対応させるために使う。
/// </param>
/// <param name="Parsed">
/// 実バイトを取り出せたか。false のまま照合すると「空 vs 空」で必ず一致するため、
/// 検証側では不一致として扱う（取り出せなかったことを隠さない）。
/// </param>
internal sealed record Mp4CodecConfig(
    string Format,
    byte[] ConfigBytes,
    int ConfigSize,
    string HandlerType = "",
    int TrackOrdinal = 0,
    bool Parsed = true);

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

    /// <summary>SampleEntry の固定部（reserved 6 バイト + data_reference_index 2 バイト）。</summary>
    private const int SampleEntryFixedBytes = 8;

    /// <summary>VisualSampleEntry の固定部（子ボックスの前）。</summary>
    private const int VisualSampleEntryFixedBytes = 70;

    /// <summary>AudioSampleEntry の固定部（子ボックスの前）。</summary>
    private const int AudioSampleEntryFixedBytes = 20;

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
                long size = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(0, 4));
                var type = Encoding.ASCII.GetString(header, 4, 4);
                long headerSize = 8;
                if (size == 1)
                {
                    if (stream.Read(header, 8, 8) != 8) break;
                    var largeSize = BinaryPrimitives.ReadUInt64BigEndian(header.AsSpan(8, 8));
                    if (largeSize > long.MaxValue) break;
                    size = (long)largeSize;
                    headerSize = 16;
                }
                else if (size == 0)
                {
                    size = length - position;
                }

                if (size < headerSize) break;
                var boxEnd = Math.Min(position + size, length);
                if (type == "moov")
                {
                    ScanBoxes(stream, position + headerSize, boxEnd, videos, audios, depth: 0, inheritedHandler: string.Empty);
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
        string inheritedHandler)
    {
        if (depth > 12) return;
        // handler 種別は mdia 直下の hdlr で決まり、その下（minf → stbl → stsd）へ継承する。
        // 継承しないと stsd を読んだ时会う handler が空になり、種別で判別する分岐に到達しない。
        var handlerType = inheritedHandler;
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
                ScanBoxes(stream, payloadStart, boxEnd, videos, audios, depth + 1, handlerType);
            }
            else if (type == "hdlr" && payloadLength >= 12)
            {
                stream.Position = payloadStart + 8;
                var handler = new byte[4];
                if (stream.Read(handler, 0, 4) == 4) handlerType = Encoding.ASCII.GetString(handler);
            }
            else if (type == "stsd")
            {
                ReadSampleDescriptions(stream, payloadStart, boxEnd, handlerType, videos, audios);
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
                // VisualSampleEntry は SampleEntry の固定部 8 バイト + 映像の固定部 70 バイトの後に
                // 子ボックス（hvcC など）が続く。
                var childStart = entryPayload + SampleEntryFixedBytes + VisualSampleEntryFixedBytes;
                var config = ReadChildConfig(stream, childStart, entryEnd, "hvcC");
                videos.Add(new Mp4CodecConfig(
                    format,
                    config ?? Array.Empty<byte>(),
                    config?.Length ?? 0,
                    handlerType,
                    videos.Count,
                    Parsed: config is not null));
            }
            else if (format == "mp4a")
            {
                // AudioSampleEntry は SampleEntry の固定部 8 バイト + 音声の固定部 20 バイトの後に
                // 子ボックス（esds など）が続く。
                var childStart = entryPayload + SampleEntryFixedBytes + AudioSampleEntryFixedBytes;
                var esds = ReadChildConfig(stream, childStart, entryEnd, "esds");
                // 比較するのは esds 全体ではなく中の AudioSpecificConfig（実際のデコーダ設定）。
                // esds のラッパーは書き出し側で再生成され、平均ビットレート等に差が出るため。
                var asc = esds is null ? null : ExtractAudioSpecificConfig(esds);
                audios.Add(new Mp4CodecConfig(
                    format,
                    asc ?? Array.Empty<byte>(),
                    asc?.Length ?? 0,
                    handlerType,
                    audios.Count,
                    Parsed: asc is not null));
            }
            else if (handlerType == "vide")
            {
                // 未対応の映像（hvc1/hev1/hvc2/hev2 以外）。所属だけ記録する。
                videos.Add(new Mp4CodecConfig(format, Array.Empty<byte>(), 0, handlerType, videos.Count));
            }
            else if (handlerType == "soun")
            {
                // 未対応の音声（mp4a 以外）。
                audios.Add(new Mp4CodecConfig(format, Array.Empty<byte>(), 0, handlerType, audios.Count));
            }

            position = entryEnd;
        }
    }

    /// <summary>
    /// esds の中から AudioSpecificConfig（DecoderSpecificInfo の実バイト）を取り出す。
    /// </summary>
    /// <remarks>
    /// esds のラッパー（デスクリプタの長さ表現や平均ビットレート）は書き出し側で再生成され、
    /// 実際に比較すべきなのはその中の DecoderSpecificInfo だけ。
    /// 取り出せなかったときは null を返す（呼び出し側は「読めなかった」として扱う）。
    /// </remarks>
    private static byte[]? ExtractAudioSpecificConfig(byte[] esds)
    {
        // esds: version/flags(4) の後に ES_Descriptor が続く。
        var position = 4;
        if (position + 2 > esds.Length) return null;
        if (esds[position++] != 0x03) return null;   // ES_DescrTag
        var length = ReadDescriptorLength(esds, ref position);
        if (length < 0) return null;
        var end = position + length;
        if (end > esds.Length) return null;

        // ES_ID(2) + flags(1) + 依存フラグ
        if (position + 3 > end) return null;
        var flags = esds[position + 2];
        position += 3;
        if ((flags & 0x80) != 0) position += 2;   // dependsOn_ES_ID
        if ((flags & 0x40) != 0)
        {
            if (position >= end) return null;
            position += 1 + esds[position];        // URLstring
        }

        if ((flags & 0x20) != 0) position += 2;   // OCR_ES_Id
        return FindDecoderSpecificInfo(esds, position, end);
    }

    /// <summary>デスクリプタの列から DecoderSpecificInfo（タグ 0x05）の実バイトを探す。</summary>
    private static byte[]? FindDecoderSpecificInfo(byte[] data, int start, int end)
    {
        var position = start;
        while (position + 2 <= end)
        {
            var tag = data[position++];
            var length = ReadDescriptorLength(data, ref position);
            if (length < 0 || position + length > end) return null;
            if (tag == 0x04)
            {
                // DecoderConfigDescriptor: 固定部 13 バイトの後に子デスクリプタが続く。
                if (position + 13 > end) return null;
                return FindDecoderSpecificInfo(data, position + 13, position + length);
            }

            if (tag == 0x05)
            {
                var payload = new byte[length];
                Array.Copy(data, position, payload, 0, length);
                return payload;
            }

            position += length;
        }

        return null;
    }

    /// <summary>デスクリプタの長さ（拡張形式・上位ビットが継続フラグ）。</summary>
    private static int ReadDescriptorLength(byte[] data, ref int position)
    {
        var value = 0;
        for (var index = 0; index < 4; index++)
        {
            if (position >= data.Length) return -1;
            var current = data[position++];
            value = (value << 7) | (current & 0x7F);
            if ((current & 0x80) == 0) return value;
        }

        return -1;
    }

    private static byte[]? ReadChildConfig(FileStream stream, long start, long end, string wantedType)    {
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
