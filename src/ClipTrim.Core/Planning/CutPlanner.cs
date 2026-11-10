using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Planning;

/// <summary>
/// 希望位置から実保存位置を決める。UI の吸着（ui-spec §4.1）と保存計画（technical-spec §6）の正本。
/// </summary>
public sealed class CutPlanner
{
    private readonly PacketIndex _index;
    private readonly SafeBoundarySet _boundaries;

    public CutPlanner(PacketIndex index)
    {
        _index = index ?? throw new ArgumentNullException(nameof(index));
        _boundaries = new SafeBoundarySet(index.SafeBoundaryPts);
    }

    public PacketIndex Index => _index;

    public SafeBoundarySet Boundaries => _boundaries;

    public TimeBase VideoTimeBase => _index.Video.TimeBase;

    /// <summary>映像終端（最後のフレームの PTS + duration）。終了境界の上限。</summary>
    public long VideoEndPts => _index.Video.EndPts;

    /// <summary>
    /// I の吸着: 表示中フレームの PTS 以下で最も近い安全境界。
    /// </summary>
    public long SnapStartPts(long displayPts)
    {
        throw new NotImplementedException("ClipTrim.Core: CutPlanner.SnapStartPts");
    }

    /// <summary>
    /// O の吸着: 表示中フレームを含めるため PTS + duration 以上で最も近い安全境界。
    /// 無ければ映像終端。
    /// </summary>
    public long SnapEndPts(long displayPts, long frameDuration)
    {
        throw new NotImplementedException("ClipTrim.Core: CutPlanner.SnapEndPts");
    }

    /// <summary>↑/↓: 現在位置より前の安全境界。</summary>
    public long? PreviousBoundary(long displayPts)
    {
        throw new NotImplementedException("ClipTrim.Core: CutPlanner.PreviousBoundary");
    }

    /// <summary>↑/↓: 現在位置より後の安全境界（末尾は映像終端）。</summary>
    public long? NextBoundary(long displayPts)
    {
        throw new NotImplementedException("ClipTrim.Core: CutPlanner.NextBoundary");
    }

    /// <summary>区間内の提示フレーム数。</summary>
    public int CountFrames(long startPts, long endPtsExclusive)
    {
        throw new NotImplementedException("ClipTrim.Core: CutPlanner.CountFrames");
    }

    /// <summary>クリップの実効範囲を安全境界へ揃える。開始・終了が未設定なら未設定のまま返す。</summary>
    public CutRange Normalize(CutRange clip)
    {
        throw new NotImplementedException("ClipTrim.Core: CutPlanner.Normalize");
    }
}
