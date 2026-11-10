using System.Globalization;
using System.Text;
using System.Text.Json;
using ClipTrim.Core;
using ClipTrim.Core.Time;

namespace ClipTrim.Cli;

/// <summary>
/// 保存計画の JSON 表現。64bit 整数は文字列で保存する（technical-spec §4）。
/// cliptrim export --plan-out で書き出し、cliptrim verify で読み直す。
/// </summary>
internal static class PlanFile
{
    public const int SchemaVersion = 1;

    private static readonly JsonSerializerOptions Options = new()
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        DefaultIgnoreCondition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull,
    };

    public static void Save(string path, ExportPlan plan)
    {
        var dto = new PlanDto(
            SchemaVersion,
            plan.PlanId,
            new SourceDto(
                plan.Source.CanonicalPath,
                plan.Source.VolumeSerial,
                plan.Source.FileId,
                plan.Source.Size.ToString(CultureInfo.InvariantCulture),
                plan.Source.LastWriteTime.ToString("O", CultureInfo.InvariantCulture),
                plan.Source.CapturedAt.ToString("O", CultureInfo.InvariantCulture),
                plan.Source.Sha256),
            plan.IndexVersion,
            plan.EditRevision,
            FormatTimeBase(plan.MovieTimeBase),
            plan.OutputDirectory,
            plan.CreatedAt.ToString("O", CultureInfo.InvariantCulture),
            plan.Clips.Select(clip => new ClipDto(
                clip.RangeId.ToString("D"),
                clip.OutputFileName,
                clip.DisplayName,
                clip.OrdinalInList,
                clip.VideoInPts.ToString(CultureInfo.InvariantCulture),
                clip.VideoOutPtsExclusive.ToString(CultureInfo.InvariantCulture),
                clip.VideoFrameCount,
                new VideoSelectionDto(
                    clip.Video.StreamIndex,
                    clip.Video.FirstOrdinal,
                    clip.Video.Count,
                    clip.Video.FirstPts.ToString(CultureInfo.InvariantCulture),
                    clip.Video.LastEndPts.ToString(CultureInfo.InvariantCulture)),
                clip.Audio.Select(audio => new AudioSelectionDto(
                    audio.StreamIndex,
                    audio.FirstOrdinal,
                    audio.Count,
                    audio.PrimingOrdinal,
                    audio.PrimingPts.ToString(CultureInfo.InvariantCulture),
                    audio.FirstPts.ToString(CultureInfo.InvariantCulture),
                    audio.LastEndPts.ToString(CultureInfo.InvariantCulture),
                    audio.PrimingIsPresented)).ToList(),
                clip.SampleBytes.ToString(CultureInfo.InvariantCulture),
                clip.EstimatedBytes.ToString(CultureInfo.InvariantCulture))).ToList());
        var json = JsonSerializer.Serialize(dto, Options);
        var directory = Path.GetDirectoryName(Path.GetFullPath(path));
        if (!string.IsNullOrEmpty(directory)) Directory.CreateDirectory(directory);
        File.WriteAllText(path, json, new UTF8Encoding(false));
    }

    public static ExportPlan Load(string path)
    {
        if (!File.Exists(path)) throw new CliUsageException($"plan ファイルが見つかりません: {path}");
        PlanDto? dto;
        try
        {
            dto = JsonSerializer.Deserialize<PlanDto>(File.ReadAllText(path, Encoding.UTF8), Options);
        }
        catch (JsonException exception)
        {
            throw new CliUsageException($"plan ファイルを JSON として読めません: {path} / {exception.Message}");
        }

        if (dto is null) throw new CliUsageException($"plan ファイルが空です: {path}");
        if (dto.SchemaVersion != SchemaVersion) throw new CliUsageException($"plan の schemaVersion が未対応です: {dto.SchemaVersion}");
        if (dto.Clips.Count == 0) throw new CliUsageException("plan にクリップがありません。");

        var source = new SourceIdentity(
            dto.Source.CanonicalPath,
            dto.Source.VolumeSerial,
            dto.Source.FileId,
            ParseLong(dto.Source.Size, "source.size"),
            ParseTimestamp(dto.Source.LastWriteTime, "source.lastWriteTime"),
            ParseTimestamp(dto.Source.CapturedAt, "source.capturedAt"),
            dto.Source.Sha256);
        var clips = dto.Clips.Select(clip => new ExportClip(
            Guid.Parse(clip.RangeId),
            clip.OutputFileName,
            clip.DisplayName,
            clip.OrdinalInList,
            ParseLong(clip.VideoInPts, "clips.videoInPts"),
            ParseLong(clip.VideoOutPtsExclusive, "clips.videoOutPtsExclusive"),
            clip.VideoFrameCount,
            new VideoSelection(
                clip.Video.StreamIndex,
                clip.Video.FirstOrdinal,
                clip.Video.Count,
                ParseLong(clip.Video.FirstPts, "clips.video.firstPts"),
                ParseLong(clip.Video.LastEndPts, "clips.video.lastEndPts")),
            clip.Audio.Select(audio => new AudioTrackSelection(
                audio.StreamIndex,
                audio.FirstOrdinal,
                audio.Count,
                audio.PrimingOrdinal,
                ParseLong(audio.PrimingPts, "clips.audio.primingPts"),
                ParseLong(audio.FirstPts, "clips.audio.firstPts"),
                ParseLong(audio.LastEndPts, "clips.audio.lastEndPts"),
                audio.PrimingIsPresented)).ToList(),
            ParseLong(clip.SampleBytes, "clips.sampleBytes"),
            ParseLong(clip.EstimatedBytes, "clips.estimatedBytes"))).ToList();

        return new ExportPlan(
            dto.PlanId,
            source,
            dto.IndexVersion,
            dto.EditRevision,
            ParseTimeBase(dto.MovieTimeBase),
            dto.OutputDirectory,
            clips,
            ParseTimestamp(dto.CreatedAt, "createdAt"));
    }

    public static string FormatTimeBase(TimeBase timeBase) => timeBase.Numerator + "/" + timeBase.Denominator;

    public static TimeBase ParseTimeBase(string text)
    {
        var parts = text.Split('/');
        if (parts.Length != 2
            || !long.TryParse(parts[0], NumberStyles.Integer, CultureInfo.InvariantCulture, out var numerator)
            || !long.TryParse(parts[1], NumberStyles.Integer, CultureInfo.InvariantCulture, out var denominator)
            || numerator <= 0
            || denominator <= 0)
        {
            throw new CliUsageException($"time_base の形式が不正です: {text}");
        }

        return new TimeBase(numerator, denominator);
    }

    private static long ParseLong(string? text, string field) =>
        long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value)
            ? value
            : throw new CliUsageException($"plan の {field} が 64bit 整数の文字列ではありません: {text}");

    private static DateTimeOffset ParseTimestamp(string? text, string field) =>
        DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var value)
            ? value
            : throw new CliUsageException($"plan の {field} が時刻として読めません: {text}");

    private sealed record PlanDto(
        int SchemaVersion,
        string PlanId,
        SourceDto Source,
        int IndexVersion,
        int EditRevision,
        string MovieTimeBase,
        string OutputDirectory,
        string CreatedAt,
        List<ClipDto> Clips);

    private sealed record SourceDto(
        string CanonicalPath,
        string VolumeSerial,
        string FileId,
        string Size,
        string LastWriteTime,
        string CapturedAt,
        string Sha256);

    private sealed record ClipDto(
        string RangeId,
        string OutputFileName,
        string DisplayName,
        int OrdinalInList,
        string VideoInPts,
        string VideoOutPtsExclusive,
        int VideoFrameCount,
        VideoSelectionDto Video,
        List<AudioSelectionDto> Audio,
        string SampleBytes,
        string EstimatedBytes);

    private sealed record VideoSelectionDto(
        int StreamIndex,
        int FirstOrdinal,
        int Count,
        string FirstPts,
        string LastEndPts);

    private sealed record AudioSelectionDto(
        int StreamIndex,
        int FirstOrdinal,
        int Count,
        int PrimingOrdinal,
        string PrimingPts,
        string FirstPts,
        string LastEndPts,
        bool PrimingIsPresented);
}
