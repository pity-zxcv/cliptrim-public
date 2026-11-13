namespace ClipTrim.WinUI.Input;

/// <summary>
/// キー表（ui-spec §10）の実装。1キー1機能を保ち、表に無い組み合わせは扱わない。
/// </summary>
public static class ShortcutTable
{
    /// <summary>修飾キー付きの1打鍵を操作へ解決する。表に無ければ false。</summary>
    public static bool TryResolve(in KeyChord chord, out UiCommand command)
    {
        // Ctrl / Alt 系は明示した組み合わせだけを扱う。
        if (chord.Control && chord.Alt) { command = UiCommand.None; return false; }

        if (chord.Control)
        {
            if (chord.Shift) { command = UiCommand.None; return false; }
            command = chord.Key switch
            {
                UiKey.Z => UiCommand.Undo,
                UiKey.Y => UiCommand.Redo,
                UiKey.O => UiCommand.Open,
                UiKey.Enter => UiCommand.Export,
                UiKey.PageUp => UiCommand.PreviousRecording,
                UiKey.PageDown => UiCommand.NextRecording,
                _ => UiCommand.None,
            };
            return command != UiCommand.None;
        }

        if (chord.Alt)
        {
            // Alt+← / → は ↑ / ↓ と同じ（ui-spec §10）。
            command = (chord.Key, chord.Shift) switch
            {
                (UiKey.Left, false) => UiCommand.BoundaryPrevious,
                (UiKey.Right, false) => UiCommand.BoundaryNext,
                _ => UiCommand.None,
            };
            return command != UiCommand.None;
        }

        if (chord.Shift)
        {
            command = chord.Key switch
            {
                UiKey.Left => UiCommand.SeekBackwardOneSecond,
                UiKey.Right => UiCommand.SeekForwardOneSecond,
                UiKey.Enter => UiCommand.PlayBoundaryCheck,
                UiKey.Slash => UiCommand.ToggleHelp,
                _ => UiCommand.None,
            };
            return command != UiCommand.None;
        }

        command = chord.Key switch
        {
            UiKey.Space => UiCommand.TogglePlay,
            UiKey.Left => UiCommand.StepBackward,
            UiKey.Right => UiCommand.StepForward,
            UiKey.Up => UiCommand.BoundaryPrevious,
            UiKey.Down => UiCommand.BoundaryNext,
            UiKey.Home => UiCommand.GoToStart,
            UiKey.End => UiCommand.GoToEnd,
            UiKey.A => UiCommand.ApproveSuggestion,
            UiKey.I => UiCommand.SetIn,
            UiKey.J => UiCommand.ShuttleReverse,
            UiKey.K => UiCommand.ShuttlePause,
            UiKey.L => UiCommand.ShuttleForward,
            UiKey.T => UiCommand.KeepLastSeconds,
            UiKey.N => UiCommand.ReviewNextSuggestion,
            UiKey.O => UiCommand.SetOut,
            UiKey.Escape => UiCommand.ClearTarget,
            UiKey.BracketLeft => UiCommand.GoToTargetStart,
            UiKey.BracketRight => UiCommand.GoToTargetEnd,
            UiKey.Enter => UiCommand.PlayTargetClip,
            UiKey.S => UiCommand.Split,
            UiKey.PageUp => UiCommand.TargetPreviousClip,
            UiKey.PageDown => UiCommand.TargetNextClip,
            UiKey.F2 => UiCommand.Rename,
            UiKey.Delete => UiCommand.DeleteClip,
            UiKey.Z => UiCommand.ToggleZoomFit,
            UiKey.F1 => UiCommand.ToggleHelp,
            UiKey.Slash => UiCommand.ToggleHelp,
            _ => UiCommand.None,
        };
        return command != UiCommand.None;
    }

    /// <summary>
    /// フォーカス位置を考慮して操作を決める。ボタン類では Space/Enter と矢印を標準動作へ譲り、
    /// 入力欄では Esc（入力の取り消し）以外を奪わない。
    /// </summary>
    public static bool TryRoute(in KeyChord chord, FocusContext focus, out UiCommand command)
    {
        if (focus == FocusContext.TextInput)
        {
            command = chord.Key == UiKey.Escape && !chord.Control && !chord.Alt && !chord.Shift
                ? UiCommand.CancelTextInput
                : UiCommand.None;
            return command != UiCommand.None;
        }

        // 部品の標準動作を優先するキー。Ctrl/Alt 付きは標準動作に割り当てが無いものとして扱う。
        if (focus == FocusContext.Button && !chord.Control && !chord.Alt)
        {
            switch (chord.Key)
            {
                case UiKey.Space:
                case UiKey.Enter:
                case UiKey.Left:
                case UiKey.Right:
                case UiKey.Up:
                case UiKey.Down:
                case UiKey.Home:
                case UiKey.End:
                case UiKey.PageUp:
                case UiKey.PageDown:
                    command = UiCommand.None;
                    return false;
            }
        }

        return TryResolve(chord, out command);
    }
}
