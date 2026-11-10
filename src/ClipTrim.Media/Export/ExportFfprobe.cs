using System.Diagnostics;
using System.Text.Json;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;

namespace ClipTrim.Media.Export;

/// <summary>
/// 検証用の ffprobe 呼び出し。JSON 解析は media の <see cref="FfprobeDocument"/> を再利用し、
/// 検証だけが必要とするパケット（payload ハッシュ・file offset・編集情報の無視）を追加で読む。
/// </summary>
internal sealed class ExportFfprobe
{
    private readonly MediaToolLocator _locator;
    private readonly TimeSpan _timeout;
    private MediaTool? _ffprobe;

    public ExportFfprobe(MediaToolLocator locator, TimeSpan? timeout = null)
    {
        _locator = locator ?? throw new ArgumentNullException(nameof(locator));
        _timeout = timeout ?? TimeSpan.FromMinutes(30);
    }

    public async Task<MediaTool> ResolveAsync(CancellationToken cancellationToken = default) =>
        _ffprobe ??= await _locator.ResolveAsync(MediaToolKind.Ffprobe, cancellationToken).ConfigureAwait(false);

    /// <summary>format と stream を読む。</summary>
    public async Task<FfprobeDocument> GetDocumentAsync(string path, CancellationToken cancellationToken = default)
    {
        var tool = await ResolveAsync(cancellationToken).ConfigureAwait(false);
        var arguments = new[]
        {
            "-hide_banner",
            "-v", "error",
            "-print_format", "json",
            "-show_format",
            "-show_streams",
            path,
        };
        var capture = await RunToEndAsync(tool, arguments, cancellationToken).ConfigureAwait(false);
        return FfprobeDocument.Parse(capture.StandardOutput);
    }

    /// <summary>パケット一覧を読む。検証では data_hash と -ignore_editlist を併用する。</summary>
    public async Task<IReadOnlyList<ExportPacket>> ReadPacketsAsync(
        string path,
        bool withDataHash,
        bool ignoreEditList,
        CancellationToken cancellationToken = default)
    {
        var tool = await ResolveAsync(cancellationToken).ConfigureAwait(false);
        var arguments = new List<string>
        {
            "-hide_banner",
            "-v", "error",
            "-print_format", "json",
            "-show_packets",
            "-show_entries", "packet=stream_index,pts,dts,duration,pos,size,flags" + (withDataHash ? ",data_hash" : string.Empty),
        };
        if (withDataHash)
        {
            arguments.Add("-show_data_hash");
            arguments.Add("sha256");
        }

        if (ignoreEditList)
        {
            arguments.Add("-ignore_editlist");
            arguments.Add("1");
        }

        arguments.Add(path);
        var capture = await RunToEndAsync(tool, arguments, cancellationToken).ConfigureAwait(false);
        return ExportPacket.ParsePackets(capture.StandardOutput);
    }

    /// <summary>復号した映像フレーム数を数える（Strong 検証）。</summary>
    public async Task<long> CountDecodedVideoFramesAsync(string path, CancellationToken cancellationToken = default)
    {
        var tool = await ResolveAsync(cancellationToken).ConfigureAwait(false);
        var arguments = new[]
        {
            "-hide_banner",
            "-v", "error",
            "-print_format", "json",
            "-count_frames",
            "-select_streams", "v:0",
            "-show_entries", "stream=nb_read_frames",
            path,
        };
        var capture = await RunToEndAsync(tool, arguments, cancellationToken).ConfigureAwait(false);
        using var document = JsonDocument.Parse(capture.StandardOutput);
        if (document.RootElement.TryGetProperty("streams", out var streams) && streams.GetArrayLength() > 0)
        {
            var property = streams[0].TryGetProperty("nb_read_frames", out var value) ? value : default;
            if (property.ValueKind == JsonValueKind.Number && property.TryGetInt64(out var number)) return number;
            if (property.ValueKind == JsonValueKind.String
                && long.TryParse(property.GetString(), System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out var parsed))
            {
                return parsed;
            }
        }

        return -1;
    }

    private async Task<ProcessCapture> RunToEndAsync(MediaTool tool, IReadOnlyList<string> arguments, CancellationToken cancellationToken)
    {
        var startInfo = ProcessRunner.CreateStartInfo(tool.ExecutablePath, arguments.ToArray());
        try
        {
            var capture = await ProcessRunner
                .RunToEndAsync(startInfo, _timeout, ProcessPriorityClass.BelowNormal, cancellationToken)
                .ConfigureAwait(false);
            if (capture.ExitCode != 0)
            {
                throw new VerificationToolException(
                    $"ffprobe が失敗しました（終了コード {capture.ExitCode}）",
                    capture.StandardError);
            }

            return capture;
        }
        catch (MediaToolException exception)
        {
            throw new VerificationToolException(exception.Message, exception.StandardError ?? string.Empty, exception);
        }
    }
}

/// <summary>検証用の ffprobe / ffmpeg 実行の失敗。</summary>
internal sealed class VerificationToolException : Exception
{
    public VerificationToolException(string message, string standardError, Exception? inner = null)
        : base(message + (string.IsNullOrWhiteSpace(standardError) ? string.Empty : " / " + standardError.Trim()), inner)
    {
        StandardError = standardError;
    }

    public string StandardError { get; }
}
