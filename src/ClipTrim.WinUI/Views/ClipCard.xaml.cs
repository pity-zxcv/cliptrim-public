using System.ComponentModel;
using ClipTrim.WinUI.Imaging;
using ClipTrim.WinUI.ViewModels;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;

namespace ClipTrim.WinUI.Views;

/// <summary>
/// 一覧の1行（ui-spec §2・§4.3・§4.4）。サムネイルの画像化と名前変更の入力だけを担い、
/// 編集の判断は MainViewModel に置く。
/// </summary>
public sealed partial class ClipCard : UserControl
{
    private ClipItemViewModel? _clip;
    private MainView? _host;

    /// <summary>提案の状態バッジ（「提案・未確認」/「提案・確認済み」）。提案でなければ null。</summary>
    public static readonly DependencyProperty BadgeTextProperty = DependencyProperty.Register(
        nameof(BadgeText),
        typeof(string),
        typeof(ClipCard),
        new PropertyMetadata(null));

    public ClipCard()
    {
        InitializeComponent();
        DataContextChanged += OnDataContextChanged;
        Loaded += (_, _) => AttachHost();
        Unloaded += (_, _) => DetachHost();
        // ホバーでアクセントの縁をフェードさせる（当たり判定には影響させない）。
        PointerEntered += OnPointerEntered;
        PointerExited += OnPointerExited;
    }

    /// <summary>
    /// 提案の状態バッジ。行の投影（<see cref="ClipCardState"/>）に提案の項目が無いため、
    /// 編集セッション（Core）から <see cref="MainView.SuggestionBadgeFor"/> で引いて受け取る。
    /// </summary>
    public string? BadgeText
    {
        get => (string?)GetValue(BadgeTextProperty);
        set => SetValue(BadgeTextProperty, value);
    }

    private void OnPointerEntered(object sender, PointerRoutedEventArgs args) => AnimateHoverRing(0.9);

    private void OnPointerExited(object sender, PointerRoutedEventArgs args) => AnimateHoverRing(0);

    /// <summary>ホバーのアクセント枠を 150ms でフェードする（レイアウト・当たり判定には影響させない）。</summary>
    private void AnimateHoverRing(double to)
    {
        var animation = new DoubleAnimation
        {
            To = to,
            Duration = new Duration(TimeSpan.FromMilliseconds(150)),
            EnableDependentAnimation = true,
        };
        Storyboard.SetTarget(animation, HoverRing);
        Storyboard.SetTargetProperty(animation, "Opacity");
        var storyboard = new Storyboard();
        storyboard.Children.Add(animation);
        storyboard.Begin();
    }

    private void OnDataContextChanged(FrameworkElement sender, DataContextChangedEventArgs args)
    {
        if (_clip is not null)
        {
            _clip.PropertyChanged -= OnClipPropertyChanged;
            _clip.ThumbnailsChanged -= OnThumbnailsChanged;
        }

        _clip = args.NewValue as ClipItemViewModel;

        if (_clip is not null)
        {
            _clip.PropertyChanged += OnClipPropertyChanged;
            _clip.ThumbnailsChanged += OnThumbnailsChanged;
            UpdateThumbnails();
        }

        RefreshBadge();
    }

    // ---- 提案バッジ（docs/auto-cut-learning-plan.md §7.2） ----

    /// <summary>
    /// 一覧の行が乗っている画面を探して、提案の状態を引けるようにする。
    /// 画面は行より後から木へ入ることがあるので、Loaded でもう一度試す。
    /// </summary>
    private void AttachHost()
    {
        var host = FindAscendant<MainView>(this);
        if (ReferenceEquals(host, _host)) return;

        if (_host is not null) _host.ViewModel.PropertyChanged -= OnHostPropertyChanged;
        _host = host;
        if (_host is not null) _host.ViewModel.PropertyChanged += OnHostPropertyChanged;
        RefreshBadge();
    }

    private void DetachHost()
    {
        if (_host is null) return;
        _host.ViewModel.PropertyChanged -= OnHostPropertyChanged;
        _host = null;
    }

    private void OnHostPropertyChanged(object? sender, PropertyChangedEventArgs args)
    {
        if (args.PropertyName is nameof(MainViewModel.PendingReviewCount)
            or nameof(MainViewModel.IsReviewMode)
            or nameof(MainViewModel.ReviewSummaryText)
            or nameof(MainViewModel.ReviewClipId))
        {
            RefreshBadge();
        }
    }

    private void RefreshBadge()
    {
        if (_host is null || _clip is null)
        {
            if (BadgeText is not null) BadgeText = null;
            return;
        }

        var text = _host.SuggestionBadgeFor(_clip.Id);
        if (!string.Equals(BadgeText, text, StringComparison.Ordinal)) BadgeText = text;
    }

    private static T? FindAscendant<T>(DependencyObject? start) where T : FrameworkElement
    {
        var current = start;
        while (current is not null)
        {
            if (current is T found) return found;
            current = VisualTreeHelper.GetParent(current);
        }
        return null;
    }

    private void OnClipPropertyChanged(object? sender, PropertyChangedEventArgs args)
    {
        if (args.PropertyName == nameof(ClipItemViewModel.IsRenaming) && _clip is { IsRenaming: true })
        {
            // 一覧の名前変更は行の中で完結させる（ui-spec §4.5）。
            RenameBox.Focus(FocusState.Programmatic);
            RenameBox.SelectAll();
        }

        if (args.PropertyName == nameof(ClipItemViewModel.IsTarget) || args.PropertyName == nameof(ClipItemViewModel.Ordinal))
        {
            RefreshBadge();
        }
    }

    private void OnThumbnailsChanged(object? sender, EventArgs args) => UpdateThumbnails();

    private async void UpdateThumbnails()
    {
        if (_clip is null) return;
        var clip = _clip;
        var startImage = await BgraBitmap.CreateAsync(clip.StartThumbnail, clip.StartThumbnailWidth, clip.StartThumbnailHeight);
        if (startImage is not null && ReferenceEquals(_clip, clip)) StartThumbImage.Source = startImage;

        var endImage = await BgraBitmap.CreateAsync(clip.EndThumbnail, clip.EndThumbnailWidth, clip.EndThumbnailHeight);
        if (endImage is not null && ReferenceEquals(_clip, clip)) EndThumbImage.Source = endImage;
    }

    private void OnCardTapped(object sender, TappedRoutedEventArgs args)
    {
        if (IsInsideButton(args.OriginalSource as DependencyObject)) return;
        if (_clip is null) return;
        _clip.SelectCommand.Execute(null);
    }

    private static bool IsInsideButton(DependencyObject? source)
    {
        var current = source;
        while (current is not null)
        {
            if (current is ButtonBase) return true;
            current = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(current);
        }
        return false;
    }

    private void OnRenameKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (_clip is null) return;
        if (args.Key == Windows.System.VirtualKey.Enter)
        {
            _clip.CommitRename();
            args.Handled = true;
        }
        else if (args.Key == Windows.System.VirtualKey.Escape)
        {
            _clip.IsRenaming = false;
            _clip.CancelRenameCommand.Execute(null);
            args.Handled = true;
        }
    }

    private void OnRenameLostFocus(object sender, RoutedEventArgs args)
    {
        if (_clip is { IsRenaming: true }) _clip.CommitRename();
    }
}