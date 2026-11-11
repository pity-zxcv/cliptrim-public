using System.Buffers.Binary;
using System.Text;
using ClipTrim.Media.Export;
using Xunit;

namespace ClipTrim.Media.Tests;

/// <summary>MP4 のサンプル表・codec config の読み取り（technical-spec §6・§8）。</summary>
public sealed class Mp4ContainerReaderTests
{
    [Fact]
    public async Task CodecConfigのhandler種別が伝わる()
    {
        var fixture = await MediaFixtures.GetAsync();
        if (fixture is null) return;

        var snapshot = Mp4CodecConfigReader.TryRead(fixture);

        Assert.NotNull(snapshot);
        var video = Assert.Single(snapshot!.Videos);
        var audio = Assert.Single(snapshot.Audios);
        Assert.Equal("vide", video.HandlerType);
        Assert.Equal("soun", audio.HandlerType);
        Assert.Equal(0, video.TrackOrdinal);
        Assert.Equal(0, audio.TrackOrdinal);
        // 実バイトを取り出せていること（取出せないと照合が空 vs 空で通ってしまう）。        Assert.True(video.Parsed, "hvcC を読み取れた");
        Assert.True(audio.Parsed, "esds から AudioSpecificConfig を読み取れた");
        Assert.True(video.ConfigSize > 0, "hvcC が読めた: " + video.ConfigSize + " bytes");
        Assert.True(audio.ConfigSize > 0, "AudioSpecificConfig が読めた: " + audio.ConfigSize + " bytes");
    }

    [Fact]
    public async Task SampleTableの壊れたサンプル数で巨大な配列を作らない()
    {
        var fixture = await MediaFixtures.GetAsync();
        if (fixture is null) return;

        var corrupted = Path.Combine(Path.GetTempPath(), "cliptrim-stsz-" + Guid.NewGuid().ToString("N") + ".mp4");
        File.Copy(fixture, corrupted, overwrite: true);
        try
        {
            Assert.True(PatchSampleCount(corrupted, 50_000_000), "stsz を探して書き換えられた");

            // 巨大な配列を作らず null を返す（ffprobe 経路へフォールバックする）。
            var table = Mp4SampleTableReader.TryRead(corrupted);
            Assert.Null(table);
        }
        finally
        {
            try
            {
                File.Delete(corrupted);
            }
            catch (IOException)
            {
            }
        }
    }

    [Fact]
    public async Task SampleTableの正常なファイルは読める()
    {
        var fixture = await MediaFixtures.GetAsync();
        if (fixture is null) return;

        var table = Mp4SampleTableReader.TryRead(fixture);

        Assert.NotNull(table);
        Assert.NotEmpty(table!.VideoTracks);
        Assert.NotEmpty(table.AudioTracks);
        Assert.True(table.VideoTracks[0].SampleCount > 0);
    }

    /// <summary>
    /// stsz ボックスの sampleCount を書き換える。stsz は [size][type][version+flags][sampleSize][sampleCount]。
    /// </summary>
    private static bool PatchSampleCount(string path, uint sampleCount)
    {
        var data = File.ReadAllBytes(path);
        var marker = Encoding.ASCII.GetBytes("stsz");
        for (var index = 0; index + 16 < data.Length; index++)
        {
            var matched = true;
            for (var offset = 0; offset < marker.Length; offset++)
            {
                if (data[index + offset] != marker[offset])
                {
                    matched = false;
                    break;
                }
            }

            if (!matched) continue;

            // sampleCount の位置 = "stsz" の位置 + 4（version/flags）+ 4（sampleSize）
            var countOffset = index + 8;
            BinaryPrimitives.WriteUInt32BigEndian(data.AsSpan(countOffset), sampleCount);
            File.WriteAllBytes(path, data);
            return true;
        }

        return false;
    }
}
