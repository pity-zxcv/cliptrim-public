namespace ClipTrim.WinUI.Input;

/// <summary>アプリの操作。キー表（ui-spec §10）と、ボタン類の両方から同じ操作を呼ぶ。</summary>
public enum UiCommand
{
    None = 0,

    /// <summary>Space: 再生/停止。</summary>
    TogglePlay,

    /// <summary>←: 1フレーム戻る（一時停止する）。</summary>
    StepBackward,

    /// <summary>→: 1フレーム進む（一時停止する）。</summary>
    StepForward,

    /// <summary>Shift+←: 1秒戻る。</summary>
    SeekBackwardOneSecond,

    /// <summary>Shift+→: 1秒進む。</summary>
    SeekForwardOneSecond,

    /// <summary>↑: 前の安全境界へ。</summary>
    BoundaryPrevious,

    /// <summary>↓: 次の安全境界へ。</summary>
    BoundaryNext,

    /// <summary>Home: 動画の先頭へ。</summary>
    GoToStart,

    /// <summary>End: 動画の末尾へ。</summary>
    GoToEnd,

    /// <summary>I: 開始を設定（ui-spec §4.1）。</summary>
    SetIn,

    /// <summary>O: 終了を設定（ui-spec §4.1）。</summary>
    SetOut,

    /// <summary>Esc: I/O の対象を「新しいクリップ」に戻す。</summary>
    ClearTarget,

    /// <summary>[ : 対象クリップの最初のフレームへ。</summary>
    GoToTargetStart,

    /// <summary>] : 対象クリップの最後のフレームへ。</summary>
    GoToTargetEnd,

    /// <summary>Enter: 対象クリップを再生。</summary>
    PlayTargetClip,

    /// <summary>Shift+Enter: 境界確認再生（先頭2秒＋末尾2秒）。</summary>
    PlayBoundaryCheck,

    /// <summary>S: 対象クリップを現在位置で分割。</summary>
    Split,

    /// <summary>PageUp: 前のクリップを対象にする。</summary>
    TargetPreviousClip,

    /// <summary>PageDown: 次のクリップを対象にする。</summary>
    TargetNextClip,

    /// <summary>F2: 名前変更。</summary>
    Rename,

    /// <summary>Delete: 一覧から削除。</summary>
    DeleteClip,

    /// <summary>Z: 対象クリップに合わせる / 全体表示。</summary>
    ToggleZoomFit,

    /// <summary>Ctrl+Z: 元に戻す。</summary>
    Undo,

    /// <summary>Ctrl+Y: やり直す。</summary>
    Redo,

    /// <summary>Ctrl+O: 開く。</summary>
    Open,

    /// <summary>Ctrl+PageUp: 前の録画。</summary>
    PreviousRecording,

    /// <summary>Ctrl+PageDown: 次の録画。</summary>
    NextRecording,

    /// <summary>Ctrl+Enter: 保存。</summary>
    Export,

    /// <summary>? / F1: ショートカット一覧。</summary>
    ToggleHelp,

    /// <summary>
    /// N: 次の未確認クリップを対象にしてプレビュー再生を始める
    /// （docs/auto-cut-learning-plan.md §7.4。提案が未採用なら採用してから）。
    /// </summary>
    ReviewNextSuggestion,

    /// <summary>A: 対象の提案クリップを承認する（プレビュー再生を最後まで流した後だけ有効。§7.4・§6.2）。</summary>
    ApproveSuggestion,

    /// <summary>J: 再生中なら遅くする（1× なら一時停止）。止まっているときは 5 秒戻る（ui-spec §5）。</summary>
    ShuttleReverse,

    /// <summary>K: 一時停止して速度を 1× に戻す。</summary>
    ShuttlePause,

    /// <summary>L: 順方向に再生。再生中に押すたびに 1× → 2× → 4× → 8× と速くする。</summary>
    ShuttleForward,

    /// <summary>T: 末尾から N 秒を残すクリップを作る（OBS のリプレイバッファー録画向け。ui-spec §4.6）。</summary>
    KeepLastSeconds,

    /// <summary>入力欄の取り消し（Esc）。入力欄にフォーカスがあるときだけ使う。</summary>
    CancelTextInput,
}
