namespace ClipTrim.WinUI.ViewModels;

/// <summary>ClipItemViewModel から入力検証を呼ぶための薄い橋渡し。</summary>
internal static class ClipNameValidatorBridge
{
    public static bool TryNormalize(string? name, out string? normalized, out string? error) =>
        Editing.ClipNameValidator.TryNormalize(name, out normalized, out error);
}
