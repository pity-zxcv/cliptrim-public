using System.ComponentModel;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.WinUI.ViewModels;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;

namespace ClipTrim.WinUI.Views;

/// <summary>
/// 学習の状態（docs/auto-cut-learning-plan.md §7.3）。レベル・次のレベルまでの条件・直近 10 本の実績・
/// 上限レベルの選択・モデルの巻き戻し・学習データの消去を出す。設定ウィザードや初回ダイアログは作らない。
/// </summary>
/// <remarks>
/// 数値と文は <see cref="ILearningPanelProvider"/>（Core の <see cref="LearningPanelView"/>）から受け取る。
/// しきい値は設定で変わり、判定は <c>AutomationPolicy</c> が持つので、**画面で条件文を組み立てない**。
/// 口が来ていない環境（Fake など）では ViewModel の <see cref="MainViewModel.LearningStatus"/> だけを使う。
/// </remarks>
public sealed partial class LearningPanel : UserControl
{
    private MainViewModel? _viewModel;
    private ILearningPanelProvider? _provider;
    private ILearningStatusProvider? _status;
    private IAutomationLevelStore? _levels;
    private bool _suppressCapEvent;

    /// <summary>学習パネルの材料（任意）。Desktop は <c>UiServices.LearningPanel</c> を渡す。</summary>
    public static readonly DependencyProperty ProviderProperty = DependencyProperty.Register(
        nameof(Provider),
        typeof(ILearningPanelProvider),
        typeof(LearningPanel),
        new PropertyMetadata(null, OnProviderChanged));

    /// <summary>上限レベルと CV のしきい値（任意）。<c>UiServices.AutomationLevels</c> を渡す。</summary>
    public static readonly DependencyProperty LevelsProperty = DependencyProperty.Register(
        nameof(Levels),
        typeof(IAutomationLevelStore),
        typeof(LearningPanel),
        new PropertyMetadata(null, OnLevelsChanged));

    /// <summary>モデルの巻き戻し・学習データの消去に使う口（任意）。<c>UiServices.LearningStatus</c> を渡す。</summary>
    public static readonly DependencyProperty StatusProperty = DependencyProperty.Register(
        nameof(Status),
        typeof(ILearningStatusProvider),
        typeof(LearningPanel),
        new PropertyMetadata(null, OnStatusChanged));

    /// <summary>いま開いている録画の SHA-256（任意）。除外・復帰の対象を特定するのに使う。</summary>
    public static readonly DependencyProperty SourceShaProperty = DependencyProperty.Register(
        nameof(SourceSha),
        typeof(string),
        typeof(LearningPanel),
        new PropertyMetadata(null, OnSourceShaChanged));

    public LearningPanel()
    {
        InitializeComponent();
        DataContextChanged += (_, _) => HookViewModel();
        Loaded += (_, _) =>
        {
            HookViewModel();
            Refresh();
        };
        Unloaded += (_, _) => UnhookViewModel();
        FillCapItems();
    }

    public ILearningPanelProvider? Provider
    {
        get => (ILearningPanelProvider?)GetValue(ProviderProperty);
        set => SetValue(ProviderProperty, value);
    }

    public IAutomationLevelStore? Levels
    {
        get => (IAutomationLevelStore?)GetValue(LevelsProperty);
        set => SetValue(LevelsProperty, value);
    }

    public ILearningStatusProvider? Status
    {
        get => (ILearningStatusProvider?)GetValue(StatusProperty);
        set => SetValue(StatusProperty, value);
    }

    public string? SourceSha
    {
        get => (string?)GetValue(SourceShaProperty);
        set => SetValue(SourceShaProperty, value);
    }

    private static void OnProviderChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is not LearningPanel panel) return;
        if (panel._provider is not null) panel._provider.Changed -= panel.OnProviderChangedEvent;
        panel._provider = (ILearningPanelProvider?)e.NewValue;
        if (panel._provider is not null) panel._provider.Changed += panel.OnProviderChangedEvent;
        panel.Refresh();
    }

    private static void OnLevelsChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is not LearningPanel panel) return;
        panel._levels = (IAutomationLevelStore?)e.NewValue;
        panel.Refresh();
    }

    private static void OnStatusChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is not LearningPanel panel) return;
        panel._status = (ILearningStatusProvider?)e.NewValue;
        panel.Refresh();
    }

    private static void OnSourceShaChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is not LearningPanel panel) return;
        panel.Refresh();
    }

    private void HookViewModel()
    {
        var vm = DataContext as MainViewModel;
        if (ReferenceEquals(vm, _viewModel))
        {
            if (vm is not null) Refresh();
            return;
        }

        if (_viewModel is not null) _viewModel.PropertyChanged -= OnViewModelPropertyChanged;
        _viewModel = vm;
        if (_viewModel is not null) _viewModel.PropertyChanged += OnViewModelPropertyChanged;
        Refresh();
    }

    private void UnhookViewModel()
    {
        if (_viewModel is null) return;
        _viewModel.PropertyChanged -= OnViewModelPropertyChanged;
        _viewModel = null;
    }

    private void OnViewModelPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(MainViewModel.HasLearningStatus)
            or nameof(MainViewModel.LearningLevel)
            or nameof(MainViewModel.LearningStatus)
            or nameof(MainViewModel.SuggestionStatusText))
        {
            Refresh();
        }
    }

    private void OnProviderChangedEvent(object? sender, LearningPanelView view)
    {
        if (DispatcherQueue is { HasThreadAccess: false } queue)
        {
            queue.TryEnqueue(() => Apply(view));
            return;
        }
        Apply(view);
    }

    /// <summary>いまの材料で表示を組み立てる。表示条件（データがあるか）もここで決める。</summary>
    private void Refresh()
    {
        if (_provider is { } provider)
        {
            Apply(provider.Current);
            return;
        }

        ApplyFromStatus();
    }

    private void Apply(LearningPanelView view)
    {
        HeadlineText.Text = view.Headline;
        LevelText.Text = "自動化: " + view.LevelLabel + "（レベル " + (int)view.Level + "）"
            + (view.LimitedByCap ? "・上限で停止中" : string.Empty)
            + (view.Demoted ? "・実績により 1 段下がりました" : string.Empty);
        RequirementText.Text = view.NextRequirement ?? string.Empty;
        ExamplesText.Text = view.NextLevel is { } next
            ? "学習 " + view.ExampleCount + " 本 / 次のレベルまで あと "
                + Math.Max(0, view.RequiredExampleCount - view.ExampleCount) + " 本"
            : "学習 " + view.ExampleCount + " 本";
        RecentText.Text = view.RecentSentence;
        ModelText.Text = string.IsNullOrEmpty(view.ModelId)
            ? "モデルはまだありません（記録を収集中）"
            : "モデル " + view.ModelId;
        NoticeText.Text = view.Notice ?? string.Empty;
        NoticeText.Visibility = string.IsNullOrEmpty(view.Notice) ? Visibility.Collapsed : Visibility.Visible;

        var hasData = true;
        ApplyCapAndActions(hasData);
    }

    /// <summary>口が無い環境の最小表示（ViewModel の LearningStatus だけ）。</summary>
    private void ApplyFromStatus()
    {
        if (_viewModel is not { } vm || vm.LearningStatus is not { } status)
        {
            Root.Visibility = Visibility.Collapsed;
            return;
        }

        HeadlineText.Text = status.Summary;
        LevelText.Text = "自動化: " + LevelName(status.Level) + "（レベル " + (int)status.Level + "）";
        RequirementText.Text = string.Empty;
        ExamplesText.Text = "学習 " + status.ExampleCount + " 本 / 次のレベルまで あと "
            + Math.Max(0, status.RequiredExampleCount - status.ExampleCount) + " 本";
        RecentText.Text = string.Empty;
        ModelText.Text = string.IsNullOrEmpty(status.ModelId)
            ? "モデルはまだありません（記録を収集中）"
            : "モデル " + status.ModelId;
        NoticeText.Text = string.Empty;
        NoticeText.Visibility = Visibility.Collapsed;

        ApplyCapAndActions(hasData: true);
    }

    private void ApplyCapAndActions(bool hasData)
    {
        Root.Visibility = hasData ? Visibility.Visible : Visibility.Collapsed;

        var canLevels = _levels is not null;
        CapRow.Visibility = canLevels ? Visibility.Visible : Visibility.Collapsed;
        ActionRow.Visibility = _provider is not null || _status is not null ? Visibility.Visible : Visibility.Collapsed;
        ExcludeRow.Visibility = _provider is not null && !string.IsNullOrEmpty(SourceSha)
            ? Visibility.Visible
            : Visibility.Collapsed;

        if (!canLevels || _levels is not { } levels)
        {
            CapBox.SelectedIndex = -1;
            return;
        }

        var index = (int)levels.Cap;
        _suppressCapEvent = true;
        try
        {
            if (index >= 0 && index < CapBox.Items.Count) CapBox.SelectedIndex = index;
        }
        finally
        {
            _suppressCapEvent = false;
        }
    }

    private void FillCapItems()
    {
        // 上限の選択（§5.7）。収集は選ばない（提案未満は提案を出さないと同じ意味なので選べるようにする）。
        CapBox.Items.Add("収集中");
        CapBox.Items.Add("提案");
        CapBox.Items.Add("下書き");
        CapBox.Items.Add("連続確認");
    }

    private void OnCapSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressCapEvent) return;
        if (_levels is not { } levels) return;
        if (CapBox.SelectedIndex < 0) return;

        var cap = (AutomationLevel)CapBox.SelectedIndex;
        if (cap == levels.Cap) return;

        levels.SetCap(cap);
        _ = levels.SaveAsync();
        // 設定の保存口には変更通知が無いので、購読者へ明示的に知らせる（ほかの画面も上限を反映する）。
        _provider?.NotifyChanged();
        Refresh();
    }

    private void OnRollbackClicked(object sender, RoutedEventArgs e)
    {
        if (_provider is { } provider)
        {
            _ = RunAsync(() => provider.RollbackModelAsync(), "1 つ前のモデルへ戻しました");
            return;
        }

        if (_status is { } status) _ = RunAsync(() => status.RollbackModelAsync(), "1 つ前のモデルへ戻しました");
    }

    private void OnExcludeClicked(object sender, RoutedEventArgs e)
    {
        if (_provider is not { } provider) return;
        if (string.IsNullOrEmpty(SourceSha)) return;
        _ = RunAsync(() => provider.ExcludeFromTrainingAsync(SourceSha!), "この録画を学習に使わなくしました", "この録画はもともと学習の対象外です");
    }

    private void OnIncludeClicked(object sender, RoutedEventArgs e)
    {
        if (_provider is not { } provider) return;
        if (string.IsNullOrEmpty(SourceSha)) return;
        _ = RunAsync(() => provider.IncludeInTrainingAsync(SourceSha!), "この録画を学習に戻しました", "この録画に学習例が無いため、戻すものはありません");
    }

    /// <summary>操作の結果を 1 行出してから表示を読み直す（I5: 失敗しても編集は止めない）。</summary>
    private async Task RunAsync(Func<Task<bool>> action, string doneText, string noopText)
    {
        var changed = false;
        try
        {
            changed = await action();
        }
        catch (Exception)
        {
            // 学習の失敗は編集・保存を止めない（fail-open）。
        }

        ActionText.Text = changed ? doneText : noopText;
        if (changed) _provider?.NotifyChanged();
        Refresh();
    }

    private async Task RunAsync(Func<Task> action, string doneText)
    {
        try
        {
            await action();
            ActionText.Text = doneText;
        }
        catch (Exception)
        {
            ActionText.Text = "学習の状態を変えられませんでした";
        }

        _provider?.NotifyChanged();
        Refresh();
    }

    private void OnForgetClicked(object sender, RoutedEventArgs e)
    {
        if (sender is not FrameworkElement anchor) return;

        if (_provider is not null)
        {
            ShowForgetConfirm(anchor, provider: _provider);
            return;
        }

        if (_status is not { } status) return;
        ShowForgetConfirm(anchor, status: status);
    }

    /// <summary>消去の確認（2 段）。1 回目の押下では消さない（I3: 人の明示操作）。</summary>
    private void ShowForgetConfirm(
        FrameworkElement anchor,
        ILearningPanelProvider? provider = null,
        ILearningStatusProvider? status = null)
    {
        var body = new StackPanel { Spacing = 8 };
        body.Children.Add(new TextBlock
        {
            Text = "学習データとモデルをすべて消します。元動画・保存したクリップ・編集状態には触れません。",
            TextWrapping = TextWrapping.Wrap,
            FontSize = 13,
        });

        var flyout = new Flyout();
        var confirm = new Button
        {
            Content = "消去する",
            Style = AppResource<Style>("CT.ButtonSmall"),
        };
        confirm.Click += async (_, _) =>
        {
            flyout.Hide();
            if (provider is not null) await provider.ForgetAllAsync();
            else if (status is not null) await status.ForgetAllAsync();
            Refresh();
        };
        var cancel = new Button
        {
            Content = "やめる",
            Style = AppResource<Style>("CT.ButtonSmall"),
        };
        cancel.Click += (_, _) => flyout.Hide();

        var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        buttons.Children.Add(confirm);
        buttons.Children.Add(cancel);
        body.Children.Add(buttons);

        flyout.Content = body;
        flyout.ShowAt(anchor);
    }

    private static string LevelName(AutomationLevel level) => level switch
    {
        AutomationLevel.Collecting => "収集中",
        AutomationLevel.Suggest => "提案",
        AutomationLevel.Draft => "下書き",
        AutomationLevel.Queue => "連続確認",
        _ => "収集中",
    };

    /// <summary>アプリ全体の表示トークンを読む（WinUI 3 に FrameworkElement.TryFindResource は無い）。</summary>
    private static T? AppResource<T>(string key) where T : class
    {
        try
        {
            return Application.Current?.Resources[key] as T;
        }
        catch (Exception)
        {
            return null;
        }
    }
}
