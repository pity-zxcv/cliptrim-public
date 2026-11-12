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
    /// 音声の復号準備用に直前1パケットを物理保存するか（technical-spec §7-2「可能なら保持する」）。
    /// 既定は <c>true</c>。
    /// <para>
    /// 保存経路は「開始に重なる AAC access unit の手前 464 サンプルを elst で非提示にする」だけでなく、
    /// 直前の access unit を物理的に含める（実装は音声のみの MP4 を 1 度作り、映像=元動画・音声=その MP4 の
    /// 2 入力で保存する）。MP4 の seek は映像キーフレーム索引で解決されるため、音声だけを元動画から
    /// 先行シークすると余計なパケットが入るが、音声のみの MP4 に切り出せば sample 単位で位置を合わせられる。
    /// </para>
    /// <para>
    /// 事前抽出できない・2 入力の保存が不合格・元動画の編集情報が提示内容を変えている、のいずれかでは
    /// 自動で単一入力（priming なし）へ戻して保存を成立させる（「可能なら」の要求なので保存は失敗させない）。
    /// </para>
    /// </summary>
    /// <remarks>
    /// <para>
    /// <c>false</c>（既定）のとき <see cref="AudioTrackSelection.PrimingOrdinal"/> は -1 になり、期待する
    /// 物理音声列は <c>FirstOrdinal .. FirstOrdinal + Count - 1</c> だけになる。この場合
    /// <see cref="ExportClip.SampleBytes"/> と <see cref="ExportClip.EstimatedBytes"/> に priming 分は加算しない。
    /// </para>
    /// <para>
    /// 物理的に含めないとは、音声を切らないという意味ではない。先頭 access unit の提示開始は共通原点より
    /// 手前（本素材の10.20〜20.10秒なら 464 サンプル = 9.666ms）になるため、その分を MP4 の編集情報
    /// （elst の media_time）で先頭サンプルとして非提示にする。先行 access unit を復号準備用に物理保存する
    /// 代わりに、この非提示区間で立ち上がりを確保する扱いであり、どちらの経路でも元のパケットは改変しない。
    /// </para>
    /// <para>
    /// 保存経路が priming を持てない場合（音声を事前抽出できない等）は、保存側が単一入力経路へ自動で戻し、
    /// その事実を <see cref="ExportClipResult.AudioPrimingMode"/> に残す。計画の期待列（priming を含む）と
    /// 実際の出力が食い違えば検証で不合格になるため、経路の取り違えは保存として成立しない。
    /// </para>
    /// </remarks>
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
/// <see cref="AudioTrackSelection.PrimingIsPresented"/> は常に false。priming を物理保存する場合
/// （<see cref="ExportPlanOptions.IncludeAudioPriming"/> が true。既定）は、
/// MP4 の編集情報（media_time / skip_samples）で提示から除外し、復号器の立ち上がりだけに使う（technical-spec §7-3）。
/// </description></item>
/// <item><description>
/// 提示時刻の原点は全トラック共通で映像の <see cref="ExportClip.VideoInPts"/>。音声の提示PTSは
/// <c>出力PTS = 元PTS - Rescale(VideoInPts, 映像time_base, 音声time_base)</c> で、
/// 本素材の10.20〜20.10秒では 450000（音声tick）になる。区間の先頭に重なる access unit の開始は
/// 共通原点より手前の負時刻（本素材では -464 サンプル）になり、その分を MP4 の編集情報で提示範囲から除く。
/// priming を物理保存する場合は、さらにその1パケット分だけ手前まで物理的に含める。
/// </description></item>
/// <item><description>
/// 保存名は <see cref="ClipNaming"/> で一意化する。番号は一覧の並び順（<see cref="ClipSet.OrdinalOf"/>）で、
/// 未完成クリップも番号を消費する（画面の行番号と保存名の番号を一致させる）。
/// </description></item>
/// <item><description>
/// <see cref="ExportClip.SampleBytes"/> は物理保存する映像・音声パケットの payload 合計
/// （priming を物理保存する指定のときだけ priming 1パケット分を含む）。
/// <see cref="ExportClip.EstimatedBytes"/> は <see cref="CapacityEstimator.EstimateBytes"/> の
/// sample bytes + max(2%, 4 MiB)（technical-spec §8.3）。
/// </description></item>
/// <item><description>
/// 開始・終了が未設定、空・逆転、映像フレーム0件のクリップは計画に含めない。
/// 安全境界（映像の独立復号開始点）の上にない範囲と、完全に重複した範囲も計画に含めない（fail-closed）。
/// さらに、提案から作られた未確認のクリップ（<see cref="CutRange.Review"/> が
/// <see cref="ReviewState.Pending"/>）は計画に含めない（docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。
/// 除外の判定は <see cref="ExportableClipSelector"/> に集約し、保存前検査
/// （<see cref="ClipListEditor.ValidateBeforeExport"/>）と同じ規則を使う。
/// </description></item>
/// <item><description>
/// <see cref="ExportClip.VideoInPts"/> と <see cref="ExportClip.VideoOutPtsExclusive"/> は
/// 宣言された希望範囲ではなく、<b>実際に保存するパケット列の端点</b>（<see cref="VideoSelection.FirstPts"/> /
/// <see cref="VideoSelection.LastEndPts"/>）になる。画面に表示した範囲＝保存される範囲を計画の段階で保証する。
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

        // 保存できるクリップだけを対象にする（安全境界の外・空・逆転・完全重複は除外）。
        // 判定は UI の保存前検査と同じ規則を使う（ExportableClipSelector）。
        var exportable = ExportableClipSelector.Select(_planner, clips);
        var exportableIds = exportable.Select(clip => clip.Id).ToHashSet();

        foreach (var clip in clips.OrderedClips)
        {
            if (!exportableIds.Contains(clip.Id)) continue;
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
                // 宣言値ではなく実際に保存するパケット列の端点を使う（表示範囲＝保存範囲）。
                selection.FirstPts,
                selection.LastEndPts,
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
