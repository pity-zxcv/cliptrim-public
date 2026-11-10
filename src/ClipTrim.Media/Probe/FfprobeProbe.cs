using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;

namespace ClipTrim.Media.Probe;

/// <summary>
/// ffprobe の生データと、アプリが使う <see cref="ProbeResult"/> の組。
/// <para>
/// <paramref name="RawJson"/> は ffprobe が返した JSON 文書そのもの。ディスクキャッシュ
/// （<see cref="Cache.MediaIndexCache"/>）へ保存し、次回起動時に同じ文書から同じ解析結果を
/// 作り直すために使う。手元で組み立てた文書ではない場合は空。
/// </para>
/// </summary>
public sealed record ProbeOutcome(ProbeResult Result, FfprobeDocument Document, string RawJson = "");

/// <summary>
/// ffprobe による基本解析（<see cref="IMediaProbe"/> の実装）。
/// <para>
/// 引数は <see cref="ProcessStartInfo.ArgumentList"/> で渡し、シェル文字列連結をしない（design §8）。
/// 出力は <c>-print_format json</c> の構造化データだけを正本とし、stderr の文章では成否を判定しない
/// （technical-spec §3）。
/// </para>
/// </summary>
public sealed class FfprobeProbe : IMediaProbe
{
    private readonly MediaToolLocator _locator;
    private readonly TimeSpan _timeout;

    public FfprobeProbe(MediaToolLocator? locator = null, TimeSpan? timeout = null)
    {
        _locator = locator ?? MediaToolLocator.CreateDefault();
        _timeout = timeout ?? TimeSpan.FromSeconds(60);
    }

    /// <summary>
    /// 解析結果のディスクキャッシュを使うか。既定は有効。
    /// 同じ内容（ボリューム通し番号＋ファイル ID＋サイズ＋更新時刻）と、同じ ffprobe の実体のときだけ再利用する。
    /// </summary>
    public bool EnableDiskCache { get; set; } = true;

    /// <summary>ディスクキャッシュの置き場所。null なら既定（%LOCALAPPDATA%\ClipTrim\cache\index）。</summary>
    public string? DiskCacheDirectory { get; set; }

    /// <summary>キャッシュのヒット・ミスを記録する先（ログ用）。null なら何もしない。</summary>
    public Action<string>? CacheLog { get; set; }

    /// <summary>この解析器が使うツール解決。</summary>
    public MediaToolLocator Locator => _locator;

    public async Task<ProbeResult> ProbeAsync(string path, CancellationToken cancellationToken = default)
    {
        var outcome = await ProbeDocumentAsync(path, cancellationToken).ConfigureAwait(false);
        return outcome.Result;
    }

    /// <summary>生の ffprobe 文書も返す。適格性の詳細表示や索引構築の再利用に使う。</summary>
    public async Task<ProbeOutcome> ProbeDocumentAsync(string path, CancellationToken cancellationToken = default)
    {
        var fullPath = ResolveInputPath(path);

        // 同じ内容・同じ ffprobe の実体であれば、前回の ffprobe 出力から同じ解析結果を作れる。
        var cache = EnableDiskCache ? Cache.MediaIndexCache.CreateDefault(DiskCacheDirectory) : null;
        var toolIdentity = cache is null ? null : Cache.MediaToolIdentity.TryRead(_locator.FindExecutable(MediaToolKind.Ffprobe));
        var fileIdentity = cache is null || toolIdentity is null ? null : Win32FileIdentityReader.TryRead(fullPath);

        string? cacheMissReason = null;
        if (cache is not null && toolIdentity is not null && fileIdentity is not null)
        {
            if (cache.TryReadProbe(fileIdentity, toolIdentity, out var cachedDocument, out var cachedToolVersion, out cacheMissReason))
            {
                try
                {
                    var cachedOutcome = BuildOutcome(
                        fullPath,
                        FfprobeDocument.Parse(cachedDocument),
                        MediaToolLocator.GetToolName(MediaToolKind.Ffprobe),
                        cachedToolVersion,
                        cachedDocument);
                    CacheLog?.Invoke($"probe キャッシュ: ヒット（{fullPath}）");
                    return cachedOutcome;
                }
                catch (Exception exception) when (exception is JsonException or InvalidOperationException or FormatException)
                {
                    cacheMissReason = "保存された文書を解析できません（" + exception.Message + "）";
                }
            }
        }
        else
        {
            cacheMissReason = "キャッシュを使えません";
        }

        CacheLog?.Invoke("probe キャッシュ: ミス（" + (cacheMissReason ?? "内容が一致しません") + "）");

        var tool = await _locator.ResolveAsync(MediaToolKind.Ffprobe, cancellationToken).ConfigureAwait(false);

        var arguments = new[]
        {
            "-hide_banner",
            "-v", "error",
            "-print_format", "json",
            "-show_format",
            "-show_streams",
            fullPath,
        };

        var startInfo = ProcessRunner.CreateStartInfo(tool.ExecutablePath, arguments);
        ProcessCapture capture;
        try
        {
            capture = await ProcessRunner
                .RunToEndAsync(startInfo, _timeout, ProcessPriorityClass.BelowNormal, cancellationToken)
                .ConfigureAwait(false);
        }
        catch (MediaToolException ex)
        {
            throw new MediaToolException($"ffprobe を実行できませんでした: {fullPath}", ex.StandardError ?? ex.Message, ex);
        }

        if (capture.ExitCode != 0)
        {
            throw new MediaToolException(
                $"ffprobe が入力を読み取れませんでした（終了コード {capture.ExitCode}）: {fullPath}",
                capture.StandardError);
        }

        var document = FfprobeDocument.Parse(capture.StandardOutput);
        var outcome = BuildOutcome(fullPath, document, tool.Name, tool.Version, capture.StandardOutput);

        if (cache is not null && toolIdentity is not null && fileIdentity is not null)
        {
            cache.TryWriteProbe(fileIdentity, toolIdentity, capture.StandardOutput, tool.Name, tool.Version, CacheLog);
        }

        return outcome;
    }

    /// <summary>
    /// ffprobe 文書から <see cref="ProbeOutcome"/> を組み立てる。実行経路とキャッシュ経路で
    /// 同じ関数を通すことで、適格性判定・時刻基準・ストリーム情報が経路で変わらないことを保証する。
    /// </summary>
    private static ProbeOutcome BuildOutcome(string fullPath, FfprobeDocument document, string toolName, string toolVersion, string rawJson)
    {
        var identity = CreateIdentity(fullPath);
        var movieTimeBase = ComputeMovieTimeBase(document.Streams);
        var eligibility = EligibilityValidator.Combine(
            EligibilityValidator.Validate(document),
            EligibilityValidator.ValidateExtension(fullPath, document));
        var streams = document.Streams.Select(MapStream).ToList();

        var result = new ProbeResult(
            fullPath,
            identity,
            streams,
            movieTimeBase,
            eligibility,
            toolName,
            toolVersion);

        return new ProbeOutcome(result, document, rawJson);
    }

    /// <summary>
    /// 映像と音声の time_base を正確に表現できる共通 timescale を作る（technical-spec §6）。
    /// 本素材では 1/15360 と 1/48000 の最小公倍数から 1/384000 になる。
    /// </summary>
    public static TimeBase ComputeMovieTimeBase(IReadOnlyList<FfprobeStreamInfo> streams)
    {
        ArgumentNullException.ThrowIfNull(streams);
        long unit = 1;
        foreach (var stream in streams)
        {
            if (!stream.IsVideo && !stream.IsAudio) continue;
            var timeBase = stream.TimeBase;
            // tick = Numerator / Denominator 秒。1/unit 秒が tick の整数倍になる最小の unit を求める。
            var reduced = timeBase.Denominator / MediaMath.Gcd(timeBase.Numerator, timeBase.Denominator);
            unit = MediaMath.Lcm(unit, reduced);
        }

        return new TimeBase(1, unit <= 0 ? 1 : unit);
    }

    /// <summary>ストリーム情報を Core の <see cref="StreamDescriptor"/> へ移す。</summary>
    public static StreamDescriptor MapStream(FfprobeStreamInfo stream)
    {
        ArgumentNullException.ThrowIfNull(stream);
        var kind = stream.IsVideo ? StreamKind.Video : stream.IsAudio ? StreamKind.Audio : StreamKind.Other;

        VideoStreamInfo? video = stream.IsVideo
            ? new VideoStreamInfo(
                Width: stream.Width,
                Height: stream.Height,
                CodedWidth: stream.CodedWidth,
                CodedHeight: stream.CodedHeight,
                PixelFormat: stream.PixelFormat,
                Profile: stream.Profile,
                Level: stream.Level,
                ColorRange: stream.ColorRange,
                ColorSpace: stream.ColorSpace,
                ColorTransfer: stream.ColorTransfer,
                ColorPrimaries: stream.ColorPrimaries,
                SampleAspectRatio: stream.SampleAspectRatio,
                DisplayAspectRatio: stream.DisplayAspectRatio,
                HasBFrames: stream.HasBFrames != 0,
                AverageFrameRate: stream.AverageFrameRate,
                ExtradataSize: stream.ExtradataSize)
            : null;

        AudioStreamInfo? audio = stream.IsAudio
            ? new AudioStreamInfo(
                SampleRate: stream.SampleRate,
                Channels: stream.Channels,
                ChannelLayout: stream.ChannelLayout,
                Profile: stream.Profile,
                InitialPadding: stream.InitialPadding)
            : null;

        return new StreamDescriptor(
            Index: stream.Index,
            Kind: kind,
            CodecName: stream.CodecName,
            CodecTag: stream.CodecTagString,
            TimeBase: stream.TimeBase,
            DurationTicks: stream.DurationTicks,
            CodecConfigHash: ComputeCodecConfigHash(stream),
            Video: video,
            Audio: audio,
            Language: stream.Language,
            HandlerName: stream.HandlerName,
            IsDefault: stream.IsDefault);
    }

    /// <summary>
    /// codec config の同一性を示す値。
    /// <para>
    /// 注意: ffprobe の stream 情報からは hvcC / AudioSpecificConfig の実バイト列を取得できない。
    /// そのためここでは <c>codec_tag + profile + level + extradata_size</c> を連結した SHA-256 を
    /// 「codec config hash」として代用している。これは実バイト列の同一性を保証しない。
    /// 保存時の codec config 維持の検証は、出力 MP4 のコンテナーから実際の extradata を読み出して
    /// 比較する工程（Export/Verify 側）で行うこと。設計 §4 の「codec config を維持」の判定に、
    /// この値だけを使わない。
    /// </para>
    /// </summary>
    public static string ComputeCodecConfigHash(FfprobeStreamInfo stream)
    {
        ArgumentNullException.ThrowIfNull(stream);
        var material = string.Join(
            '|',
            stream.CodecName,
            stream.CodecTagString,
            stream.Profile,
            stream.Level?.ToString(System.Globalization.CultureInfo.InvariantCulture) ?? "-",
            stream.ExtradataSize.ToString(System.Globalization.CultureInfo.InvariantCulture));
        var bytes = SHA256.HashData(Encoding.UTF8.GetBytes(material));
        return Convert.ToHexString(bytes).ToLowerInvariant();
    }

    /// <summary>
    /// パスから実体識別情報を作る。SHA-256 は probe では計算しない（2 GiB 超の全読みを避ける）。
    /// <see cref="FileFingerprint"/> で必要な場面だけ計算し、その値を差し替える。
    /// </summary>
    public static SourceIdentity CreateIdentity(string path)
    {
        var fullPath = Path.GetFullPath(path);
        var info = Win32FileIdentityReader.Read(fullPath);
        return new SourceIdentity(
            fullPath,
            info.VolumeSerial,
            info.FileId,
            info.Size,
            info.LastWriteTimeUtc,
            info.CapturedAtUtc,
            FileFingerprint.NotComputed);
    }

    private static string ResolveInputPath(string path)
    {
        if (string.IsNullOrWhiteSpace(path)) throw new ArgumentException("パスが空です", nameof(path));
        var fullPath = Path.GetFullPath(path);
        if (!File.Exists(fullPath)) throw new MediaInputException($"ファイルが見つかりません: {fullPath}");
        return fullPath;
    }
}