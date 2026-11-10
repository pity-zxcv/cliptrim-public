using ClipTrim.Core.Time;

namespace ClipTrim.Core;

public enum VerificationLevel
{
    /// <summary>通常保存時: 全対象パケットの payload 照合・時刻検査・境界復号。</summary>
    Standard = 0,

    /// <summary>元動画の削除前: 上記に加えて出力全体の復号と再照合（technical-spec §9）。</summary>
    Strong = 1,
}

public enum VerificationCheckCode
{
    VideoPayload,
    AudioPayload,
    VideoTimestamps,
    AudioTimestamps,
    CodecConfig,
    GeometryAndColor,
    AudioFormat,
    BoundaryDecode,
    FrameCount,
    FullDecode,
    OutputExists,
    OutputIdentity,
    NoResidualFiles,
    PlanMatch,
}

public sealed record VerificationCheck(
    VerificationCheckCode Code,
    bool Passed,
    string Detail,
    long MismatchCount = 0)
{
    public override string ToString() => $"{Code}: {(Passed ? "pass" : "FAIL")} {Detail}";
}

public sealed record VerificationReport(
    DateTimeOffset CompletedAt,
    VerificationLevel Level,
    bool Passed,
    IReadOnlyList<VerificationCheck> Checks,
    string ToolName,
    string ToolVersion)
{
    public IReadOnlyList<VerificationCheck> Failures => Checks.Where(c => !c.Passed).ToList();

    public string Summary => Passed
        ? $"pass ({Checks.Count} checks, {Level})"
        : $"FAIL ({Failures.Count}/{Checks.Count})";
}

/// <summary>保存・検証の記録。出力の改変検出に使う（source との同一性には使わない）。</summary>
public sealed record OutputReceipt(
    Guid RangeId,
    string OutputPath,
    string VolumeSerial,
    string FileId,
    string Sha256,
    long Size,
    string PlanId,
    int EditRevision,
    DateTimeOffset CommittedAt,
    VerificationLevel VerifiedLevel,
    bool Verified,
    string SourceSha256);
