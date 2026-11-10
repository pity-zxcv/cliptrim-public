using ClipTrim.Core;

namespace ClipTrim.Media.Probe;

/// <summary>適格性の理由コード。UI の詳細表示とログで使う。文言は日本語。</summary>
public static class EligibilityCodes
{
    public const string ContainerUnsupported = "container.unsupported";
    public const string ContainerExtensionMismatch = "container.extension_mismatch";
    public const string VideoMissing = "video.missing";
    public const string VideoMultiple = "video.multiple";
    public const string VideoCodecUnsupported = "video.codec.unsupported";
    public const string VideoProfileUnsupported = "video.profile.unsupported";
    public const string VideoPixelFormatUnsupported = "video.pixel_format.unsupported";
    public const string VideoCodecTagUnsupported = "video.codec_tag.unsupported";
    public const string VideoBFramesUnsupported = "video.b_frames.unsupported";
    public const string VideoHdrUnsupported = "video.hdr.unsupported";
    public const string VideoVariableFrameRate = "video.variable_frame_rate.unsupported";
    public const string VideoRandomAccessUnverified = "video.random_access.unverified";
    public const string AudioMissing = "audio.missing";
    public const string AudioMultiple = "audio.multiple";
    public const string AudioCodecUnsupported = "audio.codec.unsupported";
    public const string AudioProfileUnsupported = "audio.profile.unsupported";
    public const string IndexFirstFrameNotKey = "index.first_frame.not_key";
    public const string IndexNoSafeBoundary = "index.safe_boundary.none";
    public const string IndexFrameDurationIrregular = "index.frame_duration.irregular";
    public const string IndexDtsNotMonotonic = "index.dts.not_monotonic";
    public const string ToolVersionMismatch = "tool.version_mismatch";
}

/// <summary>
/// 入力適格性の判定（technical-spec §5、design §4）。
/// <para>
/// 初版の受け入れ対象は「MP4 / HEVC Main 8bit 4:2:0 / IDR ベース / AAC-LC」だけとする。
/// それ以外（CRA・open GOP・VFR・10bit・HDR・MKV など）は「未検証」として
/// <see cref="EligibilitySeverity.Blocking"/> を返し、黙って別形式へ変換も再エンコードもしない。
/// </para>
/// <para>
/// ここで判定できるのは ffprobe が公開しているコンテナー・ストリーム情報まで。CRA や open GOP の
/// 有無は NAL 単体を調べないと確定しないため、<see cref="EligibilityCodes.VideoRandomAccessUnverified"/>
/// として「未確認」を明示し、索引側の検査（<see cref="ValidateIndex"/>）と合わせて判断する。
/// </para>
/// </summary>
public static class EligibilityValidator
{
    /// <summary>
    /// 初版で受け入れるコンテナーの ffprobe format_name 要素。ffmpeg は QuickTime/MOV 系を
    /// 1つの demuxer で扱い "mov,mp4,m4a,3gp,3g2,mj2" と返すため、要素単位で判定する。
    /// </summary>
    private static readonly string[] AcceptedContainerTokens = { "mov", "mp4", "m4a", "3gp", "3g2", "mj2" };

    private static readonly string[] AcceptedCodecTags = { "hev1", "hvc1" };

    private static readonly string[] AcceptedPixelFormats = { "yuv420p" };

    private static readonly string[] HdrTransferFunctions = { "smpte2084", "arib-std-b67" };

    private static readonly string[] AcceptedExtensions = { ".mp4", ".mov", ".m4v" };

    /// <summary>ffprobe の結果からコンテナー・ストリーム水準の適格性を判定する。</summary>
    public static EligibilityResult Validate(FfprobeDocument document)
    {
        ArgumentNullException.ThrowIfNull(document);
        var issues = new List<EligibilityIssue>();

        ValidateContainer(document, issues);
        var video = ValidateVideoStreams(document, issues);
        ValidateAudioStreams(document, issues);

        if (video is not null)
        {
            // has_b_frames=0 だけで制限を満たすと判定しない（technical-spec §5）。
            // 実際に境界で独立復号できるかは索引・NAL 検査側の責務として明示する。
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoRandomAccessUnverified,
                EligibilitySeverity.Info,
                "ランダムアクセス構造（CRA・open GOP の有無）は NAL 解析で別途確認します。"));
        }

        return Create(issues);
    }

    /// <summary>
    /// 索引から分かる事実（先頭フレームの独立復号可否・境界の有無・フレーム間隔の均一さ・DTS 順序）で
    /// 適格性を追加判定する。ffprobe のストリーム情報だけでは VFR を確定できないため、こちらで検査する。
    /// </summary>
    public static EligibilityResult ValidateIndex(PacketIndex index, bool firstVideoFrameIsKey)
    {
        ArgumentNullException.ThrowIfNull(index);
        var issues = new List<EligibilityIssue>();
        var video = index.Video;

        if (!firstVideoFrameIsKey)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.IndexFirstFrameNotKey,
                EligibilitySeverity.Blocking,
                "先頭の映像パケットにキーフレームの印がありません。先頭からの独立復号を確認できないため保存できません。"));
        }

        if (index.SafeBoundaryPts.Count == 0)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.IndexNoSafeBoundary,
                EligibilitySeverity.Blocking,
                "安全境界が1つも見つかりません。区間を切り出す位置を決められません。"));
        }

        if (video.Count >= 3)
        {
            var nominal = video.Packets[1].Pts - video.Packets[0].Pts;
            var irregular = 0;
            var firstIrrational = -1;
            for (var i = 1; i < video.Packets.Count; i++)
            {
                var delta = video.Packets[i].Pts - video.Packets[i - 1].Pts;
                if (delta == nominal) continue;
                irregular++;
                if (firstIrrational < 0) firstIrrational = i;
            }

            if (irregular > 0)
            {
                issues.Add(new EligibilityIssue(
                    EligibilityCodes.IndexFrameDurationIrregular,
                    EligibilitySeverity.Blocking,
                    $"映像のフレーム間隔が一定ではありません（基準 {nominal} tick、不一致 {irregular} 件、最初の例は通し番号 {firstIrrational}）。"
                    + "可変フレームレートは未検証のため保存できません。"));
            }
        }

        var regressions = 0;
        for (var i = 1; i < video.Packets.Count; i++)
        {
            if (video.Packets[i].Dts < video.Packets[i - 1].Dts) regressions++;
        }

        if (regressions > 0)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.IndexDtsNotMonotonic,
                EligibilitySeverity.Blocking,
                $"映像パケットの DTS が単調増加ではありません（逆行 {regressions} 件）。未検証のため保存できません。"));
        }

        return Create(issues);
    }

    /// <summary>複数の判定結果を1つにまとめる。<see cref="EligibilityResult.IsSupported"/> はすべて真のときだけ真。</summary>
    public static EligibilityResult Combine(params EligibilityResult[] results)
    {
        ArgumentNullException.ThrowIfNull(results);
        var issues = new List<EligibilityIssue>();
        var supported = true;
        foreach (var result in results)
        {
            if (result is null) continue;
            issues.AddRange(result.Issues);
            supported &= result.IsSupported;
        }

        return new EligibilityResult(supported, issues);
    }

    private static void ValidateContainer(FfprobeDocument document, List<EligibilityIssue> issues)
    {
        var formatName = document.Format.FormatName ?? string.Empty;
        var tokens = formatName.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        if (!tokens.Any(token => AcceptedContainerTokens.Contains(token, StringComparer.OrdinalIgnoreCase)))
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.ContainerUnsupported,
                EligibilitySeverity.Blocking,
                $"コンテナー '{formatName}' は未検証です。初版は MP4（mov,mp4,m4a,3gp,3g2,mj2）だけを扱います。"));
        }
    }

    /// <summary>拡張子とコンテナーの食い違いは警告にとどめる（受け入れは拡張子で判定しない）。</summary>
    public static EligibilityResult ValidateExtension(string path, FfprobeDocument document)
    {
        var extension = Path.GetExtension(path);
        if (string.IsNullOrEmpty(extension)) return new EligibilityResult(true, Array.Empty<EligibilityIssue>());
        if (AcceptedExtensions.Contains(extension, StringComparer.OrdinalIgnoreCase))
        {
            return new EligibilityResult(true, Array.Empty<EligibilityIssue>());
        }

        return new EligibilityResult(true, new[]
        {
            new EligibilityIssue(
                EligibilityCodes.ContainerExtensionMismatch,
                EligibilitySeverity.Warning,
                $"拡張子 '{extension}' は初版の確認対象外です。コンテナー判定（{document.Format.FormatName}）の結果に従います。"),
        });
    }

    private static FfprobeStreamInfo? ValidateVideoStreams(FfprobeDocument document, List<EligibilityIssue> issues)
    {
        var videoStreams = document.VideoStreams;
        if (videoStreams.Count == 0)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoMissing,
                EligibilitySeverity.Blocking,
                "映像ストリームがありません。"));
            return null;
        }

        var video = videoStreams[0];
        if (videoStreams.Count > 1)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoMultiple,
                EligibilitySeverity.Blocking,
                $"映像ストリームが {videoStreams.Count} 本あります。複数映像は未検証です。"));
        }

        if (!string.Equals(video.CodecName, "hevc", StringComparison.OrdinalIgnoreCase))
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoCodecUnsupported,
                EligibilitySeverity.Blocking,
                $"映像コーデック '{video.CodecName}' は未検証です。初版は HEVC（H.265）だけを扱います。"));
        }

        if (!string.Equals(video.Profile, "Main", StringComparison.OrdinalIgnoreCase))
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoProfileUnsupported,
                EligibilitySeverity.Blocking,
                $"HEVC プロファイル '{video.Profile}' は未検証です。初版は Main（8bit）だけを扱います。"));
        }

        if (!AcceptedPixelFormats.Contains(video.PixelFormat, StringComparer.OrdinalIgnoreCase))
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoPixelFormatUnsupported,
                EligibilitySeverity.Blocking,
                $"画素形式 '{video.PixelFormat}' は未検証です。初版は 4:2:0 8bit（yuv420p）だけを扱います。"));
        }

        if (!AcceptedCodecTags.Contains(video.CodecTagString, StringComparer.OrdinalIgnoreCase))
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoCodecTagUnsupported,
                EligibilitySeverity.Blocking,
                $"codec tag '{video.CodecTagString}' は未検証です。初版は hev1 / hvc1 だけを扱います。"));
        }

        if (video.HasBFrames != 0)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoBFramesUnsupported,
                EligibilitySeverity.Blocking,
                $"has_b_frames={video.HasBFrames} です。B フレームを含む映像は未検証です。"));
        }

        if (HdrTransferFunctions.Contains(video.ColorTransfer, StringComparer.OrdinalIgnoreCase))
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.VideoHdrUnsupported,
                EligibilitySeverity.Blocking,
                $"伝達特性 '{video.ColorTransfer}' は HDR です。HDR は未検証です。"));
        }

        var rFrameRate = FfprobeStreamInfo.ParseRational(video.RFrameRate);
        var averageFrameRate = FfprobeStreamInfo.ParseRational(video.AverageFrameRate);
        if (rFrameRate is not null && averageFrameRate is not null)
        {
            var difference = Math.Abs(rFrameRate.Value - averageFrameRate.Value);
            if (difference > 0.001 * Math.Max(1.0, rFrameRate.Value))
            {
                issues.Add(new EligibilityIssue(
                    EligibilityCodes.VideoVariableFrameRate,
                    EligibilitySeverity.Blocking,
                    $"r_frame_rate={video.RFrameRate} と avg_frame_rate={video.AverageFrameRate} が一致しません。"
                    + "可変フレームレートは未検証です。"));
            }
        }

        return video;
    }

    private static void ValidateAudioStreams(FfprobeDocument document, List<EligibilityIssue> issues)
    {
        var audioStreams = document.AudioStreams;
        if (audioStreams.Count == 0)
        {
            // 無音素材は試験対象（technical-spec §5）。保存自体は可能とする。
            issues.Add(new EligibilityIssue(
                EligibilityCodes.AudioMissing,
                EligibilitySeverity.Warning,
                "音声ストリームがありません。映像だけを保存します。"));
            return;
        }

        if (audioStreams.Count > 1)
        {
            issues.Add(new EligibilityIssue(
                EligibilityCodes.AudioMultiple,
                EligibilitySeverity.Warning,
                $"音声ストリームが {audioStreams.Count} 本あります。複数 AAC は専用試験が済むまで注意表示にします。"));
        }

        foreach (var audio in audioStreams)
        {
            if (!string.Equals(audio.CodecName, "aac", StringComparison.OrdinalIgnoreCase))
            {
                issues.Add(new EligibilityIssue(
                    EligibilityCodes.AudioCodecUnsupported,
                    EligibilitySeverity.Blocking,
                    $"音声コーデック '{audio.CodecName}'（ストリーム {audio.Index}）は未検証です。初版は AAC-LC だけを扱います。"));
                continue;
            }

            if (!string.Equals(audio.Profile, "LC", StringComparison.OrdinalIgnoreCase))
            {
                issues.Add(new EligibilityIssue(
                    EligibilityCodes.AudioProfileUnsupported,
                    EligibilitySeverity.Blocking,
                    $"AAC プロファイル '{audio.Profile}'（ストリーム {audio.Index}）は未検証です。初版は LC だけを扱います。"));
            }
        }
    }

    private static EligibilityResult Create(List<EligibilityIssue> issues)
    {
        var supported = !issues.Any(i => i.Severity == EligibilitySeverity.Blocking);
        return new EligibilityResult(supported, issues);
    }
}
