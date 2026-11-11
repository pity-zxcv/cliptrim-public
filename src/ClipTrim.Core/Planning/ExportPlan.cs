using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;

namespace ClipTrim.Core;

/// <summary>映像の選択。PTS 昇順で連続した ordinal 区間。</summary>
public sealed record VideoSelection(int StreamIndex, int FirstOrdinal, int Count, long FirstPts, long LastEndPts);

/// <summary>
/// 音声の選択。映像区間と重なる完全な access unit に、復号準備用の先行1パケットを加える（technical-spec §7）。
/// 先行パケットは MP4 の編集情報で非提示にする。
/// </summary>
public sealed record AudioTrackSelection(
    int StreamIndex,
    int FirstOrdinal,
    int Count,
    int PrimingOrdinal,
    long PrimingPts,
    long FirstPts,
    long LastEndPts,
    bool PrimingIsPresented);

/// <summary>1クリップ分の保存計画。連続 ordinal 区間で表現するため、全パケットを列挙しなくても照合できる。</summary>
/// <param name="VideoInPts">
/// 実際に保存する映像の先頭 PTS（映像 time_base）。出力の提示時刻の原点になる。
/// <see cref="Video"/> の選択結果そのものなので、宣言値と実体が食い違わない。
/// </param>
/// <param name="VideoOutPtsExclusive">
/// 実際に保存する映像の終端 PTS（排他）。<c>VideoInPts</c> との差が保存される長さになる。
/// </param>
public sealed record ExportClip(
    Guid RangeId,
    string OutputFileName,
    string DisplayName,
    int OrdinalInList,
    long VideoInPts,
    long VideoOutPtsExclusive,
    int VideoFrameCount,
    VideoSelection Video,
    IReadOnlyList<AudioTrackSelection> Audio,
    long SampleBytes,
    long EstimatedBytes)
{
    public double LengthSeconds(TimeBase tb) => tb.ToSeconds(VideoOutPtsExclusive - VideoInPts);
}

/// <summary>保存トランザクションが固定する不変の計画。UI の revision と source identity に結び付く。</summary>
public sealed record ExportPlan(
    string PlanId,
    SourceIdentity Source,
    int IndexVersion,
    int EditRevision,
    TimeBase MovieTimeBase,
    string OutputDirectory,
    IReadOnlyList<ExportClip> Clips,
    DateTimeOffset CreatedAt)
{
    public long TotalEstimatedBytes => Clips.Sum(c => c.EstimatedBytes);

    public long TotalSampleBytes => Clips.Sum(c => c.SampleBytes);
}
