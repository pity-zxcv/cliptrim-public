using System.Globalization;
using System.Text.Json;
using ClipTrim.Core.Time;

namespace ClipTrim.Media.Probe;

/// <summary>ffprobe の format セクション。</summary>
public sealed record FfprobeFormatInfo(
    string FormatName,
    string FormatLongName,
    string? Duration,
    string? StartTime,
    long? Size,
    long? BitRate,
    string? MajorBrand,
    string? CompatibleBrands,
    string? Encoder);

/// <summary>ffprobe の stream セクション1件分。必要な項目だけを明示的に持つ。</summary>
public sealed record FfprobeStreamInfo
{
    public required int Index { get; init; }

    public required string CodecType { get; init; }

    public required string CodecName { get; init; }

    public required string CodecLongName { get; init; }

    public required string Profile { get; init; }

    /// <summary>例: "hev1" / "hvc1" / "mp4a"。codec config の同一性判断の一部に使う。</summary>
    public required string CodecTagString { get; init; }

    public required string CodecTag { get; init; }

    public int Width { get; init; }

    public int Height { get; init; }

    public int CodedWidth { get; init; }

    public int CodedHeight { get; init; }

    public int HasBFrames { get; init; }

    public required string PixelFormat { get; init; }

    public int? Level { get; init; }

    public required string ColorRange { get; init; }

    public required string ColorSpace { get; init; }

    public required string ColorTransfer { get; init; }

    public required string ColorPrimaries { get; init; }

    public required string SampleAspectRatio { get; init; }

    public required string DisplayAspectRatio { get; init; }

    public required string RFrameRate { get; init; }

    public required string AverageFrameRate { get; init; }

    /// <summary>stream の time_base。映像は本素材で 1/15360。</summary>
    public required TimeBase TimeBase { get; init; }

    public required string TimeBaseText { get; init; }

    public long? StartPts { get; init; }

    public long? DurationTicks { get; init; }

    public long? BitRate { get; init; }

    public long? FrameCount { get; init; }

    public int ExtradataSize { get; init; }

    public int SampleRate { get; init; }

    public int Channels { get; init; }

    public required string ChannelLayout { get; init; }

    public int? InitialPadding { get; init; }

    public required string? Language { get; init; }

    public required string? HandlerName { get; init; }

    public required string? TrackName { get; init; }

    public bool IsDefault { get; init; }

    public bool IsVideo => string.Equals(CodecType, "video", StringComparison.OrdinalIgnoreCase);

    public bool IsAudio => string.Equals(CodecType, "audio", StringComparison.OrdinalIgnoreCase);

    /// <summary>ffprobe の duration / nb_frames が無い場合に備えた近似フレームレート。</summary>
    public double? FrameRateValue => ParseRational(RFrameRate) ?? ParseRational(AverageFrameRate);

    /// <summary>"240/1" 形式を数値にする。0 や "0/0" は null。</summary>
    public static double? ParseRational(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return null;
        var span = text.AsSpan().Trim();
        var slash = span.IndexOf('/');
        if (slash < 0)
        {
            return double.TryParse(span, NumberStyles.Float, CultureInfo.InvariantCulture, out var single) && single > 0 ? single : null;
        }

        if (!long.TryParse(span[..slash], NumberStyles.Integer, CultureInfo.InvariantCulture, out var numerator)) return null;
        if (!long.TryParse(span[(slash + 1)..], NumberStyles.Integer, CultureInfo.InvariantCulture, out var denominator)) return null;
        if (denominator == 0 || numerator <= 0) return null;
        return (double)numerator / denominator;
    }
}

/// <summary>
/// ffprobe の JSON 出力（-show_format -show_streams）を読み取った結果。
/// <para>
/// JSON 全体は数 KiB 程度なので文字列として保持してよい。パケット一覧（十数 MiB）は
/// <see cref="ClipTrim.Media.Index.FfprobePacketIndexer"/> がストリーミングで読む。
/// </para>
/// </summary>
public sealed record FfprobeDocument(FfprobeFormatInfo Format, IReadOnlyList<FfprobeStreamInfo> Streams)
{
    public IReadOnlyList<FfprobeStreamInfo> VideoStreams =>
        Streams.Where(s => s.IsVideo).ToList();

    public IReadOnlyList<FfprobeStreamInfo> AudioStreams =>
        Streams.Where(s => s.IsAudio).ToList();

    public FfprobeStreamInfo? PrimaryVideo => Streams.FirstOrDefault(s => s.IsVideo);

    /// <summary>ffprobe の JSON 文字列を読み取る。</summary>
    public static FfprobeDocument Parse(string json)
    {
        if (string.IsNullOrWhiteSpace(json)) throw new MediaInputException("ffprobe の出力が空でした。");

        JsonDocument document;
        try
        {
            document = JsonDocument.Parse(json);
        }
        catch (JsonException ex)
        {
            throw new MediaInputException("ffprobe の出力を JSON として読み取れませんでした。", ex);
        }

        using (document)
        {
            var root = document.RootElement;
            var format = root.TryGetProperty("format", out var formatElement)
                ? ParseFormat(formatElement)
                : new FfprobeFormatInfo(string.Empty, string.Empty, null, null, null, null, null, null, null);

            var streams = new List<FfprobeStreamInfo>();
            if (root.TryGetProperty("streams", out var streamsElement) && streamsElement.ValueKind == JsonValueKind.Array)
            {
                foreach (var streamElement in streamsElement.EnumerateArray())
                {
                    streams.Add(ParseStream(streamElement));
                }
            }

            return new FfprobeDocument(format, streams);
        }
    }

    private static FfprobeFormatInfo ParseFormat(JsonElement element)
    {
        var tags = ReadObject(element, "tags");
        return new FfprobeFormatInfo(
            ReadString(element, "format_name") ?? string.Empty,
            ReadString(element, "format_long_name") ?? string.Empty,
            ReadString(element, "duration"),
            ReadString(element, "start_time"),
            ReadInt64(element, "size"),
            ReadInt64(element, "bit_rate"),
            ReadString(tags, "major_brand"),
            ReadString(tags, "compatible_brands"),
            ReadString(tags, "encoder"));
    }

    private static FfprobeStreamInfo ParseStream(JsonElement element)
    {
        var timeBaseText = ReadString(element, "time_base") ?? "1/1000";
        var tags = ReadObject(element, "tags");
        var disposition = ReadObject(element, "disposition");

        return new FfprobeStreamInfo
        {
            Index = (int)(ReadInt64(element, "index") ?? 0),
            CodecType = ReadString(element, "codec_type") ?? string.Empty,
            CodecName = ReadString(element, "codec_name") ?? string.Empty,
            CodecLongName = ReadString(element, "codec_long_name") ?? string.Empty,
            Profile = ReadString(element, "profile") ?? string.Empty,
            CodecTagString = ReadString(element, "codec_tag_string") ?? string.Empty,
            CodecTag = ReadString(element, "codec_tag") ?? string.Empty,
            Width = (int)(ReadInt64(element, "width") ?? 0),
            Height = (int)(ReadInt64(element, "height") ?? 0),
            CodedWidth = (int)(ReadInt64(element, "coded_width") ?? 0),
            CodedHeight = (int)(ReadInt64(element, "coded_height") ?? 0),
            HasBFrames = (int)(ReadInt64(element, "has_b_frames") ?? 0),
            PixelFormat = ReadString(element, "pix_fmt") ?? string.Empty,
            Level = (int?)ReadInt64(element, "level"),
            ColorRange = ReadString(element, "color_range") ?? string.Empty,
            ColorSpace = ReadString(element, "color_space") ?? string.Empty,
            ColorTransfer = ReadString(element, "color_transfer") ?? string.Empty,
            ColorPrimaries = ReadString(element, "color_primaries") ?? string.Empty,
            SampleAspectRatio = ReadString(element, "sample_aspect_ratio") ?? string.Empty,
            DisplayAspectRatio = ReadString(element, "display_aspect_ratio") ?? string.Empty,
            RFrameRate = ReadString(element, "r_frame_rate") ?? string.Empty,
            AverageFrameRate = ReadString(element, "avg_frame_rate") ?? string.Empty,
            TimeBase = ParseTimeBase(timeBaseText),
            TimeBaseText = timeBaseText,
            StartPts = ReadInt64(element, "start_pts"),
            DurationTicks = ReadInt64(element, "duration_ts"),
            BitRate = ReadInt64(element, "bit_rate"),
            FrameCount = ReadInt64(element, "nb_frames"),
            ExtradataSize = (int)(ReadInt64(element, "extradata_size") ?? 0),
            SampleRate = (int)(ReadInt64(element, "sample_rate") ?? 0),
            Channels = (int)(ReadInt64(element, "channels") ?? 0),
            ChannelLayout = ReadString(element, "channel_layout") ?? string.Empty,
            InitialPadding = (int?)ReadInt64(element, "initial_padding"),
            Language = ReadString(tags, "language"),
            HandlerName = ReadString(tags, "handler_name"),
            TrackName = ReadString(tags, "name"),
            IsDefault = (ReadInt64(disposition, "default") ?? 0) != 0,
        };
    }

    /// <summary>"1/15360" を <see cref="TimeBase"/> にする。読めない場合は 1/1000 とみなさず例外にする。</summary>
    public static TimeBase ParseTimeBase(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) throw new MediaInputException("time_base が出力に含まれていません。");
        var span = text.AsSpan().Trim();
        var slash = span.IndexOf('/');
        if (slash < 0) throw new MediaInputException($"time_base の形式が想定外です: {text}");
        if (!long.TryParse(span[..slash], NumberStyles.Integer, CultureInfo.InvariantCulture, out var numerator))
            throw new MediaInputException($"time_base の分子を読めません: {text}");
        if (!long.TryParse(span[(slash + 1)..], NumberStyles.Integer, CultureInfo.InvariantCulture, out var denominator))
            throw new MediaInputException($"time_base の分母を読めません: {text}");
        if (numerator <= 0 || denominator <= 0)
            throw new MediaInputException($"time_base が正の有理数ではありません: {text}");
        return new TimeBase(numerator, denominator);
    }

    private static JsonElement ReadObject(JsonElement element, string name) =>
        element.ValueKind == JsonValueKind.Object && element.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.Object
            ? value
            : default;

    private static string? ReadString(JsonElement element, string name)
    {
        if (element.ValueKind != JsonValueKind.Object) return null;
        if (!element.TryGetProperty(name, out var value)) return null;
        return value.ValueKind switch
        {
            JsonValueKind.String => value.GetString(),
            JsonValueKind.Number => value.GetRawText(),
            _ => null,
        };
    }

    /// <summary>ffprobe は pos / size / nb_frames などを数値の文字列として出すため、両対応で読む。</summary>
    public static long? ReadInt64(JsonElement element, string name)
    {
        if (element.ValueKind != JsonValueKind.Object) return null;
        if (!element.TryGetProperty(name, out var value)) return null;
        return ReadInt64Value(value);
    }

    public static long? ReadInt64Value(JsonElement value)
    {
        switch (value.ValueKind)
        {
            case JsonValueKind.Number:
                return value.TryGetInt64(out var number) ? number : (long)value.GetDouble();
            case JsonValueKind.String:
                var text = value.GetString();
                if (string.IsNullOrWhiteSpace(text)) return null;
                return long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var parsed) ? parsed : null;
            default:
                return null;
        }
    }
}
