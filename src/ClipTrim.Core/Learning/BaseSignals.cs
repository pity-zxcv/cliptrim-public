namespace ClipTrim.Core.Learning;

/// <summary>
/// 録画1本分の基礎信号（docs/auto-cut-learning-plan.md §4.2）。保存形式と1:1に対応する。
/// </summary>
/// <remarks>
/// <para>
/// 元動画は保存後に削除されるので、後から特徴を作り直せるように「加工前に近い信号」を残す。
/// 窓平均などの派生は保存せず学習時に計算する（<see cref="FeatureBuilder"/>）。
/// </para>
/// <para>
/// 配列の添字はすべて <see cref="SegmentGrid"/> のセグメント番号に揃える。セグメント数が
/// <see cref="SegmentCount"/> と一致しない配列は壊れた記録として扱い、読み込み時に捨てる。
/// </para>
/// <para>
/// スキーマを変えるときは <see cref="SchemaVersion"/> を上げる。読めない版は「無いもの」として扱い、
/// 例外にしない（学習は fail-open。docs/auto-cut-learning-plan.md 不変条件 I5）。
/// </para>
/// </remarks>
public sealed class BaseSignals
{
    /// <summary>この記録の形式。<see cref="FeatureSchemaVersion"/> とは別（保存形式と特徴量定義の版）。</summary>
    public const int SchemaVersion = 1;

    /// <summary>特徴量の定義の版。<see cref="FeatureBuilder"/> が作り方を変えたら上げる。</summary>
    /// <remarks>
    /// 2: キーフレーム比・最大フレーム比・無音率・帯域比・音声レートも録画内正規化へ
    /// （生の比は録画ごとの水準が違いすぎて、別素材で確率が全域 0 に潰れた）。
    /// </remarks>
    public const int FeatureSchemaVersion = 2;

    /// <summary>音声トラックの上限（計画書 §4.2 の「最大 4」）。</summary>
    public const int MaximumAudioTracks = 4;

    public BaseSignals(SegmentGrid grid, BaseSignalHeader header, BaseSignalVideo video, IReadOnlyList<BaseSignalAudio> audio)
    {
        Grid = grid ?? throw new ArgumentNullException(nameof(grid));
        Header = header ?? throw new ArgumentNullException(nameof(header));
        Video = video ?? throw new ArgumentNullException(nameof(video));
        Audio = audio ?? throw new ArgumentNullException(nameof(audio));

        if (video.SegmentCount != grid.Count)
        {
            throw new ArgumentException($"映像信号のセグメント数 {video.SegmentCount} が区間数 {grid.Count} と一致しません", nameof(video));
        }

        foreach (var track in audio)
        {
            if (track.SegmentCount != grid.Count)
            {
                throw new ArgumentException($"音声信号のセグメント数 {track.SegmentCount} が区間数 {grid.Count} と一致しません", nameof(audio));
            }
        }
    }

    public SegmentGrid Grid { get; }

    public BaseSignalHeader Header { get; }

    public BaseSignalVideo Video { get; }

    /// <summary>音声トラックごとの信号（最大 <see cref="MaximumAudioTracks"/> 本。音声なしなら空）。</summary>
    public IReadOnlyList<BaseSignalAudio> Audio { get; }

    public int SegmentCount => Grid.Count;

    /// <summary>音声が1本も無い録画か。特徴量では全ゼロとして扱う。</summary>
    public bool HasAudio => Audio.Count > 0;
}

/// <summary>録画レベルの情報（計画書 §4.2 の「境界」「メタ」）。</summary>
/// <param name="VideoTimeBaseNumerator">映像 time_base の分子。</param>
/// <param name="VideoTimeBaseDenominator">映像 time_base の分母。</param>
/// <param name="VideoEndPts">映像終端の PTS（排他）。</param>
/// <param name="FileName">元動画のファイル名（プロファイル判定に使う）。</param>
/// <param name="Directory">元動画のフォルダー（プロファイル判定に使う）。</param>
/// <param name="Width">映像の幅。不明なら0。</param>
/// <param name="Height">映像の高さ。不明なら0。</param>
/// <param name="FrameRateNumerator">fps の分子。不明なら0。</param>
/// <param name="FrameRateDenominator">fps の分母。不明なら0。</param>
/// <param name="CapturedAt">この信号を取った時刻。</param>
public sealed record BaseSignalHeader(
    int VideoTimeBaseNumerator,
    int VideoTimeBaseDenominator,
    long VideoEndPts,
    string FileName,
    string Directory,
    int Width,
    int Height,
    int FrameRateNumerator,
    int FrameRateDenominator,
    DateTimeOffset CapturedAt);

/// <summary>セグメントごとの映像パケット統計（<see cref="PacketIndex.Video"/> から追加コスト0で作れる）。</summary>
/// <param name="SegmentCount">セグメント数。</param>
/// <param name="TotalBytes">セグメント内の合計バイト。</param>
/// <param name="KeyFrameBytes">セグメント内のキーフレームのバイト合計。</param>
/// <param name="MaxFrameBytes">セグメント内の最大フレームバイト。</param>
/// <param name="FrameCount">セグメント内のフレーム数。</param>
public sealed record BaseSignalVideo(
    int SegmentCount,
    long[] TotalBytes,
    long[] KeyFrameBytes,
    int[] MaxFrameBytes,
    int[] FrameCount);

/// <summary>
/// セグメントごとの音声パケット統計と、50 ms フレームの音声特徴（計画書 §4.2）。
/// </summary>
/// <param name="SegmentCount">セグメント数。</param>
/// <param name="PacketBytes">セグメント内の合計バイト。</param>
/// <param name="FrameStartPts">音声フレームの開始 PTS（映像 time_base へ換算済み）。</param>
/// <param name="FrameLengthPts">音声フレーム1個の長さ（映像 time_base）。</param>
/// <param name="RmsDb">フレームごとの RMS（dBFS、-100〜0）。</param>
/// <param name="Peak">フレームごとのピーク（0〜1）。</param>
/// <param name="ZeroCrossingRate">フレームごとのゼロ交差率（0〜1）。</param>
/// <param name="BandEnergyDb">
/// 帯域エネルギー（dBFS）。フレームごとに 6 本（150 / 400 / 1000 / 2500 / 6000 Hz の区切り）。
/// 長さは <c>FrameStartPts.Length * 6</c>。
/// </param>
/// <param name="SpectralFlux">フレームごとのスペクトルフラックス（0〜1 目安）。</param>
public sealed record BaseSignalAudio(
    int SegmentCount,
    long[] PacketBytes,
    long[] FrameStartPts,
    long FrameLengthPts,
    float[] RmsDb,
    float[] Peak,
    float[] ZeroCrossingRate,
    float[] BandEnergyDb,
    float[] SpectralFlux)
{
    /// <summary>1フレームあたりの帯域数（<see cref="BandEnergyDb"/> の係数）。</summary>
    public const int BandCount = 6;

    public int FrameCount => FrameStartPts.Length;
}
