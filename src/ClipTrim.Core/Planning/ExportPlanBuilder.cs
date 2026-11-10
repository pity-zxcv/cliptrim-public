using System.Security.Cryptography;
using System.Text;
using ClipTrim.Core.Capacity;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Naming;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Planning;

/// <summary>保存計画を作るときの任意指定。</summary>
public sealed record ExportPlanOptions
{
    /// <summary>
    /// 音声の復号準備用に直前1パケットを物理保存するか（technical-spec §7-2「可能なら保持する」）。既定は true。
    /// false にすると <c>PrimingOrdinal = -1</c> となり、CLI の単一入力 stream copy と同じ列になる。
    /// </summary>
    public bool IncludeAudioPriming { get; init; } = true;

    public static ExportPlanOptions Default { get; } = new();
}

/// <summary>
/// <see cref="PacketIndex"/> と <see cref="ClipSet"/> から、保存トランザクションが固定する
/// <see cref="ExportPlan"/> を作る（technical-spec §6/§7/§8.1）。
/// </summary>
/// <remarks>
/// <para>契約:</para>
/// <list type="bullet">
/// <item><description>
/// 映像: <c>VideoInPts &lt;= PTS &lt; VideoOutPtsExclusive</c> の提示フレームを、索引上の連続 ordinal
/// (<see cref="VideoSelection.FirstOrdinal"/>, <see cref="VideoSelection.Count"/>) で表す。
/// </description></item>
/// <item><description>
/// 音声: <see cref="AudioTrackSelection.FirstOrdinal"/> は「映像区間と重なる最初の access unit」。
/// <see cref="AudioTrackSelection.Count"/> はその access unit からの連続個数で、priming を含まない。
/// 物理保存する音声パケット列は
/// <c>PrimingOrdinal (&gt;= 0 のとき) + [FirstOrdinal .. FirstOrdinal + Count - 1]</c>。
/// </description></item>
/// <item><description>
/// <see cref="AudioTrackSelection.PrimingIsPresented"/> は常に false。priming は物理保存するが、
/// MP4 の編集情報（media_time）で提示から除外し、復号器の立ち上がりだけに使う（technical-spec §7-3）。
/// </description></item>
/// <item><description>
/// 提示時刻の原点は全トラック共通で映像の <see cref="ExportClip.VideoInPts"/>。音声の提示PTSは
/// <c>出力PTS = 元PTS - Rescale(VideoInPts, 映像time_base, 音声time_base)</c> で、
/// 本素材の10.20〜20.10秒では 450000（音声tick）になる。priming と重なり先頭は負時刻となり、
/// 編集情報で提示範囲から除かれる。
/// </description></item>
/// <item><description>
/// 保存名は <see cref="ClipNaming"/> で一意化する。番号は一覧の並び順（<see cref="ClipSet.OrdinalOf"/>）で、
/// 未完成クリップも番号を消費する（画面の行番号と保存名の番号を一致させる）。
/// </description></item>
/// <item><description>
/// <see cref="ExportClip.SampleBytes"/> は物理保存する映像・音声パケットの payload 合計（priming を含む）。
/// <see cref="ExportClip.EstimatedBytes"/> は <see cref="CapacityEstimator.EstimateBytes"/> の
/// sample bytes + max(2%, 4 MiB)（technical-spec §8.3）。
/// </description></item>
/// <item><description>
/// 開始・終了が未設定、空・逆転、映像フレーム0件のクリップは計画に含めない。除外理由は
/// <see cref="ClipListEditor.ValidateBeforeExport"/> が返す。呼び出し側は必ず両方を使う。
/// </description></item>
/// </list>
/// </remarks>
public sealed class ExportPlanBuilder
{
    private readonly PacketIndex _index;
    private readonly CutPlanner _planner;

    public ExportPlanBuilder(PacketIndex index)
    {
        _index = index ?? throw new ArgumentNullException(nameof(index));
        _planner = new CutPlanner(index);
    }

    public PacketIndex Index => _index;

    public CutPlanner Planner => _planner;

    /// <summary>
    /// 保存計画を固定する（窓口）。CLI・UI・保存処理はこの呼び出しだけを使えばよい。
    /// </summary>
    /// <param name="index">対象動画のパケット索引。</param>
    /// <param name="clips">編集中のクリップ集合。<see cref="ClipSet.Revision"/> をそのまま計画へ写す。</param>
    /// <param name="sourceFileName">元動画のファイル名（拡張子込み）。保存名の接頭辞になる。</param>
    /// <param name="outputDirectory">保存先フォルダー。</param>
    /// <param name="existingFileNames">保存先に既にあるファイル名。null なら衝突なしとして扱う。</param>
    /// <param name="createdAt">計画の作成時刻。null なら <see cref="DateTimeOffset.Now"/>。</param>
    /// <param name="options">任意指定。省略時は <see cref="ExportPlanOptions.Default"/>。</param>
    public static ExportPlan Build(
        PacketIndex index,
        ClipSet clips,
        string sourceFileName,
        string outputDirectory,
        IReadOnlyCollection<string>? existingFileNames = null,
        DateTimeOffset? createdAt = null,
        ExportPlanOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(index);
        return new ExportPlanBuilder(index).Build(
            clips,
            outputDirectory,
            sourceFileName,
            existingFileNames ?? Array.Empty<string>(),
            createdAt ?? DateTimeOffset.Now,
            options);
    }

    /// <summary>保存計画を固定する（索引を保持したインスタンス版）。</summary>
    /// <param name="clips">編集中のクリップ集合。Revision はそのまま計画へ写す。</param>
    /// <param name="outputDirectory">保存先フォルダー。</param>
    /// <param name="sourceFileName">元動画のファイル名（拡張子込み）。保存名の接頭辞になる。</param>
    /// <param name="existingFileNames">保存先に既にあるファイル名。上書きを避けるために使う。</param>
    /// <param name="createdAt">計画の作成時刻。</param>
    /// <param name="options">任意指定。省略時は <see cref="ExportPlanOptions.Default"/>。</param>
    public ExportPlan Build(
        ClipSet clips,
        string outputDirectory,
        string sourceFileName,
        IReadOnlyCollection<string> existingFileNames,
        DateTimeOffset createdAt,
        ExportPlanOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(clips);
        ArgumentException.ThrowIfNullOrWhiteSpace(outputDirectory);
        ArgumentException.ThrowIfNullOrWhiteSpace(sourceFileName);
        ArgumentNullException.ThrowIfNull(existingFileNames);
        var settings = options ?? ExportPlanOptions.Default;

        var videoTimeBase = _index.Video.TimeBase;
        var audioTracks = _index.AudioTracks;
        var usedNames = new List<string>(existingFileNames);
        var planned = new List<ExportClip>();

        foreach (var clip in clips.OrderedClips)
        {
            if (clip.StartPts is not { } start || clip.EndPts is not { } end) continue;
            if (end <= start) continue;

            var (videoFirst, videoCount) = PacketSelection.VideoRange(_index.Video, start, end);
            if (videoFirst < 0 || videoCount <= 0) continue;

            var ordinal = clips.OrdinalOf(clip.Id);
            var candidateName = ClipNaming.BuildFileName(sourceFileName, ordinal, clip.Name);
            var outputFileName = ClipNaming.MakeUnique(candidateName, usedNames);
            usedNames.Add(outputFileName);

            var firstPacket = _index.Video.Packets[videoFirst];
            var lastPacket = _index.Video.Packets[videoFirst + videoCount - 1];
            var selection = new VideoSelection(
                _index.Video.Descriptor.Index,
                videoFirst,
                videoCount,
                firstPacket.Pts,
                lastPacket.EndPts);

            var sampleBytes = PacketSelection.SumBytes(_index.Video, videoFirst, videoCount);
            var audioSelections = new List<AudioTrackSelection>(audioTracks.Count);
            foreach (var audio in audioTracks)
            {
                var (audioFirst, audioCount) = PacketSelection.AudioRange(audio, start, end, videoTimeBase);
                if (audioFirst < 0 || audioCount <= 0) continue;

                var primingOrdinal = settings.IncludeAudioPriming
                    ? PacketSelection.PrimingOrdinal(audioFirst)
                    : -1;
                var primingPts = primingOrdinal >= 0 ? audio.Packets[primingOrdinal].Pts : 0L;
                if (primingOrdinal >= 0) sampleBytes = checked(sampleBytes + audio.Packets[primingOrdinal].Size);
                sampleBytes = checked(sampleBytes + PacketSelection.SumBytes(audio, audioFirst, audioCount));

                audioSelections.Add(new AudioTrackSelection(
                    audio.Descriptor.Index,
                    audioFirst,
                    audioCount,
                    primingOrdinal,
                    primingPts,
                    audio.Packets[audioFirst].Pts,
                    audio.Packets[audioFirst + audioCount - 1].EndPts,
                    PrimingIsPresented: false));
            }

            planned.Add(new ExportClip(
                clip.Id,
                outputFileName,
                DisplayNameOf(clip, ordinal),
                ordinal,
                start,
                end,
                videoCount,
                selection,
                audioSelections,
                sampleBytes,
                CapacityEstimator.EstimateBytes(sampleBytes)));
        }

        var planId = ComputePlanId(_index.Source, clips.Revision, outputDirectory, planned);
        return new ExportPlan(
            planId,
            _index.Source,
            _index.Version,
            clips.Revision,
            _index.MovieTimeBase,
            outputDirectory,
            planned,
            createdAt);
    }

    /// <summary>作成時刻を現在時刻にして保存計画を固定する。</summary>
    public ExportPlan Build(
        ClipSet clips,
        string outputDirectory,
        string sourceFileName,
        IReadOnlyCollection<string> existingFileNames,
        ExportPlanOptions? options = null) =>
        Build(clips, outputDirectory, sourceFileName, existingFileNames, DateTimeOffset.Now, options);

    /// <summary>一覧に出す名前。名前が無ければ <c>clipNN</c>。</summary>
    private static string DisplayNameOf(CutRange clip, int ordinal) =>
        string.IsNullOrWhiteSpace(clip.Name) ? $"clip{ordinal:00}" : clip.Name!.Trim();

    /// <summary>
    /// 計画ID（Guid 文字列）。保存・検証・receipt を結び付ける（technical-spec §8.2）。
    /// 元動画の同一性・revision・出力先・選択区間・保存名を入力にした決定的な値で、
    /// 同じ内容の計画を組み直しても同じIDになる。
    /// </summary>
    private static string ComputePlanId(
        SourceIdentity source,
        int revision,
        string outputDirectory,
        IReadOnlyList<ExportClip> clips)
    {
        var builder = new StringBuilder(256);
        builder.Append(source.CanonicalPath).Append('|')
            .Append(source.Sha256).Append('|')
            .Append(source.Size.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append('|')
            .Append(revision.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append('|')
            .Append(outputDirectory);
        foreach (var clip in clips)
        {
            builder.Append('|')
                .Append(clip.RangeId.ToString("N")).Append('@')
                .Append(clip.VideoInPts.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append('-')
                .Append(clip.VideoOutPtsExclusive.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append(':')
                .Append(clip.OutputFileName);
            foreach (var audio in clip.Audio)
            {
                builder.Append(':')
                    .Append(audio.StreamIndex.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append(',')
                    .Append(audio.PrimingOrdinal.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append(',')
                    .Append(audio.FirstOrdinal.ToString(System.Globalization.CultureInfo.InvariantCulture)).Append(',')
                    .Append(audio.Count.ToString(System.Globalization.CultureInfo.InvariantCulture));
            }
        }

        var hash = SHA256.HashData(Encoding.UTF8.GetBytes(builder.ToString()));
        // 同じ入力からは同じ PlanId になる（再実行しても receipt と計画が対応する）。
        return new Guid(hash.AsSpan(0, 16)).ToString("D");
    }
}
