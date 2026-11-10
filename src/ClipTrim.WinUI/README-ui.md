# ClipTrim.WinUI（UI 層）

ui-spec.md v2 の1画面を WinUI 3 の UserControl として実装したもの。Window は作らず、Desktop の
XAML Island（DesktopWindowXamlSource）に載せる。映像は XAML で描画しない。

## ビルドと検証

~~~powershell
$env:DOTNET_ROOT = (Resolve-Path .\.dotnet).Path
$env:PATH = "$env:DOTNET_ROOT;$env:PATH"

# ライブラリ（XAML 含む）
.\.dotnet\dotnet.exe build src\ClipTrim.WinUI\ClipTrim.WinUI.csproj -v q --nologo

# ヘッドレス検証（WinUI を起動せず ViewModel 以下を実行）
.\.dotnet\dotnet.exe run --project src\ClipTrim.WinUI\UiHarness\UiHarness.csproj
~~~

直近の実測: ビルド 0 警告 / 0 エラー、ヘッドレス検証 14 項目すべて成功。

## Desktop ホストとの接続

~~~csharp
var view = new MainView(uiServices);     // UiServices は本番実装を差し込む
view.AttachPreviewSurface(previewHost);  // Loaded より前。IPreviewSurfaceHost はホストが実装
island.Content = view;
~~~

- MainView : UserControl, IAppShellView
  - AttachPreviewSurface(IPreviewSurfaceHost)
  - bool WantsKeyboardFocus { get; }
  - NotifyPreviewPointerPressed() / NotifyPreviewPointerWheel(int delta, bool control)
  - MainViewModel ViewModel { get; }
- プレビュー矩形は PreviewRectTracker で DIP→物理ピクセルへ変換し、変化したときだけ
  IPreviewSurfaceHost.SetPreviewRect を呼ぶ（左端・右端をそれぞれ丸めてから幅を取る）。
  映像 HWND の表示可否は動画を開いているかどうかに追従する。
- XAML メタデータプロバイダ: ClipTrim.WinUI.ClipTrim_WinUI_XamlTypeInfo.XamlMetaDataProvider
- XAML Island ではホスト側 App.xaml に XamlControlsResources のマージが必要。

## 構成

| パス | 内容 |
| --- | --- |
| Views/MainView.xaml(.cs) | 1画面レイアウト、キー処理、プレビュー矩形通知、タイムライン描画 |
| Views/ClipCard.xaml(.cs) | 一覧カード（先頭/末尾サムネイル、境界の◀▶、名前変更） |
| ViewModels/MainViewModel.cs | 画面状態（ui-spec §8）、全コマンド、保存・削除・自動保存 |
| ViewModels/ClipItemViewModel.cs | 一覧カードの表示値（編集の正本は Core の CutRange） |
| Editing/ | IEditSession と CoreEditSession（Core の ClipListEditor へ委譲） |
| Input/ | UiKey・KeyChord・ShortcutTable（ui-spec §10 の表と入力欄/部品の優先規則） |
| Timeline/ | TimelineMetrics（目盛り・拡大・追従）と TimelineModel（描画データ） |
| Notifications/ | 通知帯3種の状態（操作結果4秒 / 継続する問題 / 保存失敗は右パネル） |
| Rules/・Screens/ | 保存・削除の可否と理由、画面状態の列挙 |
| Formatting/ | m:ss.mmm、#frame、容量（design.md の表記に合わせ 10^9 基準） |
| Hosting/ | IUiDispatcher、PreviewRectTracker |
| Imaging/ | BGRA → 32bit BMP → BitmapImage（WinUI 3 では IBuffer のストリーム拡張が無いため） |
| Services/ | Fake 実装一式と UiServices（CreateFake() で単体起動可） |
| UiHarness/ | 上記のヘッドレス検証。本体のコンパイル対象からは除外している |

## Fake で動かしている範囲（実装が入ったら差し替える）

IMediaProbe / IPacketIndexer / IPlaybackController / IThumbnailService / IWaveformService /
IRecordingFolderService / IExportService / IStorageService / ISessionStore /
ISourceDeletionService / ISourceRemovalService / IFileDialogService。

- 数値は実素材の実測値（2560×1440 / 240fps / 42,976 パケット / 172 安全境界 / AAC-LC 48kHz）に合わせている。
- Fake は元動画を読み書きしない。保存結果の「再生」は元動画の区間再生で代用している。
- 保存計画の組み立て（FakeExportPlanFactory）は検証用の簡易版。本番は Export 側の計画ビルダーを使う。

## 未実装・未確認

- 実際の Desktop 上での表示確認（レイアウトの微調整、DPI、狭い幅での見え方）。
- 実サービス結線後の再生・保存の実測（UI 側の準備は完了している）。
- Core 側の不具合: ApplyIn→ApplyOut の I/O 経路で既存クリップと完全一致する範囲が作れる
  （ui-spec §4.5「完全重複は作成時に止める」）。UI 側では二重判定せず Core に委ねている。
