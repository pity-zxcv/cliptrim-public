using ClipTrim.Core;
using ClipTrim.Core.Capacity;
using ClipTrim.Core.Editing;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// 保存計画の組み立て。実装では Core/Export 側の計画ビルダーが正本。
/// UI の表示検証では、選択範囲から連続 ordinal 区間を求めた最小限の計画を作る。
/// </summary>
public static class FakeExportPlanFactory
{
    public static ExportPlan Build(PacketIndex index, ClipSet clips, string outputDirectory, IReadOnlyDictionary<Guid, string> fileNames, string planId = "")
    {
        var exports = new List<ExportClip>();
        var ordered = clips.OrderedClips;
        for (var i = 0; i < ordered.Count; i++)
        {
            var clip = ordered[i];
            if (!clip.IsComplete) continue;
            var start = clip.StartPts!.Value;
            var end = clip.EndPts!.Value;
            var (videoStart, videoCount) = index.Video.IndexRangeOverlapping(start, end);
            var videoBytes = index.Video.BytesInRange(start, end);

            var audioSelections = new List<AudioTrackSelection>();
            var audioBytes = 0L;
            foreach (var track in index.AudioTracks)
            {
                var audioStart = ClipTrim.Core.Time.MediaMath.Rescale(start, index.Video.TimeBase, track.TimeBase);
                var audioEnd = ClipTrim.Core.Time.MediaMath.Rescale(end, index.Video.TimeBase, track.TimeBase);
                var (first, count) = track.IndexRangeOverlapping(audioStart, audioEnd);
                if (first < 0) continue;
                var priming = first > 0 ? first - 1 : first;
                audioBytes += track.BytesInRange(audioStart, audioEnd);
                audioSelections.Add(new AudioTrackSelection(
                    track.Descriptor.Index,
                    first,
                    count,
                    priming,
                    priming < track.Count ? track.Packets[priming].Pts : audioStart,
                    audioStart,
                    audioEnd,
                    false));
            }

            var estimate = CapacityEstimator.EstimateClip(clip.Id, index.Video, start, end, index.AudioTracks);
            var sampleBytes = estimate.SampleBytes;
            _ = videoBytes + audioBytes;
            var fileName = fileNames.TryGetValue(clip.Id, out var name) ? name : "clip" + (i + 1).ToString("00", System.Globalization.CultureInfo.InvariantCulture) + ".mp4";
            exports.Add(new ExportClip(
                clip.Id,
                fileName,
                string.IsNullOrWhiteSpace(clip.Name) ? "clip" + (i + 1).ToString("00", System.Globalization.CultureInfo.InvariantCulture) : clip.Name!,
                i + 1,
                start,
                end,
                Math.Max(0, videoCount),
                new VideoSelection(index.Video.Descriptor.Index, Math.Max(0, videoStart), Math.Max(0, videoCount), start, end),
                audioSelections,
                sampleBytes,
                estimate.EstimatedBytes));
        }

        return new ExportPlan(
            string.IsNullOrEmpty(planId) ? Guid.NewGuid().ToString("N") : planId,
            index.Source,
            index.Version,
            clips.Revision,
            index.MovieTimeBase,
            outputDirectory,
            exports,
            DateTimeOffset.UtcNow);
    }
}