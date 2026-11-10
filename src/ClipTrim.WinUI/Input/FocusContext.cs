namespace ClipTrim.WinUI.Input;

/// <summary>
/// フォーカスの種類。標準動作を優先する部品をキー処理から除外するために使う（ui-spec §10）。
/// </summary>
public enum FocusContext
{
    /// <summary>動画・タイムライン・リストなど、アプリのショートカットを最優先する場所。</summary>
    AppSurface = 0,

    /// <summary>ボタン・チェックボックス・選択部品。Space/Enter/矢印は部品の標準動作に譲る。</summary>
    Button = 1,

    /// <summary>テキスト入力欄。Esc 以外のショートカットを奪わない。</summary>
    TextInput = 2,
}
