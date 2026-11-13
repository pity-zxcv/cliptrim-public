namespace ClipTrim.WinUI.Input;

/// <summary>
/// UI が扱うキー。WinUI の <c>Windows.System.VirtualKey</c> を直接使わないのは、
/// ショートカット判定を UI スレッド外で検証できるようにするため。
/// 「キー文字」ではなく仮想キーで判定する（ui-spec §10。日本語 IME オンでも単キーを効かせる）。
/// </summary>
public enum UiKey
{
    Unknown = 0,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Escape,
    Delete,
    F1,
    F2,
    A,
    I,
    J,
    K,
    L,
    N,
    O,
    S,
    T,
    Y,
    Z,
    BracketLeft,
    BracketRight,
    Slash,
}

/// <summary>修飾キー付きの1打鍵。修飾キーは今回の表で使うものだけを持つ。</summary>
public readonly record struct KeyChord(UiKey Key, bool Control = false, bool Shift = false, bool Alt = false)
{
    public override string ToString()
    {
        var parts = new List<string>(4);
        if (Control) parts.Add("Ctrl");
        if (Shift) parts.Add("Shift");
        if (Alt) parts.Add("Alt");
        parts.Add(Key.ToString());
        return string.Join("+", parts);
    }
}
