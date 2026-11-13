using System.ComponentModel;
using ClipTrim.WinUI.Imaging;
using ClipTrim.WinUI.ViewModels;
using ClipTrim.WinUI.ViewModels.Suggestions;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace ClipTrim.WinUI.Views;

/// <summary>
/// 捨てる部分の確認（docs/auto-cut-learning-plan.md §6.4）。
/// 見逃し候補の判定と削除の可否は ViewModel 側（DiscardReviewCoordinator）が持つので、
/// ここは表示と、押したときの転送だけを行う（不変条件 I4: 削除ゲートは既存の検証と併用する）。
/// </summary>
public sealed partial class DiscardReviewPanel : UserControl
{
    private MainViewModel? _viewModel;

    public DiscardReviewPanel()
    {
        InitializeComponent();
        DataContextChanged += (_, _) => Hook();
        Loaded += (_, _) =>
        {
            Hook();
            Rebuild();
        };
        Unloaded += (_, _) => Unhook();
        ActualThemeChanged += (_, _) => Rebuild();
    }

    private void Hook()
    {
        var vm = DataContext as MainViewModel;
        if (ReferenceEquals(vm, _viewModel))
        {
            if (vm is not null) Rebuild();
            return;
        }

        if (_viewModel is not null)
        {
            _viewModel.PropertyChanged -= OnViewModelPropertyChanged;
            _viewModel.BandThumbnailReady -= OnBandThumbnailReady;
        }

        _viewModel = vm;

        if (_viewModel is not null)
        {
            _viewModel.PropertyChanged += OnViewModelPropertyChanged;
            _viewModel.BandThumbnailReady += OnBandThumbnailReady;
        }

        Rebuild();
    }

    private void Unhook()
    {
        if (_viewModel is null) return;
        _viewModel.PropertyChanged -= OnViewModelPropertyChanged;
        _viewModel.BandThumbnailReady -= OnBandThumbnailReady;
        _viewModel = null;
    }

    private void OnViewModelPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(MainViewModel.DiscardSegments) or nameof(MainViewModel.IsConfirmDeleteScreen))
        {
            Rebuild();
        }
    }

    private void OnBandThumbnailReady(object? sender, long boundaryPts)
    {
        if (DispatcherQueue is { HasThreadAccess: false } queue)
        {
            queue.TryEnqueue(() => FillThumbnails());
            return;
        }
        FillThumbnails();
    }

    /// <summary>
    /// 捨てる区間の帯を組み直す。幅は区間の長さに比例（<see cref="GridLength"/> の Star で表す）。
    /// 候補の一覧は ItemsControl が使い回し、帯だけを作り直す。
    /// </summary>
    private void Rebuild()
    {
        BandHost.Children.Clear();
        BandHost.ColumnDefinitions.Clear();

        if (_viewModel is not { } vm)
        {
            BandHost.Visibility = Visibility.Collapsed;
            return;
        }

        var segments = vm.DiscardSegments;
        if (segments.Count == 0)
        {
            // 捨てる区間が無いときは帯を出さない（「捨てる場面はありません」は要約文が伝える）。
            BandHost.Visibility = Visibility.Collapsed;
            return;
        }

        BandHost.Visibility = Visibility.Visible;
        // テーマのトークンはアプリケーションレベルの辞書（ClipTrimTheme.EnsureRegistered）から取る。
        var textBrush = AppResource<Brush>("CT.TextPrimaryBrush") ?? new SolidColorBrush(Colors.White);
        var raised = AppResource<Brush>("CT.RaisedBrush");
        var hairline = AppResource<Brush>("CT.HairlineBrush");
        var scrim = new SolidColorBrush(Color.FromArgb(0x99, 0x00, 0x00, 0x00));
        var ghost = AppResource<Style>("CT.ButtonGhost");

        foreach (var segment in segments)
        {
            // 0.2% 未満は潰れて見えないので、最小幅だけは確保する。
            BandHost.ColumnDefinitions.Add(new ColumnDefinition
            {
                Width = new GridLength(Math.Max(0.2, segment.Width), GridUnitType.Star),
            });
        }

        for (var i = 0; i < segments.Count; i++)
        {
            var segment = segments[i];
            var content = new Grid();

            var image = new Image { Stretch = Stretch.UniformToFill };
            var scrimLayer = new Border { Background = scrim, VerticalAlignment = VerticalAlignment.Bottom };
            var clock = new TextBlock
            {
                Text = segment.StartClock,
                FontSize = 12,
                Foreground = textBrush,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
            scrimLayer.Child = clock;
            content.Children.Add(image);
            content.Children.Add(scrimLayer);

            var button = new Button
            {
                Content = content,
                Style = ghost,
                Padding = new Thickness(0),
                Margin = new Thickness(0, 0, 4, 0),
                Height = 32,
                MinWidth = 0,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                VerticalAlignment = VerticalAlignment.Center,
                Tag = segment,
            };

            if (ghost is null)
            {
                // スタイルが取れない環境でも面とハーフラインで読めるようにする。
                button.Background = raised;
                button.BorderBrush = hairline;
                button.BorderThickness = new Thickness(1);
                button.CornerRadius = new CornerRadius(6);
            }
            ToolTipService.SetToolTip(button, segment.StartClock + " の区間へ移動します");

            var seekPts = segment.SeekPts;
            button.Click += (_, _) => SeekTo(seekPts);

            Grid.SetColumn(button, i);
            BandHost.Children.Add(button);
        }

        FillThumbnails();
    }

    /// <summary>帯の各セルへ、既存のサムネイルキャッシュから画像をはめる（無ければ面色のまま）。</summary>
    private void FillThumbnails()
    {
        var vm = _viewModel;
        if (vm is null) return;

        var pending = new List<long>();
        foreach (var element in BandHost.Children)
        {
            if (element is not Button button || button.Tag is not DiscardSegment segment) continue;
            if (button.Content is not Grid { Children.Count: > 0 } grid) continue;
            if (grid.Children[0] is not Image image || image.Source is not null) continue;
            if (!pending.Contains(segment.SeekPts)) pending.Add(segment.SeekPts);
        }

        if (pending.Count == 0) return;

        // 見えている帯の画像をまとめて要求する（取得でき次第この画面へ届く）。
        vm.EnsureBandThumbnails(pending);

        foreach (var element in BandHost.Children)
        {
            if (element is not Button button || button.Tag is not DiscardSegment segment) continue;
            if (button.Content is not Grid { Children.Count: > 0 } grid) continue;
            if (grid.Children[0] is not Image image || image.Source is not null) continue;
            _ = ApplyThumbnailAsync(vm, segment.SeekPts, image);
        }
    }

    private async Task ApplyThumbnailAsync(MainViewModel vm, long pts, Image image)
    {
        if (!vm.TryGetBandThumbnail(pts, out var result) || result.IsEmpty) return;
        var bitmap = await BgraBitmap.CreateAsync(result.BgraPixels, result.Width, result.Height);
        if (bitmap is null) return;
        image.Source = bitmap;
    }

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

    /// <summary>帯の区間を選ぶ（その位置へ移動して表示する）。削除はしない。</summary>
    private void SeekTo(long pts)
    {
        if (_viewModel is not { } vm) return;
        var seconds = vm.Timeline.VideoTimeBase.ToSeconds(pts);
        _ = vm.ScrubAsync(seconds, committed: true);
    }
}
