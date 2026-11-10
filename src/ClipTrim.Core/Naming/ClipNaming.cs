namespace ClipTrim.Core.Naming;

/// <summary>
/// 保存名の規則（ui-spec §6）。<c>元の名前_clip01.mp4</c>、名前付きは <c>元の名前_名前.mp4</c>。
/// 既存名は上書きせず一意な連番を付ける。
/// </summary>
public static class ClipNaming
{
    public const string DefaultExtension = ".mp4";

    public static string SanitizeClipName(string name)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipNaming.SanitizeClipName");
    }

    public static bool IsValidClipName(string name, out string? reason)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipNaming.IsValidClipName");
    }

    public static string BuildFileName(string sourceFileName, int ordinal, string? clipName)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipNaming.BuildFileName");
    }

    /// <summary>既存の名前集合と衝突しない名前を返す。衝突時は _2, _3 ... を付ける。</summary>
    public static string MakeUnique(string candidateFileName, IReadOnlyCollection<string> existingFileNames)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipNaming.MakeUnique");
    }

    /// <summary>保存先フォルダー内の既存ファイル名を取得する（存在しなければ空）。</summary>
    public static IReadOnlyCollection<string> ReadExistingNames(string directory)
    {
        throw new NotImplementedException("ClipTrim.Core: ClipNaming.ReadExistingNames");
    }
}
