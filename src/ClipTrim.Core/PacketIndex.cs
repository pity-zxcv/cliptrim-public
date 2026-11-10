using ClipTrim.Core.Time;

namespace ClipTrim.Core;

/// <summary>
/// 元動画のパケット索引。安全境界（映像の独立復号開始点）を含む。
/// </summary>
public sealed class PacketIndex
{
    public PacketIndex(
        SourceIdentity source,
        IReadOnlyList<PacketTrack> tracks,
        IReadOnlyList<long> safeBoundaryPts,
        TimeBase movieTimeBase,
        int version = CurrentVersion)
    {
        Source = source ?? throw new ArgumentNullException(nameof(source));
        Tracks = tracks ?? throw new ArgumentNullException(nameof(tracks));
        SafeBoundaryPts = safeBoundaryPts ?? throw new ArgumentNullException(nameof(safeBoundaryPts));
        MovieTimeBase = movieTimeBase;
        Version = version;
        Video = tracks.FirstOrDefault(t => t.Descriptor.IsVideo)
            ?? throw new ArgumentException("index requires a video track", nameof(tracks));
        AudioTracks = tracks.Where(t => t.Descriptor.IsAudio).ToList();
    }

    public const int CurrentVersion = 1;

    public SourceIdentity Source { get; }

    public int Version { get; }

    public IReadOnlyList<PacketTrack> Tracks { get; }

    public PacketTrack Video { get; }

    public IReadOnlyList<PacketTrack> AudioTracks { get; }

    /// <summary>映像の安全境界 PTS（昇順、映像 time_base）。</summary>
    public IReadOnlyList<long> SafeBoundaryPts { get; }

    /// <summary>出力の共通 timescale。映像・音声の両方を正確に表現できる値を候補にする（technical-spec §6）。</summary>
    public TimeBase MovieTimeBase { get; }

    /// <summary>映像の提示終端（最後のフレームの PTS + duration、排他）。</summary>
    public MediaTime VideoEnd => Video.EndTime;

    /// <summary>全音声トラックの提示終端のうち最も遅いもの。</summary>
    public MediaTime AudioEnd => AudioTracks.Count == 0
        ? Video.EndTime
        : AudioTracks.Select(t => t.EndTime).MaxBy(t => t.Seconds);

    /// <summary>映像の平均フレーム間隔（tick）。1フレームの大きさを索引から求める。</summary>
    public long NominalFrameDuration
    {
        get
        {
            if (Video.Count >= 2)
            {
                var delta = Video.Packets[1].Pts - Video.Packets[0].Pts;
                if (delta > 0) return delta;
            }
            return 1;
        }
    }

    public long EstimatedTotalBytes => Tracks.Sum(t => t.TotalBytes);
}
