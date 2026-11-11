using ClipTrim.Core;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;

namespace ClipTrim.Media.Export;

/// <summary>
/// AAC の先行アクセスユニットを物理保持するための「音声のみの複製」を、
/// 必要な区間だけ切り出して作るための判定。
/// </summary>
/// <remarks>
/// <para>
/// 従来は録画の音声トラック全体を複製していた（1 時間録画で約 75 MB）。
/// MP4 の入力シークは映像のキーフレーム索引で解決するため、元動画から音声だけを
/// 先行シークすると余計なパケットが入る。そこで <c>-copyts</c> 付きで区間だけを切り出し、
/// 切り出したファイルの開始 PTS（元の音声タイムライン上）を実測してから使う。
/// </para>
/// <para>
/// 切り出しが検証を通らなかった場合は、従来どおり全体の複製へフォールバックする
/// （保存は失敗させない）。
/// </para>
/// </remarks>
internal static class PrimingAudioWindow
{
    /// <summary>区間の両端に余裕を足す秒数。映像キーフレームへの吸着分を見込む。</summary>
    public const double MarginSeconds = 2.0;

    /// <summary>必要な音声区間（音声 time_base の tick）。</summary>
    public readonly record struct Range(long StartPts, long EndPts)
    {
        public bool IsEmpty => EndPts <= StartPts;
    }

    /// <summary>
    /// 計画が保存する全クリップについて、<paramref name="streamIndex"/> の音声で
    /// 物理的に保持する区間（先行パケットから末尾まで）を集める。
    /// </summary>
    public static Range Collect(ExportPlan plan, int streamIndex)
    {
        long start = long.MaxValue;
        long end = long.MinValue;
        foreach (var clip in plan.Clips)
        {
            foreach (var audio in clip.Audio)
            {
                if (audio.StreamIndex != streamIndex) continue;
                var from = audio.PrimingOrdinal >= 0 ? audio.PrimingPts : audio.FirstPts;
                if (from < start) start = from;
                if (audio.LastEndPts > end) end = audio.LastEndPts;
            }
        }

        return start == long.MaxValue || end == long.MinValue ? new Range(0, 0) : new Range(start, end);
    }

    /// <summary>区間の開始位置を秒にする（切り詰める方向で丸める）。</summary>
    public static string StartSeconds(Range range, TimeBase timeBase) =>
        FfmpegExportService.FormatSeconds(range.StartPts, timeBase, roundUp: false);

    /// <summary>区間の長さを秒にする（余裕を足す）。</summary>
    public static string LengthSeconds(Range range, TimeBase timeBase)
    {
        var ticks = range.EndPts > range.StartPts ? range.EndPts - range.StartPts : 0;
        var seconds = timeBase.ToSeconds(ticks) + MarginSeconds;
        return seconds.ToString("0.###", System.Globalization.CultureInfo.InvariantCulture);
    }

    /// <summary>
    /// 切り出したファイルが必要な区間を含んでいるか。
    /// 開始 PTS が先行パケット以下で、末尾が必要な区間の終端以上なら足りている。
    /// </summary>
    public static bool Covers(Range range, long extractedStartPts, long extractedDurationTicks)
    {
        if (extractedStartPts > range.StartPts) return false;
        var extractedEnd = extractedStartPts + Math.Max(0, extractedDurationTicks);
        return extractedEnd >= range.EndPts;
    }
}
