using Microsoft.UI.Xaml.Controls;

namespace ClipTrim.WinUI.Views;

/// <summary>
/// 提案クリップの確認モード（docs/auto-cut-learning-plan.md §7.2）。
/// 状態はすべて <see cref="ViewModels.MainViewModel"/> が持つので、この行は表示だけを行う。
/// </summary>
public sealed partial class SuggestionReviewPanel : UserControl
{
    public SuggestionReviewPanel()
    {
        InitializeComponent();
    }
}
