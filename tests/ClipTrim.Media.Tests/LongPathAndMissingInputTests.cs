using System.Text;
using ClipTrim.Media;
using ClipTrim.Media.Index;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;
using Xunit;

namespace ClipTrim.Media.Tests;

/// <summary>
/// MAX_PATH 超えの日本語パス（全角・空白・絵文字）と入力喪失の試験（docs/implementation-notes §0s）。
/// 合成素材の一時コピーのみを使い、実素材には触れない。
/// </summary>
public sealed class LongPathAndMissingInputTests : IDisposable
{
    private readonly string _root;

    public LongPathAndMissingInputTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.LongPathTests", Guid.NewGuid().ToString("N"));
    }

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(_root)) Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    /// <summary>全角・空白・絵文字を含む 260 文字超のディレクトリを作る。</summary>
    private string CreateDeepDirectory()
    {
        var directory = Path.Combine(_root, "深いフォルダー");
        var builder = new StringBuilder(directory);
        var segments = new List<string>();
        var index = 0;
        while (builder.Length < 300)
        {
            // 🎞️ の UTF-8 末尾バイトは CP932 の先行バイト範囲に入り、コードページ読みだと
            // 直後の区切りバックスラッシュを飲み込んで JSON を壊す（§0s の不具合）。
            var segment = (index % 4) switch
            {
                0 => $"フォルダー０１ 空白 🎬{index}",
                1 => $"長い名前の録画置き場{index}",
                2 => $"出力先 clips 🎞️{index}",
                _ => $"全角１２３ 半角abc{index}",
            };
            segments.Add(segment);
            builder.Append(Path.DirectorySeparatorChar).Append(segment);
            index++;
        }

        var deep = Path.Combine(new[] { directory }.Concat(segments).ToArray());
        Directory.CreateDirectory(deep);
        Assert.True(deep.Length > 260, $"深いパスが作れていない: {deep.Length}");
        return deep;
    }

    [Fact]
    public async Task 長い日本語パスでも実体識別とprobeと索引が取れる()
    {
        var fixture = await MediaFixtures.GetAsync();
        if (fixture is null) return; // ffmpeg / libx265 が無い環境では飛ばす

        var deep = CreateDeepDirectory();
        var source = Path.Combine(deep, "録画 ２０２６年１１月 🎬.mp4");
        File.Copy(fixture, source);
        Assert.True(source.Length > 260);

        // 削除前の同一性確認と同じ実体識別（Win32 CreateFileW 経路）。
        var identity = Win32FileIdentityReader.Read(source);
        Assert.True(identity.Size > 0);
        Assert.False(string.IsNullOrEmpty(identity.FileId));

        // probe。
        var locator = MediaToolLocator.CreateDefault();
        var probe = new FfprobeProbe(locator);
        var outcome = await probe.ProbeDocumentAsync(source);
        Assert.True(outcome.Result.Video?.DurationTicks > 0);

        // パケット索引（probe と同じ全角・空白・絵文字の長いパスをそのまま通す）。
        var indexer = new FfprobePacketIndexer(locator, probe);
        var build = await indexer.BuildDetailedAsync(source);
        Assert.True(build.Eligibility.IsSupported, string.Join(" / ", build.Eligibility.Issues.Select(issue => issue.Message)));
        Assert.True(build.Index.Video.Packets.Count > 0);
    }

    [Fact]
    public async Task 入力が消えたパスはprobeと索引で入力エラーになる()
    {
        // 切断相当: 参照先のファイルが存在しない（外付けドライブが抜けた状態と同じ入口）。
        var locator = MediaToolLocator.CreateDefault();
        var missing = Path.Combine(_root, "外付け", "存在しない録画.mp4");

        var probe = new FfprobeProbe(locator);
        await Assert.ThrowsAsync<MediaInputException>(() => probe.ProbeAsync(missing));

        var indexer = new FfprobePacketIndexer(locator, probe);
        await Assert.ThrowsAsync<MediaInputException>(() => indexer.BuildDetailedAsync(missing));
    }

    [Fact]
    public void 消えた入力の実体識別は例外ではなくnullを返す()
    {
        var missing = Path.Combine(_root, "外付け", "存在しない録画.mp4");
        Assert.Null(Win32FileIdentityReader.TryRead(missing));
    }

    [Fact]
    public void 消えた入力の実体識別は読み取り系で入力エラーになる()
    {
        // 削除前の同一性確認（Read）は例外で呼び出し側へ返し、「同一」と誤認しない。
        var missing = Path.Combine(_root, "外付け", "存在しない録画.mp4");
        Assert.Throws<MediaInputException>(() => Win32FileIdentityReader.Read(missing));
    }
}
