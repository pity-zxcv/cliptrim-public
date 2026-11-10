using System.Buffers;
using System.Globalization;
using System.Text;
using System.Text.Json;
using ClipTrim.Core;

namespace ClipTrim.Media.Index;

/// <summary>ffprobe が出力しているパケット1件分の生値。</summary>
internal struct PacketDraft
{
    public int StreamIndex;
    public long? Pts;
    public long? Dts;
    public long? Duration;
    public long? Size;
    public long? Position;
    public PacketFlags Flags;
    public bool HasStreamIndex;
}

/// <summary>
/// <c>ffprobe -show_packets -of json</c> の標準出力を、バッファを再利用しながら逐次解析する。
/// <para>
/// 実素材ではパケット JSON が約 11 MiB になる。全体を文字列に読み込んでから
/// <see cref="JsonDocument"/> で解析すると UI メモリーに大きな文字列と DOM が同時に残るため、
/// technical-spec §5 の「索引はストリーミングで構築し、全 JSON を巨大な文字列として保持しない」に従い
/// <see cref="Utf8JsonReader"/> を差分入力モード（isFinalBlock=false）で回す。
/// </para>
/// </summary>
internal sealed class PacketJsonStreamReader : IPacketStreamParser
{
    private const int InitialBufferSize = 256 * 1024;

    private byte[] _buffer = new byte[InitialBufferSize];
    private int _filled;
    private JsonReaderState _state = new(new JsonReaderOptions
    {
        CommentHandling = JsonCommentHandling.Disallow,
        AllowTrailingCommas = false,
    });

    private bool _sawPacketsProperty;
    private bool _inPacketsArray;
    private bool _inPacketObject;
    private string? _fieldName;
    private PacketDraft _draft;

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

    /// <summary>読めたところまで解析する。パケット1件を読み終えるたびに <paramref name="onPacket"/> を呼ぶ。</summary>
    public void Parse(bool isFinalBlock, Action<PacketDraft> onPacket)
    {
        if (_filled == 0 && isFinalBlock) return;

        var span = new ReadOnlySpan<byte>(_buffer, 0, _filled);
        var reader = new Utf8JsonReader(span, isFinalBlock, _state);
        while (reader.Read())
        {
            HandleToken(ref reader, onPacket);
        }

        var consumed = (int)reader.BytesConsumed;
        _state = reader.CurrentState;

        if (consumed > 0)
        {
            span.Slice(consumed).CopyTo(new Span<byte>(_buffer, 0, _filled - consumed));
            _filled -= consumed;
        }
    }

    private void HandleToken(ref Utf8JsonReader reader, Action<PacketDraft> onPacket)
    {
        var depth = reader.CurrentDepth;
        switch (reader.TokenType)
        {
            case JsonTokenType.PropertyName:
                if (_inPacketObject && depth == 3)
                {
                    _fieldName = reader.GetString();
                }
                else if (!_inPacketObject && depth == 1)
                {
                    _sawPacketsProperty = string.Equals(reader.GetString(), "packets", StringComparison.Ordinal);
                }

                break;

            case JsonTokenType.StartArray:
                if (depth == 1 && _sawPacketsProperty)
                {
                    _inPacketsArray = true;
                    _sawPacketsProperty = false;
                }

                break;

            case JsonTokenType.StartObject:
                if (depth == 2 && _inPacketsArray)
                {
                    _inPacketObject = true;
                    _fieldName = null;
                    _draft = default;
                }

                break;

            case JsonTokenType.EndObject:
                if (_inPacketObject && depth == 2)
                {
                    _inPacketObject = false;
                    onPacket(_draft);
                }

                break;

            case JsonTokenType.EndArray:
                if (_inPacketsArray && depth == 1) _inPacketsArray = false;
                break;

            case JsonTokenType.Number:
            case JsonTokenType.String:
                if (_inPacketObject && depth == 3) AssignValue(ref reader);
                break;
        }
    }

    private void AssignValue(ref Utf8JsonReader reader)
    {
        switch (_fieldName)
        {
            case "stream_index":
                if (TryToInt32(ref reader, out var streamIndex))
                {
                    _draft.StreamIndex = streamIndex;
                    _draft.HasStreamIndex = true;
                }

                break;

            case "pts":
                if (TryToInt64(ref reader, out var pts)) _draft.Pts = pts;
                break;

            case "dts":
                if (TryToInt64(ref reader, out var dts)) _draft.Dts = dts;
                break;

            case "duration":
                if (TryToInt64(ref reader, out var duration)) _draft.Duration = duration;
                break;

            case "size":
                if (TryToInt64(ref reader, out var size)) _draft.Size = size;
                break;

            case "pos":
                if (TryToInt64(ref reader, out var position)) _draft.Position = position;
                break;

            case "flags":
                if (reader.TokenType == JsonTokenType.String) ParseFlags(reader.GetString(), ref _draft);
                break;
        }
    }

    /// <summary>
    /// ffprobe の flags は 3 文字（例 "K__"）。1文字目が K（ランダムアクセス開始点）、2文字目が D（demux で破棄）。
    /// 長さが 2 以下の古い形式にも耐えるよう、文字位置で判定する。
    /// </summary>
    internal static void ParseFlags(string? flags, ref PacketDraft draft)
    {
        if (string.IsNullOrEmpty(flags)) return;
        if (flags.Length >= 1 && flags[0] == 'K') draft.Flags |= PacketFlags.Key;
        if (flags.Length >= 2 && flags[1] == 'D') draft.Flags |= PacketFlags.Discard;
    }

    private static bool TryToInt32(ref Utf8JsonReader reader, out int value)
    {
        if (reader.TokenType == JsonTokenType.Number && reader.TryGetInt32(out value)) return true;
        if (TryToInt64(ref reader, out var wide) && wide is >= int.MinValue and <= int.MaxValue)
        {
            value = (int)wide;
            return true;
        }

        value = 0;
        return false;
    }

    /// <summary>ffprobe は pos / size を文字列で出すため、数値と文字列の両方を受ける。</summary>
    private static bool TryToInt64(ref Utf8JsonReader reader, out long value)
    {
        if (reader.TokenType == JsonTokenType.Number && reader.TryGetInt64(out value)) return true;
        if (reader.TokenType == JsonTokenType.String)
        {
            var text = reader.GetString();
            if (!string.IsNullOrEmpty(text) && long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out value)) return true;
        }

        value = 0;
        return false;
    }
}