using System.Diagnostics;
using ClipTrim.Media.Tools;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 試験用の短い MP4（HEVC Main 8bit 4:2:0 + AAC-LC、240fps、time_base 1/15360、キーフレーム間隔 250 フレーム）。
/// 実素材を使わない試験（索引経路の一致・キャッシュ）で使う。生成できない環境では null を返し、
/// 呼び出し側はその試験をスキップする。
/// </summary>
internal static class MediaFixtures
{
    /// <summary>本素材と同じ 250 フレーム間隔のキーフレームになるよう keyint を固定する。</summary>
    private const int KeyFrameInterval = 250;

    private static readonly Lazy<Task<string?>> Shared = new(CreateAsync, LazyThreadSafetyMode.ExecutionAndPublication);

    /// <summary>共有の fixture。null は ffmpeg / libx265 が使えない環境。</summary>
    public static Task<string?> GetAsync() => Shared.Value;

    /// <summary>fixture の複製を作る（内容は同じで、書き換え・更新時刻の試験に使う）。</summary>
    public static async Task<string?> CreateCopyAsync(string destinationPath)
    {
        var source = await GetAsync();
        if (source is null) return null;
        File.Copy(source, destinationPath, overwrite: true);
        return destinationPath;
    }

    private static async Task<string?> CreateAsync()
    {
        try
        {
            var locator = MediaToolLocator.CreateDefault();
            var ffmpeg = await locator.ResolveAsync(MediaToolKind.Ffmpeg);
            var directory = Path.Combine(Path.GetTempPath(), "cliptrim-media-fixtures-" + Environment.ProcessId);
            Directory.CreateDirectory(directory);
            var path = Path.Combine(directory, "fixture.mp4");
            if (File.Exists(path) && new FileInfo(path).Length > 0) return path;

            var arguments = new List<string>
            {
                "-hide_banner", "-v", "error", "-y",
                "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=240:duration=6",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=6",
                "-c:v", "libx265", "-preset", "ultrafast",
                "-x265-params", $"keyint={KeyFrameInterval}:min-keyint={KeyFrameInterval}:scenecut=0:bframes=0",
                "-pix_fmt", "yuv420p", "-tag:v", "hev1",
                "-video_track_timescale", "15360", "-fps_mode", "cfr",
                "-c:a", "aac", "-b:a", "128k", "-ac", "2", "-shortest",
                path,
            };

            var startInfo = new ProcessStartInfo(ffmpeg.ExecutablePath)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardError = true,
            };
            foreach (var argument in arguments) startInfo.ArgumentList.Add(argument);

            using var process = Process.Start(startInfo);
            if (process is null) return null;
            var standardError = await process.StandardError.ReadToEndAsync();
            await process.WaitForExitAsync();
            if (process.ExitCode != 0 || !File.Exists(path)) return null;
            _ = standardError;
            return path;
        }
        catch (Exception)
        {
            // ffmpeg が無い・libx265 が無い環境では試験をスキップする（失敗にしない）。
            return null;
        }
    }
}
