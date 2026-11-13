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

    public ClipCard()
    {
        InitializeComponent();
        DataContextChanged += OnDataContextChanged;
        // ホバーでアクセントの縁をフェードさせる（当たり判定には影響させない）。
        PointerEntered += OnPointerEntered;
        PointerExited += OnPointerExited;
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
    }

    private void OnClipPropertyChanged(object? sender, PropertyChangedEventArgs args)
    {
        if (args.PropertyName == nameof(ClipItemViewModel.IsRenaming) && _clip is { IsRenaming: true })
        {
            // 一覧の名前変更は行の中で完結させる（ui-spec §4.5）。
            RenameBox.Focus(FocusState.Programmatic);
            RenameBox.SelectAll();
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