using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Planning;

/// <summary>
/// 希望位置から実保存位置を決める。UI の吸着（ui-spec §4.1）と保存計画（technical-spec §6）の正本。
/// </summary>
/// <remarks>
/// <para>契約（technical-spec §6）: 安全境界集合 K を映像の独立復号開始点の PTS 集合とする。</para>
/// <list type="bullet">
/// <item><description>Sin = max{k in K | k &lt;= 表示PTS}。該当が無ければ動画先頭。</description></item>
/// <item><description>Sout = min{k in K or 映像終端 | k &gt;= 表示PTS + duration}。該当が無ければ映像終端。</description></item>
/// <item><description>出力映像は Sin &lt;= PTS &lt; Sout の提示フレーム。希望値と一致すればその境界をそのまま使う。</description></item>
/// </list>
/// <para>
/// 負値の扱い: PTS は負でも受け付ける。Sin の床が存在しない場合（表示位置が最初の境界より前、または K が空）は
/// 動画先頭（実素材では 0）へ落とす。映像終端より後ろの表示位置は映像終端で頭打ちにする。
/// </para>
/// <para>
/// 逆転入力の扱い: <see cref="SnapEndPts"/> の frameDuration が負の場合は 0 として扱う（
/// 表示中フレームの PTS そのものを終了位置の下限にする）。結果として Sout &lt;= Sin になる入力は
/// ここでは補正しない。<see cref="CountFrames"/> が 0 を返し、
/// <see cref="ClipListEditor.ValidateBeforeExport"/> が空・逆転として検出する。
/// </para>
/// <para>すべて整数 tick で計算し、checked 演算で overflow を検出する（technical-spec §4）。</para>
/// </remarks>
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

    /// <summary>映像終端（最後のフレームの PTS + duration、排他）。終了境界の上限。</summary>
    public long VideoEndPts => _index.Video.EndPts;

    /// <summary>映像先頭（最初のフレームの PTS）。実素材では 0。</summary>
    public long VideoStartPts => _index.Video.IsEmpty ? 0 : _index.Video.StartPts;

    /// <summary>
    /// 開始境界として保存できる位置か（安全境界上か映像先頭か）。
    /// 保存計画はこの条件を満たす範囲だけを含める（fail-closed）。
    /// </summary>
    public bool IsStartBoundary(long pts) => pts == VideoStartPts || _boundaries.Contains(pts);

    /// <summary>
    /// 終了境界として保存できる位置か（安全境界上か映像終端か）。
    /// </summary>
    public bool IsEndBoundary(long pts) => pts == VideoEndPts || _boundaries.Contains(pts);

    /// <summary>範囲の開始・終了がどちらも保存可能な境界上か。</summary>
    public bool IsOnSafeBoundary(long startPts, long endPtsExclusive) =>
        IsStartBoundary(startPts) && IsEndBoundary(endPtsExclusive);

    /// <summary>
    /// I の吸着: 表示中フレームの PTS 以下で最も近い安全境界（Sin）。
    /// 境界が無ければ動画先頭。表示位置ちょうどが境界ならその境界を返す。
    /// </summary>
    /// <param name="displayPts">表示中フレームの PTS（映像 time_base）。負値も受け付ける。</param>
    public long SnapStartPts(long displayPts)
    {
        if (_boundaries.Floor(displayPts) is { } boundary) return boundary;
        // K が空、または表示位置がすべての境界より前。復号を開始できる位置は動画先頭だけ。
        return VideoStartPts;
    }

    /// <summary>
    /// O の吸着: 表示中フレームを含めるため、PTS + duration 以上で最も近い安全境界（Sout）。
    /// 無ければ映像終端。ちょうど境界に一致すればその境界を返す。
    /// </summary>
    /// <param name="displayPts">表示中フレームの PTS（映像 time_base）。負値も受け付ける。</param>
    /// <param name="frameDuration">表示中フレームの duration。負値は 0 として扱う。</param>
    public long SnapEndPts(long displayPts, long frameDuration)
    {
        var duration = frameDuration < 0 ? 0 : frameDuration;
        var requestedEnd = checked(displayPts + duration);
        if (_boundaries.Ceiling(requestedEnd) is { } boundary) return boundary;
        return VideoEndPts;
    }

    /// <summary>
    /// ↑: 現在位置より厳密に前の安全境界。無ければ null。表示位置が境界上ならその1つ前を返す。
    /// </summary>
    public long? PreviousBoundary(long displayPts)
    {
        if (displayPts == long.MinValue) return null;
        return _boundaries.Floor(displayPts - 1);
    }

    /// <summary>
    /// ↓: 現在位置より厳密に後の安全境界。末尾は映像終端も候補に含む。無ければ null。
    /// </summary>
    public long? NextBoundary(long displayPts)
    {
        if (displayPts == long.MaxValue) return null;
        var next = _boundaries.Ceiling(displayPts + 1);
        var end = VideoEndPts;
        if (end > displayPts && (next is null || end < next)) return end;
        return next;
    }

    /// <summary>一覧行の開始「◀」: 現在の開始より厳密に前の移動候補（動画先頭も候補）。</summary>
    public long? PreviousStartCandidate(long startPts)
    {
        if (startPts == long.MinValue) return null;
        var previous = _boundaries.Floor(startPts - 1);
        var videoStart = VideoStartPts;
        if (videoStart < startPts && (previous is null || videoStart > previous)) return videoStart;
        return previous;
    }

    /// <summary>一覧行の開始「▶」: 現在の開始より厳密に後の移動候補。</summary>
    public long? NextStartCandidate(long startPts)
    {
        if (startPts == long.MaxValue) return null;
        var next = _boundaries.Ceiling(startPts + 1);
        var videoStart = VideoStartPts;
        if (videoStart > startPts && (next is null || videoStart < next)) return videoStart;
        return next;
    }

    /// <summary>一覧行の終了「◀」: 現在の終了より厳密に前の移動候補（映像終端も候補）。</summary>
    public long? PreviousEndCandidate(long endPts)
    {
        if (endPts == long.MinValue) return null;
        var previous = _boundaries.Floor(endPts - 1);
        var videoEnd = VideoEndPts;
        if (videoEnd < endPts && (previous is null || videoEnd > previous)) return videoEnd;
        return previous;
    }

    /// <summary>一覧行の終了「▶」: 現在の終了より厳密に後の移動候補（映像終端も候補）。</summary>
    public long? NextEndCandidate(long endPts)
    {
        if (endPts == long.MaxValue) return null;
        var next = _boundaries.Ceiling(endPts + 1);
        var videoEnd = VideoEndPts;
        if (videoEnd > endPts && (next is null || videoEnd < next)) return videoEnd;
        return next;
    }

    /// <summary>
    /// 映像区間 [startPts, endPtsExclusive) に入る提示フレーム数。
    /// PTS 昇順の索引を前提に二分探索する。endPtsExclusive &lt;= startPts の空・逆転入力は 0。
    /// </summary>
    public int CountFrames(long startPts, long endPtsExclusive)
    {
        if (endPtsExclusive <= startPts) return 0;
        var video = _index.Video;
        if (video.IsEmpty) return 0;
        var first = video.FirstIndexAtOrAfter(startPts);
        var afterLast = video.FirstIndexAtOrAfter(endPtsExclusive);
        return afterLast > first ? afterLast - first : 0;
    }

    /// <summary>
    /// クリップの実効範囲を安全境界へ揃える。開始・終了が未設定なら未設定のまま返す。
    /// 開始は床、終了は天井（映像終端を含む）へ寄せる。揃えた結果が逆転する場合も補正せずそのまま返し、
    /// 保存前検査（<see cref="ClipListEditor.ValidateBeforeExport"/>）に委ねる。
    /// </summary>
    public CutRange Normalize(CutRange clip)
    {
        ArgumentNullException.ThrowIfNull(clip);
        var start = clip.StartPts is { } s ? SnapStartPts(s) : (long?)null;
        var end = clip.EndPts is { } e ? SnapBoundaryCeiling(e) : (long?)null;
        if (start == clip.StartPts && end == clip.EndPts) return clip;
        return clip with { StartPts = start, EndPts = end };
    }

    /// <summary>排他の終了位置を境界へ寄せる（duration を足さない。既に排他値のため）。</summary>
    private long SnapBoundaryCeiling(long endPtsExclusive) =>
        _boundaries.Ceiling(endPtsExclusive) ?? VideoEndPts;
}
