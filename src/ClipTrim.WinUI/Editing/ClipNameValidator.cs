using ClipTrim.Core.Naming;

namespace ClipTrim.WinUI.Editing;

/// <summary>
/// クリップ名の入力検証（ui-spec §6）。判定の正本は Core の <see cref="ClipNaming"/>。
/// ここでは「空欄は名前なしとして許可する」という画面側の扱いだけを足す。
/// </summary>
public static class ClipNameValidator
{
    public const int MaxLength = ClipNaming.MaxClipNameLength;

    /// <summary>入力を正規化する。空なら名前なし（null）として扱う。</summary>
    public static bool TryNormalize(string? input, out string? normalized, out string? error)
    {
        normalized = null;
        error = null;

        var trimmed = (input ?? string.Empty).Trim();
        if (trimmed.Length == 0) return true;

        if (!ClipNaming.IsValidClipName(trimmed, out var reason))
        {
            error = reason;
            return false;
        }

        normalized = trimmed;
        return true;
    }
}
