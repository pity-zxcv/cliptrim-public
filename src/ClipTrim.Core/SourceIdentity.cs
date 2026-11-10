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
    /// <summary>全ファイル SHA-256 を計算済みか。開いた直後は未計算（空）であり得る。</summary>
    public bool HasContentFingerprint => !string.IsNullOrEmpty(Sha256);

    /// <summary>
    /// 内容同一性の判定。指紋が未計算（空）の場合は「同一」と判定しない。
    /// 全読みは保存前・削除前だけ行い、開くたびには計算しない（technical-spec §8）。
    /// </summary>
    public bool SameContentAs(SourceIdentity? other) =>
        other is not null
        && HasContentFingerprint
        && other.HasContentFingerprint
        && Size == other.Size
        && string.Equals(Sha256, other.Sha256, StringComparison.OrdinalIgnoreCase);

    /// <summary>指紋を後から確定したコピーを返す。</summary>
    public SourceIdentity WithFingerprint(string sha256) => this with { Sha256 = sha256 };

    public bool SameFileAs(SourceIdentity? other) =>
        other is not null
        && string.Equals(VolumeSerial, other.VolumeSerial, StringComparison.OrdinalIgnoreCase)
        && string.Equals(FileId, other.FileId, StringComparison.OrdinalIgnoreCase);
}