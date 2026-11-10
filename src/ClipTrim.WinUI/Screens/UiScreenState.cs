namespace ClipTrim.WinUI.Screens;

/// <summary>
/// 画面状態（ui-spec §8）。v1 の CheckingBeforeDelete は独立状態にせず、Saved/ConfirmDelete に付随する裏処理として扱う。
/// </summary>
public enum UiScreenState
{
    /// <summary>空。開く・ドロップだけ。</summary>
    Empty = 0,

    /// <summary>読み込み中。準備済み部分の再生・I/O はできる。</summary>
    Loading = 1,

    /// <summary>編集中。再生・範囲編集・録画の切り替えができる。</summary>
    Editing = 2,

    /// <summary>保存中。再生と試聴はできるが、新規保存・削除はできない。</summary>
    Exporting = 3,

    /// <summary>一部成功。未完了分の再試行・編集に戻る。</summary>
    PartialSuccess = 4,

    /// <summary>保存済み。削除前検証が裏で進む。</summary>
    Saved = 5,

    /// <summary>元動画の削除確認。初期フォーカスは「戻る」。</summary>
    ConfirmDelete = 6,

    /// <summary>元動画を削除済み。次の録画へ移る。</summary>
    SourceRemoved = 7,
}
