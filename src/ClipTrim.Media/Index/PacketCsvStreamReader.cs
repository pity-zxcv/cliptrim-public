using System.Buffers.Text;
using ClipTrim.Core;

namespace ClipTrim.Media.Index;

/// <summary>ffprobe のパケット出力をどう扱うか。既定は CSV（JSON より出力が小さく解析が速い）。</summary>
public enum PacketIndexFormat
{
    /// <summary><c>-of csv=p=0</c>。列は stream_index, pts, dts, duration, size, pos, flags の順。</summary>
    Csv = 0,

    /// <summary><c>-of json</c>。<see cref="PacketJsonStreamReader"/> で逐次解析する。</summary>
    Json = 1,
}

/// <summary>
/// <c>ffprobe -show_packets -of csv=p=0</c> の標準出力を、バッファを再利用しながら逐次解析する。
/// <para>
/// 実素材（51,369 パケット）では JSON が 11.97 MB、CSV が 2.15 MB になり、ffprobe 自身の出力書き出しと
/// こちらの解析の両方が軽くなる。CSV の列順は ffprobe の packet セクション定義の順で固定されるため、
/// <c>onPacket</c> へ渡す前に「先頭 7 列が想定どおりで、flags 列が flags の形」を検査する。
/// 想定と違う出力（将来の ffprobe 変更など）では黙って誤った索引を作らず
/// <see cref="MediaToolException"/> を投げる。JSON 経路との一致は試験で固定している。
/// </para>
/// <para>
/// 追加列について: packet の side data（例: AAC の priming を示す "Skip Samples"）を持つ素材では、
/// ffprobe はその行にだけ side data の列を後ろへ足す。実測例:
/// <c>1,-1024,-1024,1024,288,44,KD_,Skip Samples,1024,0,0,0</c>（12 列）。
/// 先頭 7 列の並びは変わらないため、8 列目以降は読み飛ばす。CSV の引用符（<c>"..."</c>）は
/// 区切り文字の判定にだけ考慮し、引用符の中のカンマや改行で行が壊れないようにする。
/// </para>
/// <para>
/// 空の列は「値なし（null）」として扱う。ffprobe は存在しない値を空文字で出力する。
/// </para>
/// </summary>
internal sealed class PacketCsvStreamReader : IPacketStreamParser
{
    /// <summary>索引に使う列数。8 列目以降は side data として読み飛ばす。</summary>
    private const int FieldCount = 7;

    private const int InitialBufferSize = 128 * 1024;

    private byte[] _buffer = new byte[InitialBufferSize];
    private int _filled;
    private long _linesRead;

    /// <summary>未解析データを残したまま書き込み可能領域を返す。</summary>
    public Memory<byte> GetWriteMemory(int minimumSize)
    {
        if (_buffer.Length - _filled < minimumSize)
        {
            var required = Math.Max(_buffer.Length * 2, _filled + minimumSize);
            Array.Resize(ref _buffer, required);
        }

        return _buffer.AsMemory(_filled);
    }

    public void Advance(int count) => _filled += count;

    public int PendingBytes => _filled;

    /// <summary>改行まで解析する。パケット1件を読み終えるたびに <paramref name="onPacket"/> を呼ぶ。</summary>
    public void Parse(bool isFinalBlock, Action<PacketDraft> onPacket)
    {
        if (_filled == 0) return;

        var span = new ReadOnlySpan<byte>(_buffer, 0, _filled);
        var consumed = 0;
        while (consumed < span.Length)
        {
            var lineEnd = FindLineEnd(span.Slice(consumed));
            if (lineEnd < 0)
            {
                if (!isFinalBlock) break;

                // 最終行が改行で終わっていない場合は行として扱う。
                lineEnd = span.Length - consumed;
            }

            ParseLine(TrimCarriageReturn(span.Slice(consumed, lineEnd)), onPacket);
            consumed += lineEnd;
            if (consumed < span.Length && span[consumed] == (byte)'\n') consumed++;
        }

        if (consumed > 0)
        {
            var remaining = _filled - consumed;
            if (remaining > 0) span.Slice(consumed).CopyTo(new Span<byte>(_buffer, 0, remaining));
            _filled = remaining;
        }
    }

    /// <summary>引用符の中の改行を無視して、行の終わり（改行の位置）を返す。見つからなければ -1。</summary>
    private static int FindLineEnd(ReadOnlySpan<byte> span)
    {
        var inQuotes = false;
        for (var i = 0; i < span.Length; i++)
        {
            var value = span[i];
            if (value == (byte)'"')
            {
                // 二重引用符 ("") は引用符の中の引用符。トグルを 2 回繰り返すのと同じ結果になる。
                inQuotes = !inQuotes;
                continue;
            }

            if (value == (byte)'\n' && !inQuotes) return i;
        }

        return -1;
    }

    private static ReadOnlySpan<byte> TrimCarriageReturn(ReadOnlySpan<byte> line) =>
        !line.IsEmpty && line[^1] == (byte)'\r' ? line[..^1] : line;

    private void ParseLine(ReadOnlySpan<byte> line, Action<PacketDraft> onPacket)
    {
        if (line.IsEmpty) return;
        _linesRead++;

        Span<int> starts = stackalloc int[FieldCount];
        Span<int> lengths = stackalloc int[FieldCount];
        var fields = 0;
        var inQuotes = false;
        var fieldStart = 0;
        for (var i = 0; i <= line.Length; i++)
        {
            if (i < line.Length)
            {
                var value = line[i];
                if (value == (byte)'"')
                {
                    inQuotes = !inQuotes;
                    continue;
                }

                if (value != (byte)',' || inQuotes) continue;
            }

            if (fields < FieldCount)
            {
                starts[fields] = fieldStart;
                lengths[fields] = i - fieldStart;
            }

            fields++;
            fieldStart = i + 1;
        }

        if (fields < FieldCount)
        {
            throw new MediaToolException(
                $"ffprobe の CSV 出力の列数が想定（{FieldCount}）より少なくなりました（{_linesRead} 行目、{fields} 列）。"
                + "ffprobe の出力形式が変わった可能性があります。");
        }

        // 列順: stream_index, pts, dts, duration, size, pos, flags。8 列目以降（side data）は使わない。
        var draft = default(PacketDraft);
        if (TryParseInt32(line.Slice(starts[0], lengths[0]), out var streamIndex))
        {
            draft.StreamIndex = streamIndex;
            draft.HasStreamIndex = true;
        }

        if (TryParseInt64(line.Slice(starts[1], lengths[1]), out var pts)) draft.Pts = pts;
        if (TryParseInt64(line.Slice(starts[2], lengths[2]), out var dts)) draft.Dts = dts;
        if (TryParseInt64(line.Slice(starts[3], lengths[3]), out var duration)) draft.Duration = duration;
        if (TryParseInt64(line.Slice(starts[4], lengths[4]), out var size)) draft.Size = size;
        if (TryParseInt64(line.Slice(starts[5], lengths[5]), out var position)) draft.Position = position;

        var flags = line.Slice(starts[6], lengths[6]);
        if (!flags.IsEmpty)
        {
            if (flags.Length >= 1 && flags[0] == (byte)'K') draft.Flags |= PacketFlags.Key;
            if (flags.Length >= 2 && flags[1] == (byte)'D') draft.Flags |= PacketFlags.Discard;

            if (flags.Length > 4)
            {
                throw new MediaToolException(
                    "ffprobe の CSV 出力の flags 列が想定より長くなりました。出力形式が変わった可能性があります。");
            }

            foreach (var value in flags)
            {
                var isUpper = value is >= (byte)'A' and <= (byte)'Z';
                if (isUpper || value == (byte)'_') continue;

                throw new MediaToolException(
                    "ffprobe の CSV 出力の flags 列に想定外の文字がありました。出力形式が変わった可能性があります。");
            }
        }

        onPacket(draft);
    }

    /// <summary>数値列を読む。空列は「値なし」として false を返す。</summary>
    private static bool TryParseInt64(ReadOnlySpan<byte> field, out long value)
    {
        value = 0;
        return !field.IsEmpty && Utf8Parser.TryParse(field, out value, out var consumed) && consumed == field.Length;
    }

    private static bool TryParseInt32(ReadOnlySpan<byte> field, out int value)
    {
        value = 0;
        if (field.IsEmpty) return false;
        if (Utf8Parser.TryParse(field, out value, out var consumed) && consumed == field.Length) return true;
        if (TryParseInt64(field, out var wide) && wide is >= int.MinValue and <= int.MaxValue)
        {
            value = (int)wide;
            return true;
        }

        return false;
    }
}
