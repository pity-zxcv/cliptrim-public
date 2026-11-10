using System.ComponentModel;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.WinUI.Hosting;
using ClipTrim.WinUI.Input;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.Timeline;
using ClipTrim.WinUI.ViewModels;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using Windows.System;
using DispatcherQueue = Microsoft.UI.Dispatching.DispatcherQueue;
using Windows.UI;

namespace ClipTrim.WinUI.Views;

/// <summary>
/// 1画面のルート。Window を作らず、Desktop の XAML Island に置く（technical-spec §2）。
/// 映像は描画せず、プレビュー placeholder の実矩形をホストへ通知する。
/// キー入力はこの画面で処理し、入力欄では奪わない（ui-spec §10）。
/// </summary>
public sealed partial class MainView : UserControl, IAppShellView
{
    private const double TickBandHeight = 20;
    private const double ThumbnailBandTop = 20;
    private const double ThumbnailBandHeight = 44;
    private const double ClipBandTop = 64;
    private const double ClipBandHeight = 44;
    private const double WaveformBandTop = 108;
    private const double WaveformBandHeight = 36;
    private const double HandleHitWidth = 14;

    private readonly PreviewRectTracker _previewTracker = new();
    private IPreviewSurfaceHost? _previewHost;
    private bool _disposed;
    private bool _isRebuildingTimeline;
    private bool _suppressScrollEvent;
    private DispatcherQueue? _dispatcherQueue;

    // ポインター操作の状態
    private enum DragMode
    {
        None,
        Scrub,
        MoveStart,
        MoveEnd,
        CreateClip,
        ResizeTimeline,
    }

    private DragMode _dragMode = DragMode.None;
    private Guid _dragClipId;
    private double _dragStartDip;
    private double _dragStartSeconds;
    private double _dragCurrentSeconds;
    private double _resizeStartHeight;
    private double _resizeStartY;
    private FrameworkElement? _dragGuide;

    // 再生位置とホバーは作り直さず、要素を使い回して毎フレーム更新する（240fps の素材で作り直すと重い）。
    private Line? _playheadLine;
    private Border? _hoverBubble;
    private StackPanel? _hoverPanel;
    private TextBlock? _hoverClock;
    private TextBlock? _hoverBoundary;
    private Image? _hoverImage;

    /// <summary>Fake のサービスで単体表示する（Desktop ではサービス実装を渡す）。</summary>
    public MainView()
        : this(new MainViewModel(UiServices.CreateFake()))
    {
    }

    /// <summary>Desktop ホストから本番のサービス一式を受け取る。</summary>
    public MainView(UiServices services)
        : this(new MainViewModel(services ?? throw new ArgumentNullException(nameof(services))))
    {
    }

    public MainView(MainViewModel viewModel)
    {
        ViewModel = viewModel ?? throw new ArgumentNullException(nameof(viewModel));
        InitializeComponent();
        DataContext = ViewModel;

        ViewModel.TimelineChanged += OnTimelineChanged;
        ViewModel.PropertyChanged += OnViewModelPropertyChanged;
        ViewModel.HoverThumbnailChanged += OnHoverThumbnailChanged;

        AddHandler(KeyDownEvent, new KeyEventHandler(OnRootKeyDown), true);
        LayoutUpdated += OnLayoutUpdated;
        Drop += OnDrop;
        DragOver += OnDragOver;
    }

    public MainViewModel ViewModel { get; }

    /// <summary>ホストが入力を受け取る状態か（OS ダイアログからの復帰時などに参照）。</summary>
    public bool WantsKeyboardFocus => IsLoaded && !_disposed;

    /// <summary>映像 HWND を置く先を渡す。Loaded 前に呼ばれる（Desktop が接続する）。</summary>
    public void AttachPreviewSurface(IPreviewSurfaceHost host)
    {
        _previewHost = host;
        _previewTracker.Reset();
        UpdatePreviewSurface();
    }

    // ---- ホストからの入力通知（動画 HWND 上での操作） ----

    public void NotifyPreviewPointerPressed()
    {
        _ = Focus(FocusState.Programmatic);
        if (ViewModel.IsConfirmDeleteScreen || ViewModel.IsHelpVisible) return;
        // 動画領域のクリックはクリップ選択を解除し、I/O の対象を「新しいクリップ」に戻す。
        _ = ViewModel.ExecuteCommandAsync(UiCommand.ClearTarget);
    }

    public void NotifyPreviewPointerWheel(int delta, bool control)
    {
        if (control)
        {
            ViewModel.ZoomTimeline(ViewModel.TimelineWidthDip / 2, delta > 0 ? 1.15 : 1 / 1.15);
            return;
        }
        ViewModel.PanTimelineTo(Math.Max(0, ViewModel.TimelineWindowStart - (delta > 0 ? -1 : 1) * ViewModel.TimelineWindowSpan * 0.1));
    }

    // ---- ライフサイクル ----

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        _dispatcherQueue = DispatcherQueue;

        // この画面の await 継続が必ず UI スレッドへ戻るようにする。
        // 無いと背景スレッドから XAML のバインディングを触り、RPC_E_WRONG_THREAD でプロセスが落ちる。
        EnsureDispatcherSynchronizationContext();
        var xamlRoot = XamlRoot;
        if (xamlRoot is not null) xamlRoot.Changed += OnXamlRootChanged;

        _ = ViewModel.InitializeAsync();
        _ = Focus(FocusState.Programmatic);
        UpdatePreviewSurface();
        RebuildTimeline();
    }

    private void OnUnloaded(object sender, RoutedEventArgs e)
    {
        if (_disposed) return;
        _disposed = true;
        var xamlRoot = XamlRoot;
        if (xamlRoot is not null) xamlRoot.Changed -= OnXamlRootChanged;
        ViewModel.TimelineChanged -= OnTimelineChanged;
        ViewModel.PropertyChanged -= OnViewModelPropertyChanged;
        ViewModel.HoverThumbnailChanged -= OnHoverThumbnailChanged;
        ViewModel.Dispose();
    }

    /// <summary>UI スレッドに DispatcherQueue の SynchronizationContext を入れる（既にあれば何もしない）。</summary>
    private void EnsureDispatcherSynchronizationContext()
    {
        try
        {
            if (SynchronizationContext.Current is Microsoft.UI.Dispatching.DispatcherQueueSynchronizationContext) return;
            if (DispatcherQueue is { } queue)
            {
                SynchronizationContext.SetSynchronizationContext(new Microsoft.UI.Dispatching.DispatcherQueueSynchronizationContext(queue));
            }
        }
        catch (Exception)
        {
            // 入れられなくても、ViewModel 側は明示的に UI スレッドへ移送する。
        }
    }

    /// <summary>画面の更新は必ず UI スレッドで行う（別スレッドから来たら配送する）。</summary>
    private void RunOnUiThread(Action action)
    {
        if (_disposed) return;
        var queue = _dispatcherQueue;
        if (queue is null || queue.HasThreadAccess)
        {
            action();
            return;
        }
        queue.TryEnqueue(() => action());
    }

    private void OnXamlRootChanged(XamlRoot sender, XamlRootChangedEventArgs args) => UpdatePreviewSurface();

    private void OnLayoutUpdated(object? sender, object e) => UpdatePreviewSurface();

    // ---- プレビュー矩形の通知（technical-spec §2） ----

    /// <summary>
    /// placeholder の DIP 矩形を物理ピクセルへ変換し、変化したときだけホストへ通知する。
    /// 幅・高さは左端/右端をそれぞれ丸めてから差を取り、累積の丸め誤差を避ける。
    /// </summary>
    private void UpdatePreviewSurface()
    {
        if (_previewHost is null || _disposed) return;
        if (PreviewSurface.ActualWidth <= 0 || PreviewSurface.ActualHeight <= 0) return;

        try
        {
            var transform = PreviewSurface.TransformToVisual(this);
            var origin = transform.TransformPoint(new Point(0, 0));
            var scale = XamlRoot?.RasterizationScale ?? 1.0;
            if (PreviewRectTracker.TryCompute(origin.X, origin.Y, PreviewSurface.ActualWidth, PreviewSurface.ActualHeight, scale, out var rect))
            {
                if (_previewTracker.TryUpdate(rect)) _previewHost.SetPreviewRect(rect.X, rect.Y, rect.Width, rect.Height);
            }

            // 映像 HWND を出すのは動画を開いているときだけ。
            if (_previewTracker.TrySetVisible(ViewModel.HasSource)) _previewHost.SetPreviewVisible(ViewModel.HasSource);
        }
        catch (ArgumentException)
        {
            // レイアウト中は同じツリーに無いことがある。次の LayoutUpdated で取り直す。
        }
    }

    private void OnPreviewAreaSizeChanged(object sender, SizeChangedEventArgs e)
    {
        // 素材のアスペクト比（16:9）を保って placeholder を中央に置く。
        var width = PreviewArea.ActualWidth;
        var height = PreviewArea.ActualHeight;
        if (width <= 0 || height <= 0) return;

        const double aspect = 16.0 / 9.0;
        var targetWidth = height * aspect;
        var targetHeight = height;
        if (targetWidth > width)
        {
            targetWidth = width;
            targetHeight = width / aspect;
        }

        PreviewSurface.Width = Math.Max(1, targetWidth);
        PreviewSurface.Height = Math.Max(1, targetHeight);
        UpdatePreviewSurface();
    }

    // ---- キーボード（ui-spec §10） ----

    private void OnRootKeyDown(object sender, KeyRoutedEventArgs e)
    {
        var chord = new KeyChord(
            MapKey(e.Key),
            Control: IsDown(VirtualKey.Control),
            Shift: IsDown(VirtualKey.Shift),
            Alt: IsDown(VirtualKey.Menu));

        if (chord.Key == UiKey.Unknown) return;

        var focus = GetFocusContext();
        if (!ShortcutTable.TryRoute(chord, focus, out var command)) return;

        e.Handled = true;

        if (command == UiCommand.CancelTextInput)
        {
            ViewModel.CancelPositionInput();
            _ = Focus(FocusState.Programmatic);
            return;
        }

        var isKeyRepeat = e.KeyStatus.RepeatCount > 1;
        _ = ViewModel.ExecuteCommandAsync(command, isKeyRepeat);
    }

    private static bool IsDown(VirtualKey key) =>
        InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(Windows.UI.Core.CoreVirtualKeyStates.Down);

    private FocusContext GetFocusContext()
    {
        var focused = FocusManager.GetFocusedElement(XamlRoot) as DependencyObject;
        if (focused is null) return FocusContext.AppSurface;

        if (focused is TextBox or PasswordBox or RichEditBox or AutoSuggestBox or NumberBox)
        {
            return FocusContext.TextInput;
        }

        var current = focused;
        while (current is not null)
        {
            if (current is TextBox or PasswordBox or RichEditBox or AutoSuggestBox) return FocusContext.TextInput;
            if (current is ButtonBase or ComboBox or CheckBox or RadioButton or Slider or ToggleSwitch or ListViewItem or ScrollBar)
            {
                return FocusContext.Button;
            }
            current = VisualTreeHelper.GetParent(current);
        }

        return FocusContext.AppSurface;
    }

    private static UiKey MapKey(VirtualKey key) => key switch
    {
        VirtualKey.Space => UiKey.Space,
        VirtualKey.Left => UiKey.Left,
        VirtualKey.Right => UiKey.Right,
        VirtualKey.Up => UiKey.Up,
        VirtualKey.Down => UiKey.Down,
        VirtualKey.Home => UiKey.Home,
        VirtualKey.End => UiKey.End,
        VirtualKey.PageUp => UiKey.PageUp,
        VirtualKey.PageDown => UiKey.PageDown,
        VirtualKey.Enter => UiKey.Enter,
        VirtualKey.Escape => UiKey.Escape,
        VirtualKey.Delete => UiKey.Delete,
        VirtualKey.F1 => UiKey.F1,
        VirtualKey.F2 => UiKey.F2,
        VirtualKey.I => UiKey.I,
        VirtualKey.O => UiKey.O,
        VirtualKey.S => UiKey.S,
        VirtualKey.Y => UiKey.Y,
        VirtualKey.Z => UiKey.Z,
        (VirtualKey)0xDB => UiKey.BracketLeft,
        (VirtualKey)0xDD => UiKey.BracketRight,
        (VirtualKey)0xBF => UiKey.Slash,
        _ => UiKey.Unknown,
    };

    private void OnPositionInputKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            e.Handled = true;
            ViewModel.CommitPositionInput();
            _ = Focus(FocusState.Programmatic);
        }
        else if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            ViewModel.CancelPositionInput();
            _ = Focus(FocusState.Programmatic);
        }
    }

    // ---- ドラッグ＆ドロップ（ui-spec §3） ----

    private void OnDragOver(object sender, DragEventArgs e)
    {
        e.AcceptedOperation = Windows.ApplicationModel.DataTransfer.DataPackageOperation.Copy;
    }

    private async void OnDrop(object sender, DragEventArgs e)
    {
        try
        {
            if (!e.DataView.Contains(Windows.ApplicationModel.DataTransfer.StandardDataFormats.StorageItems)) return;
            var items = await e.DataView.GetStorageItemsAsync();
            var file = items.FirstOrDefault();
            if (file is not null) await ViewModel.OpenAsync(file.Path);
        }
        catch (Exception)
        {
            // ドロップされた項目を開けない場合は黙って戻る（通知帯で知らせるほどではない）。
        }
    }

    // ---- タイムラインの描画 ----

    private void OnTimelineChanged(object? sender, EventArgs e) => RunOnUiThread(RebuildTimeline);

    private void OnTimelineSizeChanged(object sender, SizeChangedEventArgs e)
    {
        ViewModel.TimelineWidthDip = Math.Max(1, TimelineCanvas.ActualWidth);
        ViewModel.TimelineHeightDip = Math.Max(1, TimelineCanvas.ActualHeight);
        RebuildTimeline();
    }

    private void RebuildTimeline()
    {
        if (_isRebuildingTimeline || !IsLoaded) return;
        if (_dispatcherQueue is { HasThreadAccess: false } queue)
        {
            queue.TryEnqueue(RebuildTimeline);
            return;
        }
        var width = TimelineCanvas.ActualWidth;
        var height = TimelineCanvas.ActualHeight;
        if (width <= 1 || height <= 1) return;

        _isRebuildingTimeline = true;
        try
        {
            TimelineCanvas.Children.Clear();
            _playheadLine = null;
            _hoverBubble = null;
            _hoverPanel = null;
            _hoverClock = null;
            _hoverBoundary = null;
            _hoverImage = null;
            TimelineCanvas.Clip = new RectangleGeometry { Rect = new Rect(0, 0, width, height) };

            var snapshot = ViewModel.Timeline.BuildSnapshot(width, height, ViewModel.ClipsState, ViewModel.ClipsState.TargetClipId, ViewModel.PlayheadPts);
            if (!snapshot.HasContent)
            {
                AddEmptyTimelineHint(width, height);
                return;
            }

            DrawTicks(snapshot);
            DrawThumbnailBand(snapshot, width);
            DrawClipBars(snapshot);
            if (snapshot.ClipBars.Count == 0) DrawEmptyClipLaneHint(width);
            DrawWaveform(snapshot);
            DrawPlayhead(snapshot, height);
            DrawHover(snapshot, width);
            DrawDragGuide();
        }
        finally
        {
            _isRebuildingTimeline = false;
            UpdateScrollBar();
        }
    }

    private void AddEmptyTimelineHint(double width, double height)
    {
        var text = new TextBlock
        {
            Text = "動画を開くとタイムラインが表示されます",
            FontSize = 12,
            Opacity = 0.6,
            Foreground = new SolidColorBrush(Colors.White),
        };
        Canvas.SetLeft(text, 12);
        Canvas.SetTop(text, Math.Max(4, (height / 2) - 10));
        TimelineCanvas.Children.Add(text);
    }

    private void DrawTicks(TimelineSnapshot snapshot)
    {
        foreach (var tick in snapshot.Ticks)
        {
            var line = new Line
            {
                X1 = tick.X,
                X2 = tick.X,
                Y1 = TickBandHeight - 5,
                Y2 = TickBandHeight,
                Stroke = new SolidColorBrush(Color.FromArgb(0xB0, 0xA0, 0xA0, 0xA0)),
                StrokeThickness = 1,
            };
            TimelineCanvas.Children.Add(line);

            var label = new TextBlock
            {
                Text = tick.Label,
                FontSize = 10,
                Opacity = 0.75,
                Foreground = new SolidColorBrush(Colors.White),
            };
            Canvas.SetLeft(label, tick.X + 2);
            Canvas.SetTop(label, 0);
            TimelineCanvas.Children.Add(label);
        }

        // 安全境界の目盛り（ui-spec §5）
        foreach (var mark in snapshot.BoundaryMarks)
        {
            var line = new Line
            {
                X1 = mark.X,
                X2 = mark.X,
                Y1 = TickBandHeight,
                Y2 = ThumbnailBandTop + ThumbnailBandHeight,
                Stroke = new SolidColorBrush(Color.FromArgb(0x70, 0xFF, 0xD0, 0x70)),
                StrokeThickness = 1,
            };
            TimelineCanvas.Children.Add(line);
        }
    }

    private void DrawThumbnailBand(TimelineSnapshot snapshot, double width)
    {
        foreach (var cell in snapshot.ThumbnailCells)
        {
            var rectangle = new Rectangle
            {
                Width = Math.Max(1, cell.Width - 1),
                Height = ThumbnailBandHeight,
                Fill = new SolidColorBrush(ParseColor(cell.ColorHex)),
                Opacity = 0.85,
            };
            Canvas.SetLeft(rectangle, cell.X);
            Canvas.SetTop(rectangle, ThumbnailBandTop);
            TimelineCanvas.Children.Add(rectangle);
        }

        var separator = new Line
        {
            X1 = 0,
            X2 = width,
            Y1 = ThumbnailBandTop + ThumbnailBandHeight,
            Y2 = ThumbnailBandTop + ThumbnailBandHeight,
            Stroke = new SolidColorBrush(Color.FromArgb(0x40, 0xFF, 0xFF, 0xFF)),
            StrokeThickness = 1,
        };
        TimelineCanvas.Children.Add(separator);
    }

    private void DrawClipBars(TimelineSnapshot snapshot)
    {
        foreach (var bar in snapshot.ClipBars)
        {
            var brush = new SolidColorBrush(ParseColor(TimelineColors.ForOrdinal(bar.Ordinal)));
            var border = new Border
            {
                Width = Math.Max(2, bar.Width),
                Height = ClipBandHeight - 8,
                CornerRadius = new CornerRadius(3),
                Background = brush,
                Opacity = bar.IsComplete ? 0.92 : 0.55,
                BorderThickness = new Thickness(bar.IsTarget ? 2 : 1),
                BorderBrush = new SolidColorBrush(bar.IsTarget ? Colors.White : Color.FromArgb(0x80, 0xFF, 0xFF, 0xFF)),
                Tag = bar.ClipId,
            };

            if (bar.ShowLabel)
            {
                var label = new TextBlock
                {
                    Text = bar.IsComplete ? bar.Label : bar.Label + "（未完成）",
                    FontSize = 11,
                    Foreground = new SolidColorBrush(Colors.White),
                    Margin = new Thickness(HandleHitWidth, 0, HandleHitWidth, 0),
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                border.Child = label;
            }

            Canvas.SetLeft(border, bar.X);
            Canvas.SetTop(border, ClipBandTop + 4);
            TimelineCanvas.Children.Add(border);

            // 境界ハンドル（当たり判定は見た目より広い。ui-spec §4.2）
            if (bar.IsComplete)
            {
                AddHandle(bar.X, ClipBandTop + 4, brush);
                AddHandle(bar.X + Math.Max(2, bar.Width) - 8, ClipBandTop + 4, brush);
            }
        }
    }

    /// <summary>クリップが0件の間だけ出す案内（最初のクリップができたら消す）。</summary>
    private void DrawEmptyClipLaneHint(double width)
    {
        var hint = new TextBlock
        {
            Text = "I で開始・O で終了、またはここをドラッグ",
            FontSize = 11,
            Opacity = 0.7,
            Foreground = new SolidColorBrush(Colors.White),
        };
        Canvas.SetLeft(hint, 10);
        Canvas.SetTop(hint, ClipBandTop + 12);
        Canvas.SetZIndex(hint, 5);
        TimelineCanvas.Children.Add(hint);
        _ = width;
    }

    private void AddHandle(double x, double top, Brush brush)
    {
        var handle = new Border
        {
            Width = 8,
            Height = ClipBandHeight - 8,
            CornerRadius = new CornerRadius(3),
            Background = new SolidColorBrush(Color.FromArgb(0xF0, 0xFF, 0xFF, 0xFF)),
            BorderBrush = brush,
            BorderThickness = new Thickness(1),
        };
        Canvas.SetLeft(handle, x);
        Canvas.SetTop(handle, top);
        TimelineCanvas.Children.Add(handle);
    }

    private void DrawWaveform(TimelineSnapshot snapshot)
    {
        var separator = new Line
        {
            X1 = 0,
            X2 = snapshot.WidthDip,
            Y1 = WaveformBandTop,
            Y2 = WaveformBandTop,
            Stroke = new SolidColorBrush(Color.FromArgb(0x40, 0xFF, 0xFF, 0xFF)),
            StrokeThickness = 1,
        };
        TimelineCanvas.Children.Add(separator);

        if (snapshot.WaveformPoints.Count == 0) return;

        var polyline = new Polyline
        {
            Stroke = new SolidColorBrush(Color.FromArgb(0xC0, 0x7A, 0xC0, 0xE0)),
            StrokeThickness = 1,
        };
        foreach (var (x, yTop, yBottom) in snapshot.WaveformPoints)
        {
            polyline.Points.Add(new Point(x, WaveformBandTop + yTop));
            polyline.Points.Add(new Point(x, WaveformBandTop + yBottom));
        }
        TimelineCanvas.Children.Add(polyline);
    }

    private void DrawPlayhead(TimelineSnapshot snapshot, double height)
    {
        var line = new Line
        {
            X1 = snapshot.PlayheadX,
            X2 = snapshot.PlayheadX,
            Y1 = 0,
            Y2 = height,
            Stroke = new SolidColorBrush(Color.FromArgb(0xFF, 0xFF, 0x6B, 0x6B)),
            StrokeThickness = 2,
        };
        _playheadLine = line;
        Canvas.SetZIndex(line, 30);
        TimelineCanvas.Children.Add(line);
    }

    /// <summary>再生位置の線だけを動かす（タイムライン全体は作り直さない）。</summary>
    private void UpdatePlayheadVisual()
    {
        if (_playheadLine is null) return;
        var x = ViewModel.SecondsToTimelineX(ViewModel.PlayheadSeconds);
        if (double.IsNaN(x) || x < -4 || x > TimelineCanvas.ActualWidth + 4) return;
        _playheadLine.X1 = x;
        _playheadLine.X2 = x;
    }

    private void DrawHover(TimelineSnapshot snapshot, double width)
    {
        if (!ViewModel.HoverVisible)
        {
            _hoverBubble = null;
            return;
        }

        EnsureHoverBubble();
        UpdateHoverVisual();
    }

    /// <summary>ホバーの吹き出しを作る（初回だけ）。以後は位置と文字だけを更新する。</summary>
    private void EnsureHoverBubble()
    {
        if (_hoverBubble is not null) return;

        var panel = new StackPanel { Spacing = 2 };
        _hoverImage = new Image { Width = 112, Height = 63, Stretch = Stretch.UniformToFill };
        panel.Children.Add(_hoverImage);
        _hoverClock = new TextBlock { FontSize = 11, Foreground = new SolidColorBrush(Colors.White) };
        _hoverBoundary = new TextBlock { FontSize = 10, Opacity = 0.8, Foreground = new SolidColorBrush(Colors.White) };
        panel.Children.Add(_hoverClock);
        panel.Children.Add(_hoverBoundary);
        _hoverPanel = panel;

        var bubble = new Border
        {
            Background = new SolidColorBrush(Color.FromArgb(0xE0, 0x20, 0x20, 0x20)),
            CornerRadius = new CornerRadius(4),
            Padding = new Thickness(6),
            BorderThickness = new Thickness(1),
            Child = panel,
        };
        _hoverBubble = bubble;
        Canvas.SetZIndex(bubble, 50);
        TimelineCanvas.Children.Add(bubble);
        UpdateHoverThumbnail();
    }

    private void UpdateHoverVisual()
    {
        if (_hoverBubble is null) return;
        var width = Math.Max(TimelineCanvas.ActualWidth, 1);
        var left = Math.Clamp(ViewModel.HoverLeftDip + 10, 0, Math.Max(0, width - 140));
        Canvas.SetLeft(_hoverBubble, left);
        Canvas.SetTop(_hoverBubble, 2);
        if (_hoverClock is not null) _hoverClock.Text = ViewModel.HoverClockText;
        if (_hoverBoundary is not null) _hoverBoundary.Text = ViewModel.HoverBoundaryText;
        _hoverBubble.BorderBrush = new SolidColorBrush(ParseColor(ViewModel.HoverColor));
    }

    private void UpdateHoverThumbnail()
    {
        if (_hoverImage is null) return;
        _ = UpdateHoverThumbnailAsync();
    }

    private async Task UpdateHoverThumbnailAsync()
    {
        var image = _hoverImage;
        if (image is null) return;
        if (ViewModel.HoverThumbnail is not { } bgra || ViewModel.HoverThumbnailWidth <= 0) return;
        var bitmap = await Imaging.BgraBitmap.CreateAsync(bgra, ViewModel.HoverThumbnailWidth, ViewModel.HoverThumbnailHeight);
        if (bitmap is null || !ReferenceEquals(_hoverImage, image)) return;
        image.Source = bitmap;
    }

    private void OnHoverThumbnailChanged(object? sender, EventArgs e) => RunOnUiThread(UpdateHoverThumbnail);

    private void DrawDragGuide()
    {
        if (_dragMode is not (DragMode.MoveStart or DragMode.MoveEnd or DragMode.CreateClip))
        {
            _dragGuide = null;
            return;
        }

        var startXPixels = ViewModel.SecondsToTimelineX(_dragStartSeconds);
        var currentXPixels = ViewModel.SecondsToTimelineX(_dragCurrentSeconds);

        if (_dragMode == DragMode.CreateClip)
        {
            var left = Math.Min(startXPixels, currentXPixels);
            var width = Math.Abs(currentXPixels - startXPixels);
            var rect = new Rectangle
            {
                Width = Math.Max(1, width),
                Height = ClipBandHeight - 8,
                Fill = new SolidColorBrush(Color.FromArgb(0x60, 0xFF, 0xFF, 0xFF)),
                Stroke = new SolidColorBrush(Colors.White),
                StrokeThickness = 1,
            };
            Canvas.SetLeft(rect, left);
            Canvas.SetTop(rect, ClipBandTop + 4);
            Canvas.SetZIndex(rect, 40);
            _dragGuide = rect;
        }
        else
        {
            var line = new Line
            {
                X1 = currentXPixels,
                X2 = currentXPixels,
                Y1 = ClipBandTop,
                Y2 = ClipBandTop + ClipBandHeight,
                Stroke = new SolidColorBrush(Colors.White),
                StrokeThickness = 2,
            };
            Canvas.SetZIndex(line, 40);
            _dragGuide = line;
        }

        TimelineCanvas.Children.Add(_dragGuide);
    }

    private void UpdateScrollBar()
    {
        _suppressScrollEvent = true;
        try
        {
            TimelineScrollBar.Minimum = 0;
            TimelineScrollBar.Maximum = Math.Max(0.001, ViewModel.TimelineScrollMaximum);
            TimelineScrollBar.ViewportSize = ViewModel.TimelineScrollViewport;
            TimelineScrollBar.Value = Math.Clamp(ViewModel.TimelineScrollValue, 0, TimelineScrollBar.Maximum);
            TimelineScrollBar.IsEnabled = ViewModel.TimelineScrollEnabled;
        }
        finally
        {
            _suppressScrollEvent = false;
        }
    }

    private void OnTimelineScrollChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_suppressScrollEvent) return;
        ViewModel.PanTimelineTo(e.NewValue);
    }

    // ---- タイムラインのポインター操作（ui-spec §4.2・§5） ----

    private void OnTimelinePointerMoved(object sender, PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(TimelineCanvas).Position;

        switch (_dragMode)
        {
            case DragMode.Scrub:
                var seconds = ViewModel.TimelineXToSeconds(point.X);
                _dragCurrentSeconds = seconds;
                _ = ViewModel.ScrubAsync(seconds, committed: false);
                return;

            case DragMode.MoveStart:
            case DragMode.MoveEnd:
            case DragMode.CreateClip:
                _dragCurrentSeconds = ViewModel.TimelineXToSeconds(point.X);
                _dragGuide = null;
                RebuildTimeline();
                return;
        }

        ViewModel.UpdateHover(point.X);
    }

    private void OnTimelinePointerPressed(object sender, PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(TimelineCanvas).Position;
        TimelineCanvas.CapturePointer(e.Pointer);
        e.Handled = true;

        if (point.Y >= ClipBandTop && point.Y <= ClipBandTop + ClipBandHeight)
        {
            var bar = HitTestClipBar(point.X);
            if (bar is not null)
            {
                var leftEdge = bar.X;
                var rightEdge = bar.X + Math.Max(2, bar.Width);
                if (bar.IsComplete && Math.Abs(point.X - leftEdge) <= HandleHitWidth)
                {
                    BeginBoundaryDrag(bar.ClipId, DragMode.MoveStart, point.X);
                    return;
                }
                if (bar.IsComplete && Math.Abs(point.X - rightEdge) <= HandleHitWidth)
                {
                    BeginBoundaryDrag(bar.ClipId, DragMode.MoveEnd, point.X);
                    return;
                }

                // 本体のクリックは対象にするだけ（再生位置は動かさない）。
                ViewModel.SelectClipById(bar.ClipId);
                return;
            }

            // 空き部分のドラッグは新しいクリップを作る。
            _dragMode = DragMode.CreateClip;
            _dragStartDip = point.X;
            _dragStartSeconds = ViewModel.TimelineXToSeconds(point.X);
            _dragCurrentSeconds = _dragStartSeconds;
            return;
        }

        // 目盛り・サムネイル帯・波形はスクラブ。
        _dragMode = DragMode.Scrub;
        _dragStartDip = point.X;
        _dragStartSeconds = ViewModel.TimelineXToSeconds(point.X);
        _dragCurrentSeconds = _dragStartSeconds;
        _ = ViewModel.ScrubAsync(_dragStartSeconds, committed: false);
    }

    private void BeginBoundaryDrag(Guid clipId, DragMode mode, double xDip)
    {
        _dragMode = mode;
        _dragClipId = clipId;
        _dragStartDip = xDip;
        _dragStartSeconds = ViewModel.TimelineXToSeconds(xDip);
        _dragCurrentSeconds = _dragStartSeconds;
    }

    private void OnTimelinePointerReleased(object sender, PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(TimelineCanvas).Position;
        TimelineCanvas.ReleasePointerCapture(e.Pointer);

        var mode = _dragMode;
        _dragMode = DragMode.None;
        _dragGuide = null;

        switch (mode)
        {
            case DragMode.Scrub:
                _ = ViewModel.ScrubAsync(ViewModel.TimelineXToSeconds(point.X), committed: true);
                break;

            case DragMode.MoveStart:
                ViewModel.CommitClipDrag(_dragClipId, isStart: true, ViewModel.TimelineXToSeconds(point.X));
                break;

            case DragMode.MoveEnd:
                ViewModel.CommitClipDrag(_dragClipId, isStart: false, ViewModel.TimelineXToSeconds(point.X));
                break;

            case DragMode.CreateClip:
                var moved = Math.Abs(point.X - _dragStartDip);
                if (moved < 3)
                {
                    // 空き部分のクリックは、その位置へシークし、対象を「新しいクリップ」に戻す（§4.2）。
                    var seconds = ViewModel.TimelineXToSeconds(point.X);
                    _ = ViewModel.ScrubAsync(seconds, committed: true);
                    _ = ViewModel.ExecuteCommandAsync(UiCommand.ClearTarget);
                }
                else
                {
                    ViewModel.CreateClipFromDrag(_dragStartSeconds, ViewModel.TimelineXToSeconds(point.X));
                }
                break;
        }

        RebuildTimeline();
    }

    private void OnTimelinePointerExited(object sender, PointerRoutedEventArgs e)
    {
        if (_dragMode == DragMode.None) ViewModel.ClearHover();
    }

    private void OnTimelinePointerWheel(object sender, PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(TimelineCanvas).Position;
        var delta = e.GetCurrentPoint(TimelineCanvas).Properties.MouseWheelDelta;
        var control = IsDown(VirtualKey.Control);

        if (control)
        {
            ViewModel.ZoomTimeline(point.X, delta > 0 ? 1.2 : 1 / 1.2);
        }
        else
        {
            ViewModel.PanTimelineTo(Math.Max(0, ViewModel.TimelineWindowStart - (delta > 0 ? -1 : 1) * ViewModel.TimelineWindowSpan * 0.1));
        }
        e.Handled = true;
    }

    /// <summary>ダブルクリックでそのクリップを再生する（ui-spec §4.2）。</summary>
    private void OnTimelineDoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        var point = e.GetPosition(TimelineCanvas);
        var bar = HitTestClipBar(point.X);
        if (bar is null) return;
        ViewModel.PlayClip(bar.ClipId);
        e.Handled = true;
    }

    private void OnTimelineRightTapped(object sender, RightTappedRoutedEventArgs e)
    {
        var point = e.GetPosition(TimelineCanvas);
        var bar = HitTestClipBar(point.X);
        if (bar is null) return;

        ViewModel.SelectClipById(bar.ClipId);
        var flyout = new MenuFlyout();
        flyout.Items.Add(CreateMenuItem("再生", () => _ = ViewModel.ExecuteCommandAsync(UiCommand.PlayTargetClip)));
        flyout.Items.Add(CreateMenuItem("境界を確認", () => _ = ViewModel.ExecuteCommandAsync(UiCommand.PlayBoundaryCheck)));
        flyout.Items.Add(CreateMenuItem("名前を変更", () => _ = ViewModel.ExecuteCommandAsync(UiCommand.Rename)));
        flyout.Items.Add(CreateMenuItem("現在位置で分割", () => _ = ViewModel.ExecuteCommandAsync(UiCommand.Split)));
        flyout.Items.Add(CreateMenuItem("削除", () => _ = ViewModel.ExecuteCommandAsync(UiCommand.DeleteClip)));
        flyout.ShowAt(TimelineCanvas, new FlyoutShowOptions { Position = point });
        e.Handled = true;
    }

    private static MenuFlyoutItem CreateMenuItem(string text, Action action)
    {
        var item = new MenuFlyoutItem { Text = text };
        item.Click += (_, _) => action();
        return item;
    }

    private ClipBar? HitTestClipBar(double xDip)
    {
        var snapshot = ViewModel.Timeline.BuildSnapshot(
            ViewModel.TimelineWidthDip,
            ViewModel.TimelineHeightDip,
            ViewModel.ClipsState,
            ViewModel.ClipsState.TargetClipId,
            ViewModel.PlayheadPts);

        foreach (var bar in snapshot.ClipBars)
        {
            if (xDip >= bar.X - 2 && xDip <= bar.X + Math.Max(2, bar.Width) + 2) return bar;
        }
        return null;
    }

    // ---- タイムラインの高さ調節（ui-spec §2） ----

    private void OnTimelineResizePressed(object sender, PointerRoutedEventArgs e)
    {
        _dragMode = DragMode.ResizeTimeline;
        _resizeStartHeight = TimelineClipHost.ActualHeight;
        _resizeStartY = e.GetCurrentPoint(RootLayer).Position.Y;
        ((UIElement)sender).CapturePointer(e.Pointer);
        e.Handled = true;
    }

    private void OnTimelineResizeMoved(object sender, PointerRoutedEventArgs e)
    {
        if (_dragMode != DragMode.ResizeTimeline) return;
        var currentY = e.GetCurrentPoint(RootLayer).Position.Y;
        var delta = _resizeStartY - currentY;
        var height = Math.Clamp(_resizeStartHeight + delta, 120, 360);
        TimelineClipHost.Height = height;
        RebuildTimeline();
        e.Handled = true;
    }

    private void OnTimelineResizeReleased(object sender, PointerRoutedEventArgs e)
    {
        if (_dragMode != DragMode.ResizeTimeline) return;
        _dragMode = DragMode.None;
        ((UIElement)sender).ReleasePointerCapture(e.Pointer);
        e.Handled = true;
    }

    private void OnTimelineResizeEntered(object sender, PointerRoutedEventArgs e)
    {
        // 高さ調節できることを示す。色だけに頼らずツールチップでも示す。
        ToolTipService.SetToolTip(sender as DependencyObject, "ドラッグでタイムラインの高さを変えられます");
    }


    // ---- VM からの要求 ----

    private void OnViewModelPropertyChanged(object? sender, PropertyChangedEventArgs e) =>
        RunOnUiThread(() => HandleViewModelPropertyChanged(e));

    private void HandleViewModelPropertyChanged(PropertyChangedEventArgs e)
    {
        if (e.PropertyName == nameof(MainViewModel.IsPositionInputVisible) && ViewModel.IsPositionInputVisible)
        {
            _dispatcherQueue?.TryEnqueue(() => PositionInputBox.Focus(FocusState.Programmatic));
        }
        else if (e.PropertyName == nameof(MainViewModel.IsConfirmDeleteScreen) && ViewModel.IsConfirmDeleteScreen)
        {
            // 削除確認の初期フォーカスは「戻る」（ui-spec §7）。狭い幅では右パネルが畳まれるため、
            // 表示されている方のボタンへフォーカスを移す。
            _dispatcherQueue?.TryEnqueue(() =>
            {
                var backButton = RightPanel.Visibility == Visibility.Visible ? CancelDeleteButton : CancelDeleteButtonNarrow;
                backButton.Focus(FocusState.Programmatic);
            });
        }
        else if (e.PropertyName == nameof(MainViewModel.PositionText) || e.PropertyName == nameof(MainViewModel.FrameText))
        {
            UpdatePlayheadVisual();
        }
        else if (e.PropertyName == nameof(MainViewModel.HoverVisible))
        {
            if (ViewModel.HoverVisible) EnsureHoverBubble();
            else if (_hoverBubble is not null && _hoverBubble.Parent is Canvas canvas)
            {
                canvas.Children.Remove(_hoverBubble);
                _hoverBubble = null;
            }
        }
        else if (e.PropertyName is nameof(MainViewModel.HoverClockText) or nameof(MainViewModel.HoverBoundaryText) or nameof(MainViewModel.HoverLeftDip) or nameof(MainViewModel.HoverColor))
        {
            UpdateHoverVisual();
        }
        else if (e.PropertyName == nameof(MainViewModel.HasSource))
        {
            UpdatePreviewSurface();
        }
    }

    private static Color ParseColor(string hex)
    {
        if (hex.Length == 7 && hex[0] == '#')
        {
            var r = Convert.ToByte(hex.Substring(1, 2), 16);
            var g = Convert.ToByte(hex.Substring(3, 2), 16);
            var b = Convert.ToByte(hex.Substring(5, 2), 16);
            return Color.FromArgb(0xFF, r, g, b);
        }
        return Color.FromArgb(0xFF, 0x40, 0x80, 0xC0);
    }
}