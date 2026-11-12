using System.Diagnostics;
using System.Globalization;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Tools;

namespace ClipTrim.Media.Analysis;

/// <summary>
/// ffmpeg で音声をトラックごとに PCM へ落とし、学習用のフレーム特徴を作る
/// （docs/auto-cut-learning-plan.md §4.2 の「音声フレーム特徴」）。
/// </summary>
/// <remarks>
/// <para>
/// 指定は計画書のとおり <c>-map 0:a:{n} -ac 1 -ar 16000 -f s16le -</c>。引数は
/// <see cref="ProcessRunner.CreateStartInfo"/>（<c>ArgumentList</c>）で渡し、シェルを通さない
/// （日本語・空白入りのパスで壊れない。設計 §8）。
/// </para>
/// <para>
/// トラックごとに独立したプロセスを起動する。多重化された音声を 1 本の出力へ混ぜると、
/// どのトラックの音が大きいのか分からなくなり学習の特徴として使えない。上限は
/// <see cref="BaseSignals.MaximumAudioTracks"/> 本（計画書 §4.2）で、CPU を占有しないよう
/// 優先度は BelowNormal、同時実行も 1 本ずつに絞る（UI を止めない。I5）。
/// </para>
/// <para>
/// 失敗したトラックは「そのトラックが無かった」として扱い、例外を外へ出さない
/// （学習は fail-open。不変条件 I5）。音声なしの録画は空配列を返す。
/// </para>
/// </remarks>
public sealed class FfmpegAudioFeatureExtractor
{
    /// <summary>解析に使うサンプルレート（<see cref="AudioFrameAnalyzer.SampleRate"/> と一致させる）。</summary>
    public const int AnalysisSampleRate = AudioFrameAnalyzer.SampleRate;

    private readonly MediaToolLocator _locator;
    private readonly TimeSpan _timeout;

    public FfmpegAudioFeatureExtractor(MediaToolLocator? locator = null, TimeSpan? timeout = null)
    {
        _locator = locator ?? MediaToolLocator.CreateDefault();
        _timeout = timeout ?? TimeSpan.FromMinutes(10);
    }

    /// <summary>
    /// 音声トラックごとのフレーム特徴を返す。PTS は <paramref name="videoTimeBase"/> へ換算済み
    /// （音声 time_base のままだと映像と突き合わせられない）。
    /// </summary>
    /// <param name="path">元動画。</param>
    /// <param name="audioStreamIndices">音声ストリームのインデックス（ffprobe の stream index）。</param>
    /// <param name="audioTimeBases">音声ストリームの time_base（インデックスと対）。</param>
    /// <param name="videoTimeBase">換算先の映像 time_base。</param>
    /// <param name="cancellationToken">中止。</param>
    public async Task<IReadOnlyList<TrackFeatures>> ExtractAsync(
        string path,
        IReadOnlyList<int> audioStreamIndices,
        IReadOnlyDictionary<int, TimeBase> audioTimeBases,
        TimeBase videoTimeBase,
        CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(path);
        ArgumentNullException.ThrowIfNull(audioStreamIndices);
        ArgumentNullException.ThrowIfNull(audioTimeBases);

        if (audioStreamIndices.Count == 0) return Array.Empty<TrackFeatures>();

        var fullPath = Path.GetFullPath(path);
        if (!File.Exists(fullPath)) return Array.Empty<TrackFeatures>();

        MediaTool tool;
        try
        {
            tool = await _locator.ResolveAsync(MediaToolKind.Ffmpeg, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception exception) when (exception is MediaToolException or IOException)
        {
            // ffmpeg が無い環境では音声特徴を作らない（映像統計だけで学習を続ける）。
            return Array.Empty<TrackFeatures>();
        }

        var results = new List<TrackFeatures>();
        var limit = Math.Min(audioStreamIndices.Count, BaseSignals.MaximumAudioTracks);
        for (var ordinal = 0; ordinal < limit; ordinal++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var streamIndex = audioStreamIndices[ordinal];
            audioTimeBases.TryGetValue(streamIndex, out var audioTimeBase);

            try
            {
                var features = await ExtractTrackAsync(
                    tool,
                    fullPath,
                    ordinal,
                    streamIndex,
                    audioTimeBase,
                    videoTimeBase,
                    cancellationToken).ConfigureAwait(false);
                if (features is not null) results.Add(features);
            }
            catch (OperationCanceledException)
            {
                throw;
            }
            catch (Exception exception) when (exception is MediaToolException or IOException or UnauthorizedAccessException)
            {
                // 壊れたトラックは出さない。録画全体の学習を止めない（I5）。
                Trace.WriteLine($"audio feature extraction failed for stream {streamIndex}: {exception.Message}");
            }
        }

        return results;
    }

    private async Task<TrackFeatures?> ExtractTrackAsync(
        MediaTool tool,
        string fullPath,
        int audioOrdinal,
        int streamIndex,
        TimeBase audioTimeBase,
        TimeBase videoTimeBase,
        CancellationToken cancellationToken)
    {
        // -map 0:a:{n} は「n 番目の音声ストリーム」を指す。映像・データを混ぜない。
        var arguments = new[]
        {
            "-hide_banner",
            "-v", "error",
            "-nostdin",
            "-i", fullPath,
            "-map", "0:a:" + audioOrdinal.ToString(CultureInfo.InvariantCulture),
            "-vn", "-sn", "-dn",
            "-ac", "1",
            "-ar", AnalysisSampleRate.ToString(CultureInfo.InvariantCulture),
            "-f", "s16le",
            "-",
        };

        var startInfo = ProcessRunner.CreateStartInfo(tool.ExecutablePath, arguments);
        using var process = ProcessRunner.StartProcess(startInfo);
        ProcessRunner.TrySetPriority(process, ProcessPriorityClass.BelowNormal);
        var stderrTask = process.StandardError.ReadToEndAsync(CancellationToken.None);

        MemoryStream buffer;
        try
        {
            buffer = new MemoryStream(1024 * 256);
            await process.StandardOutput.BaseStream.CopyToAsync(buffer, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            ProcessRunner.Kill(process);
            throw;
        }
        catch (Exception)
        {
            ProcessRunner.Kill(process);
            throw;
        }

        await ProcessRunner.WaitOrKillAsync(process, tool.ExecutablePath, _timeout, cancellationToken).ConfigureAwait(false);
        var standardError = await stderrTask.ConfigureAwait(false);
        if (process.ExitCode != 0)
        {
            throw new MediaToolException(
                $"音声を読み出せませんでした（終了コード {process.ExitCode}）: {fullPath}",
                standardError);
        }

        byte[] pcm;
        using (buffer) pcm = buffer.ToArray();
        if (pcm.Length < AudioFrameAnalyzer.WindowSamples * 2) return null;

        var analysis = AudioFrameAnalyzer.Analyze(pcm);
        if (analysis.FrameCount == 0) return null;

        // サンプル番号 → 音声 PTS → 映像 time_base。音声 time_base が分からない場合は
        // サンプルレートから time_base を組み立てる（24 kHz 等では約分されない値でも正確に換算できる）。
        var resolvedAudioTimeBase = audioTimeBase.Numerator > 0 && audioTimeBase.Denominator > 0
            ? audioTimeBase
            : new TimeBase(1, AnalysisSampleRate);

        var framePts = new long[analysis.FrameCount];
        for (var i = 0; i < framePts.Length; i++)
        {
            var audioPts = MediaMath.Rescale(analysis.FrameStartSamples[i], new TimeBase(1, AnalysisSampleRate), resolvedAudioTimeBase);
            framePts[i] = MediaMath.Rescale(audioPts, resolvedAudioTimeBase, videoTimeBase);
        }

        var frameLengthPts = Math.Max(1, MediaMath.Rescale(AudioFrameAnalyzer.HopSamples, new TimeBase(1, AnalysisSampleRate), videoTimeBase));

        return new TrackFeatures(
            streamIndex,
            new AudioFrameSample(framePts, frameLengthPts, analysis.RmsDb, analysis.Peak, analysis.ZeroCrossingRate, analysis.BandEnergyDb, analysis.SpectralFlux));
    }

    /// <summary>1 トラック分の抽出結果。</summary>
    /// <param name="StreamIndex">ffprobe のストリーム番号。</param>
    /// <param name="Frames">フレーム特徴（PTS は映像 time_base へ換算済み）。</param>
    public sealed record TrackFeatures(int StreamIndex, AudioFrameSample Frames);
}

/// <summary>PTS 換算済みの音声フレーム特徴（<see cref="BaseSignalAudio"/> の中身と同じ並び）。</summary>
/// <param name="FrameStartPts">フレーム開始 PTS（映像 time_base）。</param>
/// <param name="FrameLengthPts">1 フレームの長さ（映像 time_base）。</param>
/// <param name="RmsDb">RMS（dBFS）。</param>
/// <param name="Peak">ピーク（0〜1）。</param>
/// <param name="ZeroCrossingRate">ゼロ交差率（0〜1）。</param>
/// <param name="BandEnergyDb">帯域エネルギー（フレーム × 6）。</param>
/// <param name="SpectralFlux">スペクトルフラックス。</param>
public sealed record AudioFrameSample(
    long[] FrameStartPts,
    long FrameLengthPts,
    float[] RmsDb,
    float[] Peak,
    float[] ZeroCrossingRate,
    float[] BandEnergyDb,
    float[] SpectralFlux);
