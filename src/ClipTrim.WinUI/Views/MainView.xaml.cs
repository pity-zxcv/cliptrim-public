using System.ComponentModel;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.WinUI.Hosting;
using ClipTrim.WinUI.Input;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.Timeline;
using ClipTrim.WinUI.ViewModels;
using Microsoft.UI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI.ViewManagement;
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
public sealed partial class MainView : UserControl, IAppShellView, IExternalNoticeSink
{
    // 帯の高さは TimelineLayout を正本にする（描画データの生成側と同じ値を使う）。
    private const double TickBandHeight = TimelineLayout.TickBandHeight;
    private const double ThumbnailBandTop = TimelineLayout.ThumbnailBandTop;
    private const double ThumbnailBandHeight = TimelineLayout.ThumbnailBandHeight;
    private const double ClipBandTop = TimelineLayout.ClipBandTop;
    private const double ClipBandHeight = TimelineLayout.ClipBandHeight;
    private const double WaveformBandTop = TimelineLayout.WaveformBandTop;
    private const double WaveformBandHeight = TimelineLayout.WaveformBandHeight;
    private const double ScoreBandTop = TimelineLayout.ScoreBandTop;
    private const double ScoreBandHeight = TimelineLayout.ScoreBandHeight;
    private const double HandleHitWidth = TimelineLayout.HandleHitWidth;

    // 未確認の提案クリップの斜線（本数固定。幅が変わっても要素は増やさない）。
    private const int HatchLineCount = 12;
    private const double HatchSpacingDip = 8;

    private readonly PreviewRectTracker _previewTracker = new();
    private readonly WindowCaptionController _caption = new();

    /// <summary>Desktop から受け取ったサービス一式（学習パネルの口を渡すためだけに保持する）。</summary>
    private readonly UiServices? _services;
    private TimelineSceneColors _sceneColors = TimelineSceneColors.Dark;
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
        MoveClip,
        CreateClip,
        ResizeTimeline,
    }

    private DragMode _dragMode = DragMode.None;
    private Guid _dragClipId;
    private double _dragStartDip;
    private double _dragStartSeconds;
    private double _dragCurrentSeconds;
    private double _dragBarX;
    private double _dragBarWidth;
    private double _resizeStartHeight;
    private double _resizeStartY;
    private FrameworkElement? _dragGuide;

    // タイムラインの子要素はキーで使い回す（スクロール・ズームで全消し＋全作成をしない）。
    private readonly Dictionary<string, FrameworkElement> _sceneElements = new(StringComparer.Ordinal);
    // タイムラインの帯（安全境界のサムネイル）。セルは差分で使い回し、画像だけ差し替える。
    private readonly Dictionary<string, long> _bandCellPts = new(StringComparer.Ordinal);
    private readonly Dictionary<long, List<Image>> _bandImagesByPts = new();
    private readonly Dictionary<long, BitmapImage> _bandBitmaps = new();
    private readonly Dictionary<string, SolidColorBrush> _brushCache = new(StringComparer.Ordinal);
    private IReadOnlyList<TimelineSceneItem> _sceneItems = Array.Empty<TimelineSceneItem>();
    private int _lastSceneCreated;
    private int _lastSceneUpdated;
    private int _lastSceneRemoved;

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
        // 学習パネルの口（Core の LearningPanelView）は ViewModel を経由せず UiServices から渡す。
        // 学習の判定は Core が持ち、画面は表示だけを担当する（§7.3）。
        _services = services;
    }

    public MainView(MainViewModel viewModel)
    {
        ViewModel = viewModel ?? throw new ArgumentNullException(nameof(viewModel));
        InitializeComponent();
        DataContext = ViewModel;

        ViewModel.TimelineChanged += OnTimelineChanged;
        ViewModel.PropertyChanged += OnViewModelPropertyChanged;
        ViewModel.HoverThumbnailChanged += OnHoverThumbnailChanged;
        ViewModel.BandThumbnailReady += OnBandThumbnailReady;

        AddHandler(KeyDownEvent, new KeyEventHandler(OnRootKeyDown), true);
        LayoutUpdated += OnLayoutUpdated;
        Drop += OnDrop;
        DragOver += OnDragOver;
        ViewModel.SaveRequested += OnSaveRequested;
    }

    public MainViewModel ViewModel { get; }

    /// <summary>ホストが入力を受け取る状態か（OS ダイアログからの復帰時などに参照）。</summary>
    public bool WantsKeyboardFocus => IsLoaded && !_disposed;

    // ---- 自前キャプション（ネイティブのタイトルバーを持たない） ----

    /// <summary>
    /// ウィンドウ操作の口を受け取る（Desktop の AppHost が MainView 生成後・Loaded 前に呼ぶ）。
    /// 最大化状態の変化はここで購読し、ボタンのアイコンとヘッダの角丸へ反映する。
    /// </summary>
    public void AttachWindowChrome(IWindowChromeHost host)
    {
        ArgumentNullException.ThrowIfNull(host);
        _caption.Changed -= OnCaptionChanged;
        _caption.Changed += OnCaptionChanged;
        _caption.Attach(host);
        UpdateWindowChromeVisuals();
    }

    private void OnCaptionChanged(object? sender, EventArgs e) => RunOnUiThread(UpdateWindowChromeVisuals);

    /// <summary>最大化中はヘッダの上角を角丸にしない（DWM が四角にするため）。</summary>
    private void UpdateWindowChromeVisuals()
    {
        var maximized = _caption.IsMaximized;
        if (CaptionMaximizeIcon is not null) CaptionMaximizeIcon.Glyph = maximized ? "\uE923" : "\uE922";
        if (CaptionMaximizeButton is not null)
        {
            ToolTipService.SetToolTip(CaptionMaximizeButton, maximized ? "元に戻す" : "最大化");
        }
        if (HeaderCard is not null)
        {
            HeaderCard.CornerRadius = maximized ? new CornerRadius(0, 0, 16, 16) : new CornerRadius(16);
        }
    }

    // ---- タイムラインの配色（面のランプ＋システムアクセント） ----

    private void OnActualThemeChanged(FrameworkElement sender, object args)
    {
        _sceneColors = ResolveSceneColors();
        RunOnUiThread(RebuildTimeline);
    }

    /// <summary>テーマの明暗から面のランプを選び、アクセントだけはシステムの値を使う。</summary>
    private TimelineSceneColors ResolveSceneColors()
    {
        var dark = ActualTheme != ElementTheme.Light;
        var colors = UiPalette.ForTimeline(dark, SystemAccentHex());
        _sceneColors = colors;
        return colors;
    }

    private static string? SystemAccentHex()
    {
        try
        {
            var accent = new UISettings().GetColorValue(UIColorType.Accent);
            return "#" + accent.A.ToString("X2") + accent.R.ToString("X2") + accent.G.ToString("X2") + accent.B.ToString("X2");
        }
        catch (Exception)
        {
            return null;
        }
    }

    private void OnCaptionMinimizeClicked(object sender, RoutedEventArgs e) => _caption.Minimize();

    private void OnCaptionMaximizeClicked(object sender, RoutedEventArgs e) => _caption.ToggleMaximize();

    private void OnCaptionCloseClicked(object sender, RoutedEventArgs e) => _caption.Close();

    /// <summary>ヘッダの空白部分を左ボタンで押したらウィンドウの移動を始める（ボタンの上では始めない）。</summary>
    private void OnHeaderPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        var properties = e.GetCurrentPoint(RootLayer).Properties;
        if (!properties.IsLeftButtonPressed) return;

        var interactive = IsInteractiveSource(e.OriginalSource as DependencyObject);
        if (_caption.TryBeginDrag(isLeftButton: true, isInteractiveControl: interactive)) e.Handled = true;
    }

    /// <summary>ヘッダのダブルタップで最大化/元に戻す（ボタンの上では何もしない）。</summary>
    private void OnHeaderDoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        var interactive = IsInteractiveSource(e.OriginalSource as DependencyObject);
        if (_caption.TryToggleMaximizeOnDoubleTap(interactive)) e.Handled = true;
    }

    /// <summary>押された要素が操作部品（ボタン・入力欄など）の中かどうか。ドラッグ開始の判定に使う。</summary>
    private static bool IsInteractiveSource(DependencyObject? source)
    {
        var current = source;
        while (current is not null)
        {
            if (current is ButtonBase or TextBox or PasswordBox or RichEditBox or AutoSuggestBox
                or ComboBox or CheckBox or RadioButton or Slider or ToggleSwitch or ScrollBar)
            {
                return true;
            }
            current = VisualTreeHelper.GetParent(current);
        }
        return false;
    }

    /// <summary>
    /// ホスト側の問題（元動画を読み取り専用で保持できなかった等）を通知帯へ出す。
    /// UI スレッド以外から呼ばれるので、配送は ViewModel 側で行う（<see cref="MainViewModel.ShowExternalProblem"/>）。
    /// </summary>
    public void ShowProblem(string title, string detail) => ViewModel.ShowExternalProblem(title, detail);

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
        ApplyBackdropFallback();
        _sceneColors = ResolveSceneColors();
        ActualThemeChanged += OnActualThemeChanged;

        // この画面の await 継続が必ず UI スレッドへ戻るようにする。
        // 無いと背景スレッドから XAML のバインディングを触り、RPC_E_WRONG_THREAD でプロセスが落ちる。
        EnsureDispatcherSynchronizationContext();
        var xamlRoot = XamlRoot;
        if (xamlRoot is not null) xamlRoot.Changed += OnXamlRootChanged;

        _ = ViewModel.InitializeAsync();
        _ = Focus(FocusState.Programmatic);
        UpdatePreviewSurface();
        RefreshLearningChip();
        AttachLearningServices();
        RebuildTimeline();
        ScrollQueueToCurrent();
    }

    /// <summary>
    /// ルートは透明にして Mica を活かす（Desktop が XAML Island に Mica を敷いている）。
    /// Mica が使えない環境では透明なままだと黒くなるため、直下の不透明な層を出す。
    /// 判定は Desktop と同じ <see cref="MicaController.IsSupported"/>（同一プロセスなので結果も同じ）。
    /// </summary>
    private void ApplyBackdropFallback()
    {
        var supported = false;
        try
        {
            supported = MicaController.IsSupported();
        }
        catch (Exception)
        {
            // 判定できない環境はフォールバック（不透明なテーマ背景）にする。
            supported = false;
        }

        FallbackBackground.Visibility = supported ? Visibility.Collapsed : Visibility.Visible;
        ApplyThemeOverride();
    }

    /// <summary>
    /// 検証用のテーマ切り替え（既定は OS のテーマに従う）。
    /// 環境変数 CLIPTRIM_UI_THEME=Light / Dark のときだけ、この画面のテーマを固定する。
    /// ライト/ダーク両方でコントラストを実測するために使う（製品の動作には影響しない）。
    /// </summary>
    private void ApplyThemeOverride()
    {
        var requested = Environment.GetEnvironmentVariable("CLIPTRIM_UI_THEME");
        // テーマ辞書はこの UserControl の Resources にあるため、切り替えも UserControl 自身に指定する。
        if (string.Equals(requested, "Light", StringComparison.OrdinalIgnoreCase))
        {
            RequestedTheme = ElementTheme.Light;
        }
        else if (string.Equals(requested, "Dark", StringComparison.OrdinalIgnoreCase))
        {
            RequestedTheme = ElementTheme.Dark;
        }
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
        ViewModel.BandThumbnailReady -= OnBandThumbnailReady;
        ViewModel.SaveRequested -= OnSaveRequested;
        _caption.Changed -= OnCaptionChanged;
        _caption.Detach();
        ActualThemeChanged -= OnActualThemeChanged;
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

    private void OnLayoutUpdated(object? sender, object e)
    {
        UpdatePreviewSurface();
        UpdateNarrowPanelMaxHeight();
    }

    // ---- 狭い幅の一覧の高さ（960×640 でも下のカードを押し出さない） ----

    // レイアウトの数値は LayoutMetrics.NarrowClipPanelHeightDip（最小ウィンドウでの取り分）に合わせる。
    private const double NarrowPanelMinHeightDip = 140;
    private const double NarrowPanelMaxHeightDip = 240;
    private const double NarrowPreviewReserveDip = 60;

    /// <summary>
    /// 狭い幅の一覧が取れる高さを、プレビュー行との取り分から逆算して上限へ反映する。
    /// プレビューへ常に <see cref="NarrowPreviewReserveDip"/> 残すので、最小ウィンドウ（960×640）では
    /// 上限が 140 に戻り、タイムラインと保存バーを押し出さない。高さに余裕があるときだけ
    /// 240 まで広げて、削除確認・保存結果・ヘルプを見やすくする。
    /// </summary>
    private void UpdateNarrowPanelMaxHeight()
    {
        if (_disposed || NarrowClipPanel is null || CenterRow is null) return;
        if (NarrowClipPanel.Visibility != Visibility.Visible) return;

        var room = NarrowClipPanel.ActualHeight + CenterRow.ActualHeight - NarrowPreviewReserveDip;
        var cap = Math.Clamp(room, NarrowPanelMinHeightDip, NarrowPanelMaxHeightDip);
        // 実測値の丸め誤差で毎レイアウト書き換わるのを防ぐ（LayoutUpdated の繰り返し発火対策）
        if (Math.Abs(NarrowClipPanel.MaxHeight - cap) > 1) NarrowClipPanel.MaxHeight = cap;
    }

    /// <summary>録画を切り替えたとき、キューが開いていれば現在の行が見える位置へスクロールする（補助）。</summary>
    private void ScrollQueueToCurrent()
    {
        _dispatcherQueue?.TryEnqueue(() =>
        {
            try
            {
                if (_disposed || QueueItemsControl is null || !ViewModel.IsQueuePanelVisible) return;
                var items = ViewModel.QueueItems;
                for (var i = 0; i < items.Count; i++)
                {
                    if (!items[i].IsCurrent) continue;
                    if (QueueItemsControl.ContainerFromIndex(i) is FrameworkElement container)
                    {
                        container.StartBringIntoView();
                    }
                    return;
                }
            }
            catch (Exception)
            {
                // 表示位置の補助なので、失敗しても操作を止めない。
            }
        });
    }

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
        var (targetWidth, targetHeight) = LayoutMetrics.FitPreview(PreviewArea.ActualWidth, PreviewArea.ActualHeight);
        if (targetWidth <= 0 || targetHeight <= 0) return;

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
        VirtualKey.J => UiKey.J,
        VirtualKey.K => UiKey.K,
        VirtualKey.L => UiKey.L,
        VirtualKey.T => UiKey.T,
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

    /// <summary>
    /// タイムラインを作り直す。毎回すべての子要素を作り直すのではなく、キーで要素を使い回し、
    /// 変わった属性だけを更新する（ui-spec §5。スクロール・ズーム・再生位置で全消ししない）。
    /// </summary>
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
            TimelineCanvas.Clip = new RectangleGeometry { Rect = new Rect(0, 0, width, height) };

            // 提案の表示（スコア帯・採用前の提案）も同じ経路で描く（docs/auto-cut-learning-plan.md §7.1）。
            var snapshot = ViewModel.Timeline.BuildSnapshot(
                width,
                height,
                ViewModel.ClipsState,
                ViewModel.ClipsState.TargetClipId,
                ViewModel.PlayheadPts,
                ViewModel.PendingSuggestions,
                ViewModel.SuggestionSegmentScores);
            var scene = TimelineSceneBuilder.Build(snapshot, ViewModel.ClipsState.Clips.Count == 0, ResolveSceneColors());
            ApplyScene(scene);
            RefreshBandImages();
            DrawHover(snapshot, width);
            DrawDragGuide();
        }
        finally
        {
            _isRebuildingTimeline = false;
            UpdateScrollBar();
        }
    }

    /// <summary>前回との差分だけを Canvas へ反映する。</summary>
    private void ApplyScene(TimelineScene scene)
    {
        var items = new List<TimelineSceneItem>(scene.Items.Count + 1);
        if (scene.EmptyHint is { } hint) items.Add(hint);
        items.AddRange(scene.Items);

        var change = TimelineSceneBuilder.Compare(_sceneItems, items);
        _lastSceneCreated = change.Created;
        _lastSceneUpdated = change.Updated;
        _lastSceneRemoved = change.Removed;

        foreach (var key in change.Remove)
        {
            if (_sceneElements.Remove(key, out var element)) TimelineCanvas.Children.Remove(element);
        }

        foreach (var item in change.Create)
        {
            var element = CreateSceneElement(item);
            if (element is null) continue;
            _sceneElements[item.Key] = element;
            TimelineCanvas.Children.Add(element);
            ApplySceneItem(element, item);
            if (item.Kind == TimelineSceneKind.Playhead) _playheadLine = element as Line;
        }

        foreach (var item in change.Update)
        {
            if (_sceneElements.TryGetValue(item.Key, out var element)) ApplySceneItem(element, item);
        }

        _sceneItems = items;
    }

    /// <summary>
    /// 未確認の提案クリップの見た目（面＋斜線＋破線の枠＋「提案 ?」）。
    /// 子の数と順序は変えない: [0]=面、[1..HatchLineCount]=斜線、次=破線の枠、最後=文字。
    /// </summary>
    private static Grid BuildPendingBarVisual()
    {
        var grid = new Grid();
        grid.Children.Add(new Border());
        for (var i = 0; i < HatchLineCount; i++)
        {
            grid.Children.Add(new Line { StrokeThickness = 1, IsHitTestVisible = false });
        }
        grid.Children.Add(new Rectangle
        {
            Fill = new SolidColorBrush(Colors.Transparent),
            RadiusX = 3,
            RadiusY = 3,
            StrokeDashArray = new DoubleCollection { 3, 3 },
            IsHitTestVisible = false,
        });
        grid.Children.Add(new TextBlock
        {
            FontSize = 12,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            IsHitTestVisible = false,
        });
        return grid;
    }

    private FrameworkElement? CreateSceneElement(TimelineSceneItem item)
    {
        var brush = Brush(item.ColorHex);
        FrameworkElement element = item.Kind switch
        {
            TimelineSceneKind.TickLine => new Line { Stroke = brush, StrokeThickness = item.Thickness },
            TimelineSceneKind.BoundaryMark => new Line { Stroke = brush, StrokeThickness = item.Thickness },
            TimelineSceneKind.BandSeparator => new Line { Stroke = brush, StrokeThickness = item.Thickness },
            TimelineSceneKind.Playhead => new Line { Stroke = brush, StrokeThickness = item.Thickness },
            TimelineSceneKind.TickLabel => new TextBlock { FontSize = 10, Opacity = item.Opacity },
            TimelineSceneKind.EmptyHint => new TextBlock
            {
                FontSize = item.Kind == TimelineSceneKind.EmptyHint && item.ZIndex > 0 ? 11 : 12,
                Opacity = item.Opacity,
                Foreground = brush,
            },
            // 帯のセルは面色（プレースホルダ）＋画像。画像は取得でき次第はめる。
            TimelineSceneKind.ThumbnailCell => new Border
            {
                Background = brush,
                Child = new Image { Stretch = Stretch.UniformToFill },
            },
            TimelineSceneKind.ClipBar => new Border { CornerRadius = new CornerRadius(3) },
            TimelineSceneKind.ClipHandle => new Border { CornerRadius = new CornerRadius(3) },
            TimelineSceneKind.Waveform => new Polyline { Stroke = brush, StrokeThickness = item.Thickness },
            // スコア帯: 濃淡だけの面（新しいアクセント色は使わない）。
            TimelineSceneKind.ScoreCell => new Border(),
            // 採用前の提案: 破線の輪郭だけ。
            TimelineSceneKind.SuggestionBar => new Rectangle
            {
                Fill = new SolidColorBrush(Colors.Transparent),
                RadiusX = 3,
                RadiusY = 3,
                StrokeDashArray = new DoubleCollection { 4, 3 },
            },
            // 未確認の提案クリップ: 面＋斜線＋破線＋「提案 ?」。子要素は固定数（差分更新を壊さない）。
            TimelineSceneKind.SuggestionPending => BuildPendingBarVisual(),
            // 確認済みの提案: 小さな「提案」印。
            TimelineSceneKind.SuggestionMark => new Border
            {
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(4, 0, 4, 0),
                Child = new TextBlock { FontSize = 12, Text = item.Text ?? "提案" },
            },
            _ => null!,
        };
        if (element is null) return null;
        Canvas.SetZIndex(element, item.ZIndex);
        return element;
    }

    private void ApplySceneItem(FrameworkElement element, TimelineSceneItem item)
    {
        var brush = Brush(item.ColorHex);
        switch (item.Kind)
        {
            case TimelineSceneKind.TickLine:
            case TimelineSceneKind.BoundaryMark:
            {
                var line = (Line)element;
                line.X1 = item.X;
                line.X2 = item.X;
                line.Y1 = item.Y;
                line.Y2 = item.Y + item.Height;
                line.Stroke = brush;
                return;
            }
            case TimelineSceneKind.BandSeparator:
            {
                var line = (Line)element;
                line.X1 = item.X;
                line.X2 = item.X + item.Width;
                line.Y1 = item.Y;
                line.Y2 = item.Y;
                line.Stroke = brush;
                return;
            }
            case TimelineSceneKind.Playhead:
            {
                var line = (Line)element;
                line.X1 = item.X;
                line.X2 = item.X;
                line.Y1 = item.Y;
                line.Y2 = item.Y + item.Height;
                line.Stroke = brush;
                return;
            }
            case TimelineSceneKind.TickLabel:
            {
                var text = (TextBlock)element;
                if (text.Text != item.Text) text.Text = item.Text ?? string.Empty;
                text.Foreground = brush;
                text.Opacity = item.Opacity;
                Canvas.SetLeft(text, item.X);
                Canvas.SetTop(text, item.Y);
                return;
            }
            case TimelineSceneKind.EmptyHint:
            {
                var text = (TextBlock)element;
                if (text.Text != item.Text) text.Text = item.Text ?? string.Empty;
                text.Foreground = brush;
                text.Opacity = item.Opacity;
                Canvas.SetLeft(text, item.X);
                Canvas.SetTop(text, item.Y);
                return;
            }
            case TimelineSceneKind.ThumbnailCell:
            {
                var cell = (Border)element;
                cell.Width = item.Width;
                cell.Height = item.Height;
                cell.Background = brush;
                cell.Opacity = item.Opacity;
                Canvas.SetLeft(cell, item.X);
                Canvas.SetTop(cell, item.Y);

                if (item.ImagePts is { } pts && cell.Child is Image image)
                {
                    var reused = _bandCellPts.TryGetValue(item.Key, out var current) && current == pts;
                    _bandCellPts[item.Key] = pts;
                    if (!reused)
                    {
                        // スクロールで別の境界のセルになった。キャッシュがあれば即、無ければ面色のまま取得を待つ。
                        if (_bandBitmaps.TryGetValue(pts, out var bitmap)) image.Source = bitmap;
                        else
                        {
                            image.Source = null;
                            _ = ApplyBandImageAsync(pts);
                        }
                    }
                }
                return;
            }
            case TimelineSceneKind.ClipBar:
            {
                var bar = (Border)element;
                bar.Width = item.Width;
                bar.Height = item.Height;
                bar.Background = brush;
                bar.Opacity = item.Opacity;
                bar.BorderThickness = new Thickness(item.Thickness);
                bar.BorderBrush = Brush(item.SecondaryColorHex);
                var label = item.Text ?? string.Empty;
                if (bar.Child is TextBlock existing)
                {
                    if (existing.Text != label) existing.Text = label;
                }
                else if (label.Length > 0)
                {
                    bar.Child = new TextBlock
                    {
                        Text = label,
                        FontSize = 11,
                        Foreground = new SolidColorBrush(Colors.White),
                        Margin = new Thickness(HandleHitWidth, 0, HandleHitWidth, 0),
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        VerticalAlignment = VerticalAlignment.Center,
                    };
                }
                Canvas.SetLeft(bar, item.X);
                Canvas.SetTop(bar, item.Y);
                return;
            }
            case TimelineSceneKind.ClipHandle:
            {
                var handle = (Border)element;
                handle.Width = item.Width;
                handle.Height = item.Height;
                handle.Background = brush;
                handle.BorderBrush = Brush(item.SecondaryColorHex);
                handle.BorderThickness = new Thickness(1);
                Canvas.SetLeft(handle, item.X);
                Canvas.SetTop(handle, item.Y);
                return;
            }
            case TimelineSceneKind.ScoreCell:
            {
                var cell = (Border)element;
                cell.Width = Math.Max(1, item.Width);
                cell.Height = item.Height;
                cell.Background = brush;
                cell.Opacity = item.Opacity;
                Canvas.SetLeft(cell, item.X);
                Canvas.SetTop(cell, item.Y);
                return;
            }
            case TimelineSceneKind.SuggestionBar:
            {
                // 採用前の提案: 破線の輪郭だけ（面は塗らない）。
                var outline = (Rectangle)element;
                outline.Width = Math.Max(2, item.Width);
                outline.Height = item.Height;
                outline.Stroke = brush;
                outline.StrokeThickness = item.Thickness;
                outline.Opacity = item.Opacity;
                Canvas.SetLeft(outline, item.X);
                Canvas.SetTop(outline, item.Y);
                return;
            }
            case TimelineSceneKind.SuggestionPending:
            {
                // 未確認の提案: 斜線の面＋破線の枠＋「提案 ?」。子は作り直さない。
                var bar = (Grid)element;
                var width = Math.Max(1, item.Width);
                var height = Math.Max(1, item.Height);
                bar.Width = width;
                bar.Height = height;
                bar.Clip = new RectangleGeometry { Rect = new Rect(0, 0, width, height) };
                Canvas.SetLeft(bar, item.X);
                Canvas.SetTop(bar, item.Y);

                var fill = (Border)bar.Children[0];
                fill.Background = brush;
                fill.Opacity = 0.12;

                for (var i = 0; i < HatchLineCount; i++)
                {
                    var line = (Line)bar.Children[1 + i];
                    var offset = i * HatchSpacingDip;
                    line.Stroke = brush;
                    line.Opacity = 0.45;
                    line.X1 = offset;
                    line.Y1 = height;
                    line.X2 = offset + height;
                    line.Y2 = 0;
                }

                var frame = (Rectangle)bar.Children[1 + HatchLineCount];
                frame.Stroke = Brush(item.SecondaryColorHex);
                frame.StrokeThickness = item.Thickness;

                var label = (TextBlock)bar.Children[2 + HatchLineCount];
                label.Foreground = brush;
                var text = item.Text ?? string.Empty;
                if (label.Text != text) label.Text = text;
                return;
            }
            case TimelineSceneKind.SuggestionMark:
            {
                var mark = (Border)element;
                mark.Width = item.Width;
                mark.Height = item.Height;
                mark.Background = Brush(item.SecondaryColorHex);
                mark.BorderThickness = new Thickness(1);
                mark.BorderBrush = brush;
                if (mark.Child is TextBlock label)
                {
                    label.Foreground = brush;
                    var text = item.Text ?? string.Empty;
                    if (label.Text != text) label.Text = text;
                }
                Canvas.SetLeft(mark, item.X);
                Canvas.SetTop(mark, item.Y);
                return;
            }
            case TimelineSceneKind.Waveform:
            {
                var polyline = (Polyline)element;
                polyline.Stroke = brush;
                var points = polyline.Points;
                var source = item.Points ?? Array.Empty<(double X, double Y)>();
                if (points.Count != source.Count)
                {
                    points.Clear();
                    foreach (var (x, y) in source) points.Add(new Point(x, y));
                }
                else
                {
                    for (var i = 0; i < source.Count; i++)
                    {
                        var point = points[i];
                        var (x, y) = source[i];
                        if (point.X != x) points[i] = new Point(x, point.Y);
                        if (point.Y != y) points[i] = new Point(points[i].X, y);
                    }
                }
                return;
            }
        }
    }

    /// <summary>色文字列のブラシをキャッシュする（要素ごとに new しない）。</summary>
    private SolidColorBrush Brush(string? hex)
    {
        var key = string.IsNullOrEmpty(hex) ? "#00000000" : hex;
        if (_brushCache.TryGetValue(key, out var cached)) return cached;
        var created = new SolidColorBrush(ParseColor(key));
        _brushCache[key] = created;
        return created;
    }

    /// <summary>直前の描画で作成・更新・削除した要素の数（実機での確認用）。</summary>
    public string TimelineSceneStats => "作成 " + _lastSceneCreated + " / 更新 " + _lastSceneUpdated + " / 削除 " + _lastSceneRemoved;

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

    // ---- タイムラインの帯（安全境界のサムネイル） ----

    /// <summary>
    /// 帯のセルと PTS の対応を組み直し、見えている範囲の画像をまとめて要求する。
    /// セル自体は差分適用で使い回し、画像だけを差し替える（スクロール中も作り直さない）。
    /// </summary>
    private void RefreshBandImages()
    {
        _bandImagesByPts.Clear();
        var ptsOrder = new List<long>();
        foreach (var item in _sceneItems)
        {
            if (item.Kind != TimelineSceneKind.ThumbnailCell || item.ImagePts is not { } pts) continue;
            if (!_sceneElements.TryGetValue(item.Key, out var element)) continue;
            if (element is not Border { Child: Image image }) continue;

            if (!_bandImagesByPts.TryGetValue(pts, out var images))
            {
                images = new List<Image>(1);
                _bandImagesByPts[pts] = images;
                ptsOrder.Add(pts);
            }
            images.Add(image);
        }

        // 可視範囲の分だけ低優先度で取得する（キャッシュ済みは何もしない）。
        if (ptsOrder.Count > 0) ViewModel.EnsureBandThumbnails(ptsOrder);
    }

    private void OnBandThumbnailReady(object? sender, long boundaryPts) =>
        RunOnUiThread(() => _ = ApplyBandImageAsync(boundaryPts));

    /// <summary>帯セルの画像を用意する。キャッシュに無ければ何もしない（面色のまま）。</summary>
    private async Task ApplyBandImageAsync(long boundaryPts)
    {
        if (_disposed) return;
        if (!ViewModel.TryGetBandThumbnail(boundaryPts, out var result) || result.IsEmpty) return;

        var bitmap = await Imaging.BgraBitmap.CreateAsync(result.BgraPixels, result.Width, result.Height);
        if (bitmap is null || _disposed) return;
        RunOnUiThread(() => ApplyBandBitmap(boundaryPts, bitmap));
    }

    private void ApplyBandBitmap(long boundaryPts, BitmapImage bitmap)
    {
        // 表示用のビットマップも上限を設ける（古いものは捨てる）。
        if (_bandBitmaps.Count > 200) _bandBitmaps.Clear();
        _bandBitmaps[boundaryPts] = bitmap;
        if (!_bandImagesByPts.TryGetValue(boundaryPts, out var images)) return;
        foreach (var image in images) image.Source = bitmap;
    }

    private void DrawDragGuide()
    {
        // ドラッグ中の目印はシーン管理の外にある。作り直す前に必ず外す（残骸を溜めない）。
        if (_dragGuide is not null)
        {
            TimelineCanvas.Children.Remove(_dragGuide);
            _dragGuide = null;
        }

        if (_dragMode is not (DragMode.MoveStart or DragMode.MoveEnd or DragMode.MoveClip or DragMode.CreateClip))
        {
            return;
        }

        var startXPixels = ViewModel.SecondsToTimelineX(_dragStartSeconds);
        var currentXPixels = ViewModel.SecondsToTimelineX(_dragCurrentSeconds);

        if (_dragMode is DragMode.CreateClip or DragMode.MoveClip)
        {
            var left = _dragMode == DragMode.MoveClip
                ? _dragBarX + (currentXPixels - startXPixels)
                : Math.Min(startXPixels, currentXPixels);
            var width = _dragMode == DragMode.MoveClip
                ? _dragBarWidth
                : Math.Abs(currentXPixels - startXPixels);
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
            case DragMode.MoveClip:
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
                if (bar.IsComplete)
                {
                    _dragMode = DragMode.MoveClip;
                    _dragClipId = bar.ClipId;
                    _dragStartDip = point.X;
                    _dragStartSeconds = ViewModel.TimelineXToSeconds(point.X);
                    _dragCurrentSeconds = _dragStartSeconds;
                    _dragBarX = bar.X;
                    _dragBarWidth = Math.Max(2, bar.Width);
                }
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

            case DragMode.MoveClip:
                if (Math.Abs(point.X - _dragStartDip) >= 3)
                {
                    var releaseSeconds = ViewModel.TimelineXToSeconds(point.X);
                    ViewModel.MoveClipBySeconds(_dragClipId, releaseSeconds - _dragStartSeconds);
                }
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
        else if (e.PropertyName is nameof(MainViewModel.HasLearningStatus) or nameof(MainViewModel.LearningLevel) or nameof(MainViewModel.LearningStatus))
        {
            RefreshLearningChip();
        }
        else if (e.PropertyName is nameof(MainViewModel.SuggestionSegmentScores)
            or nameof(MainViewModel.PendingSuggestions)
            or nameof(MainViewModel.PendingSuggestionCount)
            or nameof(MainViewModel.IsReviewMode))
        {
            // 提案の描画（スコア帯・提案バー）を作り直す。要素は差分で使い回す。
            RebuildTimeline();
        }
        else if (e.PropertyName is nameof(MainViewModel.RecordingPositionText)
            or nameof(MainViewModel.IsQueuePanelVisible))
        {
            // 開く録画が変わった・キューを開いたとき、現在の行が見える位置へ寄せる。
            ScrollQueueToCurrent();
        }
    }

    /// <summary>
    /// ヘッダーの学習チップ（docs/auto-cut-learning-plan.md §7.3）。
    /// 文言は <see cref="ClipTrim.Core.Abstractions.LearningStatus.Summary"/> をそのまま使う（「学習 12 本・提案」など）。
    /// </summary>
    private void RefreshLearningChip()
    {
        if (LearningChipText is null) return;
        var text = ViewModel.LearningStatus?.Summary ?? string.Empty;
        if (!string.Equals(LearningChipText.Text, text, StringComparison.Ordinal)) LearningChipText.Text = text;
    }

    private static Color ParseColor(string hex)
    {
        // 配色は 7 桁（RGB）と 8 桁（AARRGGBB）の両方を取れるようにする。
        // TimelineSceneColors の既定値は AARRGGBB、UiPalette は RGB。
        if (hex.Length == 9 && hex[0] == '#')
        {
            return Color.FromArgb(
                Convert.ToByte(hex.Substring(1, 2), 16),
                Convert.ToByte(hex.Substring(3, 2), 16),
                Convert.ToByte(hex.Substring(5, 2), 16),
                Convert.ToByte(hex.Substring(7, 2), 16));
        }
        if (hex.Length == 7 && hex[0] == '#')
        {
            var r = Convert.ToByte(hex.Substring(1, 2), 16);
            var g = Convert.ToByte(hex.Substring(3, 2), 16);
            var b = Convert.ToByte(hex.Substring(5, 2), 16);
            return Color.FromArgb(0xFF, r, g, b);
        }
        return Color.FromArgb(0xFF, 0x40, 0x80, 0xC0);
    }

    /// <summary>
    /// 学習パネルへ Core の口を渡す（§7.3）。口が無い環境ではパネルは ViewModel の
    /// <see cref="MainViewModel.LearningStatus"/> だけを使う。
    /// </summary>
    private void AttachLearningServices()
    {
        var provider = _services?.LearningPanel;
        var levels = _services?.AutomationLevels;
        var status = _services?.LearningStatus;

        if (LearningPanelRight is not null)
        {
            LearningPanelRight.Provider = provider;
            LearningPanelRight.Levels = levels;
            LearningPanelRight.Status = status;
        }

        if (LearningPanelNarrow is not null)
        {
            LearningPanelNarrow.Provider = provider;
            LearningPanelNarrow.Levels = levels;
            LearningPanelNarrow.Status = status;
        }
    }

    /// <summary>全件の確認が終わった（§7.2）。保存ボタンへフォーカスを移す。</summary>
    private void OnSaveRequested(object? sender, EventArgs e) =>
        RunOnUiThread(() => SaveButton?.Focus(FocusState.Programmatic));
}
