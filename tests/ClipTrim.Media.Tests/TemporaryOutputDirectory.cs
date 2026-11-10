namespace ClipTrim.Media.Tests;

/// <summary>試験用の一時ディレクトリー。破棄時に中身ごと削除する。</summary>
internal sealed class TemporaryOutputDirectory : IDisposable
{
    public TemporaryOutputDirectory(string? name = null)
    {
        var directoryName = "cliptrim-media-test-" + (name ?? Guid.NewGuid().ToString("N"));
        Root = Path.Combine(Path.GetTempPath(), directoryName);
        Directory.CreateDirectory(Root);
    }

    public string Root { get; }

    public string Combine(params string[] parts) => Path.Combine(new[] { Root }.Concat(parts).ToArray());

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(Root)) Directory.Delete(Root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }
}
