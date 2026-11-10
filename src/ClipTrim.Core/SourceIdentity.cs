namespace ClipTrim.Core;

/// <summary>
/// 元ファイルの識別情報。パス・サイズ・更新時刻だけで同一内容と判定しない（design §8）。
/// </summary>
public sealed record SourceIdentity(
    string CanonicalPath,
    string VolumeSerial,
    string FileId,
    long Size,
    DateTimeOffset LastWriteTime,
    DateTimeOffset CapturedAt,
    string Sha256)
{
    /// <summary>内容同一性の判定に使う指紋。全ファイル SHA-256 は改変検出用。</summary>
    public bool SameContentAs(SourceIdentity? other) =>
        other is not null
        && Size == other.Size
        && string.Equals(Sha256, other.Sha256, StringComparison.OrdinalIgnoreCase);

    public bool SameFileAs(SourceIdentity? other) =>
        other is not null
        && string.Equals(VolumeSerial, other.VolumeSerial, StringComparison.OrdinalIgnoreCase)
        && string.Equals(FileId, other.FileId, StringComparison.OrdinalIgnoreCase);
}
