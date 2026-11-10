using ClipTrim.Core.Naming;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>ui-spec §6 の保存名規則（元_名前.mp4、禁止文字、予約名、長さ、衝突時の連番）。</summary>
public sealed class ClipNamingTests
{
    [Fact]
    public void 名前なしは元の名前にclipNNを付ける()
    {
        Assert.Equal(
            "Replay 2026-11-07 15-13-25_clip01.mp4",
            ClipNaming.BuildFileName("Replay 2026-11-07 15-13-25.mp4", 1, null));
        Assert.Equal(
            "Replay 2026-11-07 15-13-25_clip02.mp4",
            ClipNaming.BuildFileName("Replay 2026-11-07 15-13-25.mp4", 2, null));
        Assert.Equal("a_clip100.mp4", ClipNaming.BuildFileName("a.mp4", 100, null));
    }

    [Fact]
    public void 名前付きは元の名前に名前を付ける()
    {
        Assert.Equal("rec_シーンA.mp4", ClipNaming.BuildFileName("rec.mp4", 3, "シーンA"));
    }

    [Fact]
    public void 拡張子が無くても動く()
    {
        Assert.Equal("rec_clip01.mp4", ClipNaming.BuildFileName("rec", 1, null));
    }

    [Fact]
    public void 名前が禁止文字だけならclipNNへ落とす()
    {
        Assert.Equal("rec_clip01.mp4", ClipNaming.BuildFileName("rec.mp4", 1, "..."));
    }

    [Theory]
    [InlineData("a/b", "a_b")]
    [InlineData("a:b", "a_b")]
    [InlineData("a?b", "a_b")]
    [InlineData("a*b", "a_b")]
    [InlineData("a<b>c", "a_b_c")]
    [InlineData("a|b", "a_b")]
    [InlineData("a\"b", "a_b")]
    [InlineData("a\\b", "a_b")]
    public void 禁止文字はアンダースコアに置き換える(string input, string expected)
    {
        Assert.Equal(expected, ClipNaming.SanitizeClipName(input));
    }

    [Fact]
    public void 制御文字と末尾のドット空白を落とす()
    {
        Assert.Equal("a_b", ClipNaming.SanitizeClipName("a\u0001b"));
        Assert.Equal("x", ClipNaming.SanitizeClipName("  x.  "));
        Assert.Equal("x", ClipNaming.SanitizeClipName("x..."));
        Assert.Equal(string.Empty, ClipNaming.SanitizeClipName("   "));
        Assert.Equal(string.Empty, ClipNaming.SanitizeClipName(".."));
    }

    [Fact]
    public void 予約名は先頭にアンダースコアを付ける()
    {
        Assert.Equal("_CON", ClipNaming.SanitizeClipName("CON"));
        Assert.Equal("_con", ClipNaming.SanitizeClipName("con"));
        Assert.Equal("_COM1", ClipNaming.SanitizeClipName("COM1"));
    }

    [Fact]
    public void 長すぎる名前は切り詰める()
    {
        var sanitized = ClipNaming.SanitizeClipName(new string('あ', 200));

        Assert.Equal(ClipNaming.MaxClipNameLength, sanitized.Length);
    }

    [Fact]
    public void ファイル名の長さ上限を超える場合は元の名前側を切り詰める()
    {
        var name = ClipNaming.BuildFileName(new string('a', 250) + ".mp4", 1, null);

        Assert.Equal(ClipNaming.MaxFileNameLength, name.Length);
        Assert.EndsWith("_clip01.mp4", name);
    }

    [Fact]
    public void 妥当な名前を受け入れる()
    {
        Assert.True(ClipNaming.IsValidClipName("シーン A", out var reason));
        Assert.Null(reason);
        Assert.True(ClipNaming.IsValidClipName("abc_123", out _));
    }

    [Theory]
    [InlineData("")]
    [InlineData("   ")]
    [InlineData("a/b")]
    [InlineData("a:b")]
    [InlineData("a\\b")]
    [InlineData("a|b")]
    [InlineData("a?b")]
    [InlineData("a*b")]
    [InlineData("a<b")]
    [InlineData("a>b")]
    [InlineData("abc.")]
    [InlineData("abc ")]
    [InlineData("CON")]
    [InlineData("con")]
    [InlineData("COM1")]
    [InlineData("LPT9")]
    [InlineData("CON.txt")]
    [InlineData("aux")]
    public void 使えない名前を理由付きで拒否する(string name)
    {
        Assert.False(ClipNaming.IsValidClipName(name, out var reason));
        Assert.False(string.IsNullOrEmpty(reason));
    }

    [Fact]
    public void 制御文字を含む名前を拒否する()
    {
        Assert.False(ClipNaming.IsValidClipName("a\u0007b", out var reason));
        Assert.Contains("U+0007", reason);
    }

    [Fact]
    public void 長すぎる名前を拒否する()
    {
        Assert.False(ClipNaming.IsValidClipName(new string('あ', ClipNaming.MaxClipNameLength + 1), out var reason));
        Assert.Contains("長すぎます", reason);
    }

    [Fact]
    public void 衝突しない名前はそのまま返す()
    {
        Assert.Equal("a_clip01.mp4", ClipNaming.MakeUnique("a_clip01.mp4", new[] { "a_clip02.mp4", "b.mp4" }));
    }

    [Fact]
    public void 衝突時は2から連番を付ける()
    {
        var existing = new List<string> { "a_clip01.mp4" };
        Assert.Equal("a_clip01_2.mp4", ClipNaming.MakeUnique("a_clip01.mp4", existing));

        existing.Add("a_clip01_2.mp4");
        Assert.Equal("a_clip01_3.mp4", ClipNaming.MakeUnique("a_clip01.mp4", existing));
    }

    [Fact]
    public void 大文字小文字を区別せず衝突とみなす()
    {
        Assert.Equal("A_clip01_2.mp4", ClipNaming.MakeUnique("A_clip01.mp4", new[] { "a_CLIP01.MP4" }));
    }

    [Fact]
    public void ReadExistingNamesは存在しないフォルダーで空になる()
    {
        var missing = Path.Combine(Path.GetTempPath(), "ClipTrimTests", Guid.NewGuid().ToString("N"));

        Assert.Empty(ClipNaming.ReadExistingNames(missing));
    }

    [Fact]
    public void ReadExistingNamesは既存ファイル名を返す()
    {
        var directory = Path.Combine(Path.GetTempPath(), "ClipTrimTests", Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        try
        {
            File.WriteAllText(Path.Combine(directory, "a_clip01.mp4"), "x");
            File.WriteAllText(Path.Combine(directory, "日本語.mp4"), "x");

            var names = ClipNaming.ReadExistingNames(directory);

            Assert.Equal(2, names.Count);
            Assert.Contains("a_clip01.mp4", names);
            Assert.Contains("日本語.mp4", names);
        }
        finally
        {
            Directory.Delete(directory, true);
        }
    }
}
