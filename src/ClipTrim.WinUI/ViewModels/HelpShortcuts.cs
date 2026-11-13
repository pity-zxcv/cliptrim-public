namespace ClipTrim.WinUI.ViewModels;

/// <summary>ヘルプ1行（左にキーキャップ、右に説明）。</summary>
/// <param name="Key">キー表記（I / O、← → など）。</param>
/// <param name="Description">操作の説明。</param>
/// <param name="KeyWidth">キーキャップの幅（キーの種類で揃える。4 の倍数）。</param>
public sealed record HelpShortcut(string Key, string Description, double KeyWidth);

/// <summary>
/// ショートカット一覧（ui-spec §10 のキー表に対応）。表示形式だけを整えたもので、機能は減らしていない。
/// 幅は 44（単キー）/ 88（修飾キー・長い表記）/ 120（Ctrl+PageUp/Down）の 3 段階に揃える。
/// </summary>
public static class HelpShortcutTable
{
    private const double Narrow = 44;
    private const double Wide = 88;
    private const double Widest = 120;

    public static IReadOnlyList<HelpShortcut> All { get; } = new[]
    {
        new HelpShortcut("Space", "再生 / 停止", Wide),
        new HelpShortcut("← →", "1 フレーム戻る / 進む", Narrow),
        new HelpShortcut("Shift+← →", "1 秒戻る / 進む", Wide),
        new HelpShortcut("↑ ↓", "前 / 次の安全境界へ移動", Narrow),
        new HelpShortcut("Home End", "動画の先頭 / 末尾", Wide),
        new HelpShortcut("J K L", "遅く・戻る / 一時停止（1×へ）/ 再生・速く（最大 8×）", Narrow),
        new HelpShortcut("I O", "開始 / 終了を設定", Narrow),
        new HelpShortcut("T", "末尾から N 秒を残すクリップを作る", Narrow),
        new HelpShortcut("Esc", "I/O の対象を「新しいクリップ」へ", Narrow),
        new HelpShortcut("[ ]", "対象クリップの最初 / 最後のフレームへ", Narrow),
        new HelpShortcut("Enter", "対象クリップを再生", Narrow),
        new HelpShortcut("Shift+Enter", "境界確認再生", Wide),
        new HelpShortcut("S", "現在位置で分割", Narrow),
        new HelpShortcut("N", "次の未確認の提案をプレビュー再生", Narrow),
        new HelpShortcut("A", "提案を承認（プレビュー完了後）", Narrow),
        new HelpShortcut("PageUp Down", "前 / 次のクリップを対象に", Wide),
        new HelpShortcut("F2 Delete", "名前変更 / 一覧から削除", Wide),
        new HelpShortcut("Z", "対象クリップに合わせる / 全体表示", Narrow),
        new HelpShortcut("Ctrl+Z Y", "元に戻す / やり直す", Wide),
        new HelpShortcut("Ctrl+O", "開く", Wide),
        new HelpShortcut("Ctrl+PageUp Down", "前 / 次の録画", Widest),
        new HelpShortcut("Ctrl+Enter", "保存", Wide),
        new HelpShortcut("? F1", "この一覧", Narrow),
        new HelpShortcut("マウス", "タイムラインの空き部分をドラッグして作成", Widest),
        new HelpShortcut("マウス", "クリップ両端をドラッグして開始・終了を調整", Widest),
        new HelpShortcut("マウス", "クリップ中央をドラッグして移動 / 右クリックでメニュー", Widest),
    };
}
