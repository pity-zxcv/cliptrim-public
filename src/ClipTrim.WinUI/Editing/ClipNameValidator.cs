namespace ClipTrim.WinUI.Editing;

/// <summary>
/// クリップ名の入力検証（ui-spec §6）。Windows で使えない文字は入力中に示して確定させない。
/// ファイル名の組み立て（元の名前_名前.mp4）は Core の ClipNaming が正本。
/// </summary>
public static class ClipNameValidator
{
    /// <summary>Windows のファイル名に使えない文字。</summary>
    public static readonly char[] InvalidCharacters = { '\\', '/', ':', '*', '?', '"', '<', '>', '|' };

    /// <summary>予約名（拡張子を付けても使えない名前）。</summary>
    private static readonly string[] ReservedNames =
    {
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    };

    public const int MaxLength = 64;

    /// <summary>入力を正規化する。空なら名前なし（null）として扱う。</summary>
    public static bool TryNormalize(string? input, out string? normalized, out string? error)
    {
        normalized = null;
        error = null;
        var trimmed = (input ?? string.Empty).Trim();
        if (trimmed.Length == 0)
        {
            normalized = null;
            return true;
        }

        if (trimmed.IndexOfAny(InvalidCharacters) >= 0)
        {
            error = "名前に使えない文字が含まれています（\\ / : * ? \" < > |）";
            return false;
        }
        if (trimmed.Length > MaxLength)
        {
            error = "名前は" + MaxLength + "文字以内にしてください";
            return false;
        }
        if (trimmed.EndsWith('.') || trimmed.EndsWith(' '))
        {
            error = "名前の末尾にピリオドや空白は使えません";
            return false;
        }
        if (Array.Exists(ReservedNames, r => string.Equals(r, trimmed, StringComparison.OrdinalIgnoreCase)))
        {
            error = "この名前は Windows で使用できません";
            return false;
        }

        normalized = trimmed;
        return true;
    }

    /// <summary>入力中に「この文字は使えない」と示すための判定。</summary>
    public static bool IsInvalidCharacter(char value) => Array.IndexOf(InvalidCharacters, value) >= 0;
}
