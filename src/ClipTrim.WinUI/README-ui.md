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

直近の実測: ビルド 0 警告 / 0 エラー、ヘッドレス検証 26 項目すべて成功（うち性能測定 6 項目）。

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
| Views/MainView.xaml(.cs) | 1画面レイアウト、キー処理、プレビュー矩形通知、タイムライン描画（要素をキーで使い回す） |
| Views/ClipCard.xaml(.cs) | 一覧カード（先頭/末尾サムネイル、境界の◀▶、名前変更） |
| ViewModels/MainViewModel.cs | 画面状態（ui-spec §8）、全コマンド、保存・削除・自動保存 |
| ViewModels/ClipItemViewModel.cs | 一覧カードの表示値（編集の正本は Core の CutRange） |
| ViewModels/Session/EditingSessionCoordinator.cs | セッションの自動保存（500ms デバウンス）・切替前の flush・終了時 flush・復元（内容同一のときだけ）。世代番号で古い保存/復元を捨てる。MainViewModel は ISessionStateTarget として状態の組み立てと適用だけを持つ |
| ViewModels/Playback/OutputPlaybackCoordinator.cs | 保存結果の「再生」（出力ファイルを開く）・元動画と位置への復元・出力の存在/変更検査（ui-spec §5・§9）。MainViewModel は IOutputPlaybackTarget として位置・通知・コマンド状態を提供する |
| ViewModels/Thumbnails/ThumbnailCoordinator.cs | クリップ先頭/末尾・ホバー・先回り（バッチ優先）・キャッシュ上限・世代番号による古い応答の破棄・波形。MainViewModel は IThumbnailTarget として対象と適用先を提供する |
| Editing/ | IEditSession と CoreEditSession（Core の ClipListEditor へ委譲） |
| Input/ | UiKey・KeyChord・ShortcutTable（ui-spec §10 の表と入力欄/部品の優先規則） |
| Timeline/ | TimelineMetrics（目盛り・拡大・追従）、TimelineModel（描画データ）、TimelineScene（描画要素と差分） |
| Notifications/ | 通知帯3種の状態（操作結果4秒 / 継続する問題 / 保存失敗は右パネル） |
| Rules/・Screens/ | 保存・削除の可否と理由、画面状態の列挙 |
| Formatting/ | m:ss.mmm、#frame、容量（design.md の表記に合わせ 10^9 基準） |
| Hosting/ | IUiDispatcher、PreviewRectTracker、LayoutMetrics（960/1120 DIP の境界）、UiPerfCounters |
| Imaging/ | BGRA → 32bit BMP → BitmapImage（WinUI 3 では IBuffer のストリーム拡張が無いため） |
| Services/ | Fake 実装一式と UiServices（CreateFake() で単体起動可。バッチ取得は ThumbnailBatch に差し込む） |
| UiHarness/ | 上記のヘッドレス検証。本体のコンパイル対象からは除外している |

## Fake で動かしている範囲（実装が入ったら差し替える）

IMediaProbe / IPacketIndexer / IPlaybackController / IThumbnailService / IWaveformService /
IRecordingFolderService / IExportService / IStorageService / ISessionStore /
ISourceDeletionService / ISourceRemovalService / IFileDialogService。

- 数値は実素材の実測値（2560×1440 / 240fps / 42,976 パケット / 172 安全境界 / AAC-LC 48kHz）に合わせている。
- Fake は元動画を読み書きしない。保存結果の「再生」は、実装（103行目参照）では実際の出力ファイルを開く。
  Fake の出力は実在しないため、検証では UiServices.OutputFileExists を差し替えて実在扱いにする。
- 保存計画の組み立て（FakeExportPlanFactory）は検証用の簡易版。本番は Export 側の計画ビルダーを使う。

## 性能（最適化フェーズの実測）

測定はいずれもヘッドレス（`dotnet run --project src\ClipTrim.WinUI\UiHarness`）で、
同じ条件の前後比較。待ち時間は実測に合わせて Fake に与える
（probe 88ms / mpv の起動＋最初のフレーム 400ms / 索引 1026ms）。

| 対象 | 変更前 | 変更後 | 測り方 |
| --- | --- | --- | --- |
| 開く→最初のフレーム | 489ms | 487ms（同条件） | playback の StateChanged が Paused/Playing になった時刻 |
| 開く→索引完成 | 1505ms | 1504ms | IsIndexing が true→false になった時刻 |
| **開く→再生操作が有効** | **1505ms** | **487ms** | CanPlay が true になった時刻。索引の完成を待たない（ui-spec §3-3） |
| 位置通知 240回/秒 → UI の適用回数 | 240 | 65〜68（60Hz） | PropertyChanged(PositionText) の回数 |
| 位置更新の PropertyChanged/秒 | 1920 | 220 | 全プロパティの PropertyChanged 回数 |
| 位置更新の割り当て/秒 | 206.9 KB | 66〜67 KB | GC.GetTotalAllocatedBytes(precise)。先回り取得が落ち着いてから測定 |
| 停止時の最終位置の反映 | 0.0ms | 0.0ms | 一時停止→StateChanged で即時反映（間引きの取りこぼし無し） |
| シーク後 0.3 秒以内の追従 | — | 0.1ms | 一時停止中の SeekAsync から PlayheadPts が一致するまで |
| タイムライン要素の作成/破棄（パン1フレーム） | 322 / 322 | 0 / 0 | TimelineScene の差分（作成・更新・削除の件数） |
| タイムライン要素の作成/破棄（拡大・縮小） | 322 / 322 | 平均 33 / 31 | 同上（220 回の往復の合計） |
| タイムラインの描画データ生成 p95 | 0.13ms | 0.27ms | BuildSnapshot + TimelineScene + 差分の 220 回。要素を作らない分を差し引いても 1 フレーム 16.7ms に対し十分小さい |
| ホバー（キャッシュミス） | 16.3ms | 15.7ms | UpdateHover から HoverThumbnailChanged まで（うちサムネイル生成 12ms） |
| ホバー（キャッシュヒット） | 0.09ms | 0.14ms | 同上（同期で反映） |
| 先回りサムネイル 1画面分 40 枚 | 単発 487ms | バッチ 66ms / 索引完成後の先回り完了 151ms | Fake の待ち時間は実測比（単発 12ms/枚 ≒ 実測 150ms、バッチ 1.5ms/枚 ≒ 実測約 19ms） |

- `Timeline/TimelineScene.cs`: 描画要素をキー付きの値として作り、
  View は前回との差分だけを作成・更新・削除する。スクロール・ズームで `Children.Clear()` をしない。
- 色ブラシは色文字列ごとにキャッシュする（要素ごとに `new SolidColorBrush` しない）。
- 再生位置の更新は 60Hz に間引き、停止・コマ送り・シーク・状態変化では間引かずに反映する。
  間引いて残った値は状態変化と 250ms の通知タイマーで必ず反映する（最終値を落とさない）。
- ホバーは世代番号で古い応答を捨て、キャッシュは 96 枚を上限に古い順に捨てる。
  見えている範囲の安全境界（`IThumbnailBatchService` があれば最大 40 枚）を先回りして作る。

## 追加した機能と Desktop からの配線

| 機能 | 入口 | Desktop 側の配線 |
| --- | --- | --- |
| 保存結果の「再生」で実際の出力を開く（ui-spec §5） | `MainViewModel.PlayOutput` → `IPlaybackController.LoadAsync(出力, 0, paused:false)` | なし（`UiServices.OutputFileExists` の既定は File.Exists） |
| 出力の確認再生から元動画へ戻る | `RestoreSourcePlaybackCommand`、出力の再生終了時・「編集に戻る」で自動 | なし |
| 出力が消えた/変わった | 通知帯「保存したクリップを再確認してください」＋元動画削除を停止 | なし |
| GPU再生の失敗 →「CPUで再生」「再試行」（ui-spec §9） | `PlayWithCpuCommand` / `RetryPlaybackCommand`、`ClipTrim.Core.Abstractions.IPlaybackRecovery` | Media の `MpvPlaybackController` が `IPlaybackRecovery` を実装（未実装なら LoadAsync で読み直す経路に退避） |
| 最近使った動画（最大10件・起動時一覧） | `RecentVideos` / `OpenRecentCommand`、起動時と開くたびに更新 | なし（`ISessionStore.LoadRecentAsync` を使う。端末内のみ） |
| ホストからの問題通知 | `MainView.ShowProblem`（`IExternalNoticeSink`）→ `MainViewModel.ShowExternalProblem` | `(_view as IExternalNoticeSink)?.ShowProblem(...)` |
| 起動時の未完成出力の案内（technical-spec §8） | `SetResidualOutputs(paths, totalBytes)` ＋ `ResidualCleanupHandler` ＋通知帯の「整理する」 | 例: `vm.SetResidualOutputs(report.Residuals のパス, 合計 bytes);` と `vm.ResidualCleanupHandler = (paths, ct) => StartupMaintenance.CleanupResidualsAsync(paths, null, ct) を bool へ変換;` |
| タイムラインのサムネイルをまとめて先回り取得 | `UiServices.ThumbnailBatch`（`IThumbnailBatchService?`） | `Services = Services with { ThumbnailBatch = thumbnailService as IThumbnailBatchService };`（null なら従来経路） |

- 未完成出力の整理は、利用者が通知帯の「整理する」を押したときだけ実行する。案内を出しただけでは
  ファイルを触らない。ハンドラ未設定の画面では何もしない（勝手に消さない）。
- 元動画の読み取り保持（SourceFileLeaseManager）は Desktop 側の責務。UI は「保持したから書き換えられない」
  という断定表示をしない（ネットワーク共有・exFAT では弱い）。

## 見た目（モダンなデザインへの刷新）

方針: 背景は Mica を活かして透明、その上に角丸カードを浮かべる。影は弱く、境界線は細く、
アクセントはシステムアクセント。色はテーマ辞書、数値（角丸・余白・文字）はトークンに集約する。

### トークン（`Themes/ClipTrimTheme.xaml`）

| 種類 | 内容 |
| --- | --- |
| 色（テーマ辞書） | `CT.ShadowBrush`（ライト #14000000 / ダーク #59000000）、`CT.ShadowBrushSoft`、`CT.PreviewWellBrush`、`CT.InnerPanelBrush`、`CT.ButtonHoverBrush`、`CT.ButtonPressedBrush`、`CT.WindowEdgeBrush`（HighContrast では透明）。その他の色は WinUI の `LayerFillColorDefaultBrush` `CardStrokeColorDefaultBrush` `TextFillColorPrimary/SecondaryBrush` `AccentFillColorDefaultBrush` `SystemFillColorCritical/CautionBrush` を使う（ハードコードしない）。 |
| 角丸 | カード 16 / カード内パネル 12 / ボタン 9（大きいボタン 10）/ バッジ 6 |
| 余白 | ウィンドウ外周 10 / カード間 10 / カード内 18,16（帶は 16,10）/ 行間 8〜10 |
| 文字 | Title 15 SemiBold / SectionTitle 13 SemiBold（CharacterSpacing 10）/ Body 12 / BodyStrong 12 SemiBold / Caption 11（Secondary）/ 数値は Consolas 12。行間 16〜22 |
| ボタン | CT.Button（控えめ）/ CT.ButtonPrimary（アクセント・保存）/ CT.ButtonIcon（38×38）/ CT.ButtonIconAccent（42×42・再生）/ CT.ButtonSmall / CT.ButtonGhost。共通テンプレートで角丸・ホバー 1.03（140ms）・押下 0.985・無効は不透明度 0.4 |
| カード | `views:CardSurface`（ContentControl）。既定スタイルで角丸 16・1px 枠・`LayerFillColorDefaultBrush`。影はカード背後に半透明の角丸を 2 層（`Translation="0,3,0"` と `"0,7,0"`）置く方式で、ThemeShadow の対応状況に依存せず、影の層は `IsHitTestVisible=False` |

### 画面構成（MainView.xaml）

- ルート `RootLayer` は `Background="Transparent"`。直下に不透明なフォールバック層（`FallbackBackground`）を置き、
  起動時に `MicaController.IsSupported()` が false のときだけ表示する（Desktop の `IslandHost` と同じ判定）。
- 7 つのカード: ヘッダ / プレビュー + 右パネル / 再生バー / 通知帯（2 種） / タイムライン / 狭い幅の一覧 / 保存バー。
- プレビューはカード内の「井戸」（角丸 10）に placeholder を置く。placeholder 自体は角丸にしない
  （mpv の HWND は矩形のため）。矩形は従来どおり DIP→物理ピクセルへ変換して Desktop へ渡す。
- タイムラインはカードの内側。Canvas の座標系は変えていない（余白は Canvas の外側のカードに付ける）。
  つまみ 6 + キャンバス 144 + スクロールバー 14 = 旧 172 DIP と同じ帯の高さ。
- 選択中のクリップはアクセントの枠 + 「対象」バッジ、ホバーではアクセントの縁を 150ms でフェード
  （`ClipCard.xaml.cs` の `AnimateHoverRing`）。色だけで区別しない原則は維持。

### 自前キャプション（ネイティブのタイトルバーを消したあとのウィンドウ操作）

Desktop は AppWindowTitleBar の `ExtendsContentIntoTitleBar = true` + `PreferredHeightOption = Collapsed`
でネイティブのキャプション帯を消している（リサイズ枠だけプラットフォームが持つ）。UI 側はヘッダを
そのままウィンドウのキャプションにする。

- `MainView.AttachWindowChrome(IWindowChromeHost)`: Desktop の AppHost が MainView 生成後・Loaded 前に呼ぶ。
  `Hosting/WindowCaptionController` が `IWindowChromeHost` を保持し、`StateChanged` を購読して
  最大化状態を UI に反映する（最大化ボタンのアイコン E922/E923、ツールチップ、ヘッダの角丸）。
- ヘッダは上端に密着（ルートの余白は上下左右 10 のうち上だけ 0）。通常は上角も含めて角丸 16、
  最大化時は上角 0（DWM が四角になるため）。下と左右は 10 のまま。
- ヘッダ右端に 46×32・角丸 6 のキャプションボタン: 最小化 `E921` / 最大化・元に戻す `E922`・`E923` /
  閉じる `E8BB`（Segoe Fluent Icons）。ホバーは半透明の背景（`CT.ButtonHoverBrush`）、
  閉じるだけ `CT.CloseHoverBrush`（#C42B1C）に変わる。テンプレートは `CT.CaptionButtonTemplate` /
  `CT.CaptionCloseTemplate`、スタイルは `CT.CaptionButton` / `CT.CaptionCloseButton`。
- 操作: ヘッダの空白部分を左ボタンで押すと `BeginDragMove()`（システムの移動ループ＝スナップ有効）、
  ダブルタップで `ToggleMaximize()`。ボタン・入力欄の上（`ButtonBase/TextBox/ComboBox/CheckBox/
  Slider/ToggleSwitch/ScrollBar` など）では開始しない。最小化 / 最大化 / 閉じるは各ボタンから呼ぶ。
- 検証（UiHarness 27 項目目）: Fake の `IWindowChromeHost` を渡し、最小化・最大化・閉じるが
  それぞれ 1 回ずつ呼ばれること、空白ドラッグで `BeginDragMove` が呼ばれボタン上では呼ばれないこと、
  ダブルタップで `ToggleMaximize` が呼ばれること、未接続・切断後は何もしないことを実測している。

### 検証

- ビルド 0 警告 / 0 エラー、UiHarness 26 項目すべて成功。
- 起動ログ: `backdrop: MicaBackdrop(BaseAlt) applied`。
- レイアウト（`LayoutMetrics` の数値。UiHarness で検証）:
  通常 422 DIP / 狭い幅の一覧あり 572 / 通知帯 + 一覧 626（最小 640）→ はみ出さない。
  プレビュー行は 640 で 68（狭い幅 + 一覧）〜232、820 で 398。プレビューは 16:9 を保ち領域に収まる。
  1120 DIP で右パネルを出し、プレビュー幅 770 DIP を確保。960 DIP では畳んで 940 DIP。
- 画素サンプリング（`out/ui/*.png`。商品のウィンドウを最前面にしてクライアント領域を取得）:
  - カード面の代表色: ダーク (21,21,23)・ライト (231,231,231) で、いずれも面内の色数 1（文字が読める程度に不透明）。
  - 文字のコントラスト比: ダーク 6.58:1 / ライト 7.65:1（≥ 4.5）。
  - 外周の帯: ダーク top 12 色 / left 45 色、ライト top 4 色 / left 12 色（単色ではない = Mica のグラデーション）。
- 検証用に環境変数 `CLIPTRIM_UI_THEME=Light|Dark` でこの画面のテーマを固定できる（既定は OS に従う）。

### unslop 9 パス適用（見た目と文言の整理）

監査と方向は docs/unslop-audit.md を正本とする。適用後の状態:

| パス | 適用内容 |
| --- | --- |
| 1 Spacing | ルート 16,0,16,16 / カード間 12 / 列間 12 / カード内 16,12（帯は 12,8）/ 行間 4・8・12 / スクロールバー 12 / つまみ 8。10・14・18 は廃止 |
| 2 Color | 面のランプ（ダーク: deepest #0F0F10 / page #141415 / card #19191B / raised #232325、ライト: #F2F2F3 / #FAFAFA / #FFFFFF / #F4F4F5）、ハーフライン = 文字色 8%。ダークは影なし（CT.CardShadowBrush = Transparent）、ライトは 1 層 2px の薄い影 |
| 3 Icons | ヘッダの前後録画は E76B / E76C ＋ ラベル、ヘルプは E897、クリップの境界微調整も E76B / E76C。本文アイコンは 16 |
| 4 Copy | プレビュー空表示の内部事情（HWND / XAML）を削除し「動画を開いて、残す範囲を選びます」＋主ボタン＋ Ctrl+O のキーキャップ。空レーンは「ここをドラッグ、または I / O で開始・終了」。時刻は m:ss.mmm、容量は 2.38 GB の 1 形式、フレームは #1234 |
| 5 Type | 12（メタ）/13（副次）/14（本文）/16（見出し）。数値は Consolas ＋右揃え |
| 6 Layout | ヘッダ高さ 56（上12＋内容32＋下12）でファイル名16＋情報13 の 2 行。右パネルは 16,12、一覧は 12 間隔 |
| 7 Details | 入れ子角丸は外側16・余白16→内側8、井戸8、カード内パネル8。キーキャップ（角丸4・高さ20・モノ12・raised・hairline）を追加し、空表示と空レーンのヒントで使用。「対象」はアクセントをやめキーキャップ風のモノ表記に |
| 8 Visuals | プレビューは黒ベタ（井戸 = deepest）＋映像のみ。装飾を追加しない |
| 9 Motion | ホバーは面の色変化のみ・拡大を廃止、押下 0.98、遷移 140ms（CubicEase / KeySpline 相当） |

- アクセント（システムアクセント）は 3 種類のみ: プライマリボタン / 再生位置 / 選択中クリップ。選択は面の段差＋ハーフライン＋番号でも分かるようにする。
- タイムラインの配色は View がテーマから TimelineSceneColors として渡す（Hosting/UiPalette.cs とテーマ辞書は同じ値）。
- OS 標準の窓操作だけ 10px のグリフを許容（キャプションボタンは 44×32 にして 4px グリッドへ）。
### ヘルプ（ショートカット一覧）のキーキャップ

- `ViewModels/HelpShortcuts.cs`: 1 行 = キー（左・キーキャップ）＋説明（右）。キーキャップの幅は
  44（単キー: I O / ← → / Esc / S / Z / Enter / [ ] / ? F1 など）、88（修飾キー・長い表記: Space /
  Shift+Enter / Ctrl+Z Y / Ctrl+Enter / PageUp Down / F2 Delete / Home End）、120（Ctrl+PageUp Down）の
  3 段階で、左端が揃う。行の高さ 28・行間 4（上下 2 のマージン）。
- 表示形式だけの変更で、ショートカットは減らしていない（19 行。キー表の全項目を網羅）。
- UiHarness に「ヘルプ: キーキャップ一覧がキー表を網羅し、幅が 4 の倍数で揃っている」を追加（28 項目）。
### 保存先の選択と記憶（フォルダー選択）

WinRT の FolderPicker がこの Win32 ホストでダイアログを出さないため、Desktop はクラシック COM の
IFileOpenDialog を使う。UI 側は次の配線だけを持つ。

- `UiServices.Settings`（`IAppSettingsStore?`）と `UiServices.Shell`（`IShellService?`）を init で追加
  （Fake は `FakeAppSettingsStore` / `FakeShellService`。null でも動く）。
- 保存先の決め方（`MainViewModel.ResolveOutputDirectory`）:
  1. `Settings.LastOutputDirectory` が実在するフォルダーならそれを使う（明示した保存先を維持）
  2. 無ければ `Storage.GetDefaultOutputDirectory(sourcePath)`＝元動画のフォルダー\Clips
  - 録画を切り替えても、明示した保存先は維持する（開くたびにリセットしない）。
- 「変更」: 選ばれたフォルダーを採用して設定へ保存（SetLastOutputDirectory + SaveAsync）し、
  空き容量・書込可否を再評価。成功は「保存先を変更しました: <パス>」、実在しない/書けない場合は
  プロブレム通知にして理由を出し、**既定へは勝手に戻さない**（保存先未設定・見つからないときは
  「フォルダーを開く」を無効化）。記憶した保存先が実在しない場合は、次に開いたときに既定へ戻る。
- 「フォルダーを開く」（`OpenOutputFolderCommand`）: `IShellService.OpenInExplorer` を 1 回呼ぶ。
  シェルが無い環境では「この環境ではフォルダーを開けません」を通知するだけ（落ちない）。
  保存結果の「フォルダーで表示」も同じシェルサービスを通す。
- UiHarness: 「保存先: 既定・記憶・見つからない場合の尊重・フォルダーを開く」を追加（29 項目）。
### 再生の失敗（IPC の再接続上限）と復旧導線

- 再生が Failed になったときの通知帯: 起動時の失敗は「GPU再生を開始できませんでした」、
  再生中に止まった場合（IPC の再接続上限など）は「再生を続けられませんでした」。
  詳細に理由（`UiServices.PlaybackFailureMessage` 経由で読む LastFailureMessage）と次にやることを出す。
- 同じ内容の失敗が続いたときは通知を作り直さない（重複表示しない）。
- 「CPU で再生」（RestartWithoutHardwareDecodeAsync）と「再試行」（RestartAsync）は復旧中に無効化し、
  成功したら失敗の通知を消す。復旧しても編集状態は破棄しない。
- Desktop 側の配線: `UiServices` を作るときに `PlaybackFailureMessage = () => playback.LastFailureMessage` を渡す。
  渡さない場合は定型文だけを出す（Failed だけでも動く）。

### タイムラインのサムネイル帯（実画像）

- `TimelineScene` の帯セル（`TimelineSceneKind.ThumbnailCell`）は `ImagePts`（安全境界の PTS）を持つ。
  View はセルを内側に `Image` を持つ `Border` にし、取得できるまでは面色のプレースホルダを出す。
- 画像は `ThumbnailCoordinator` の共有キャッシュ（上限 96 枚）から引く。キャッシュヒットは同期的に即表示し、
  ミスは可視範囲の PTS をまとめて低優先度で要求（`EnsureBandThumbnails` → `RequestBand`）して、
  届いた分だけセルを差し替える（`BandThumbnailReady`）。
- バッチ実装（`IThumbnailBatchService`）があれば可視範囲を 1 回にまとめる。スクロール・ズームのたびに
  世代を進め、古い応答は捨てる。セルの要素は差分適用で使い回す（作り直さない）。
- 表示はセル幅×帯高に縮小してアスペクト比を保つ（`UniformToFill` で埋め、はみ出す分は切り取る）。
## 未実装・未確認

- 実際の Desktop 上での目視確認（レイアウトの微調整、狭い幅での見え方）。DPI と 960/1120 DIP の
  境界は `Hosting/LayoutMetrics.cs` と `PreviewRectTracker` の数値検証までで、実ウィンドウでの目視は未完了。
- タイムラインのサムネイル帯は、安全境界ごとの色分け（実画像ではない）のまま。実画像の帯表示は未実装。
- バッチのサムネイル生成は `IThumbnailBatchService` の実装（perfmedia）待ち。実装が入れば
  `UiServices.ThumbnailBatch` に差し込むだけで先回り取得がまとめて動く（未実装の間は 1 枚ずつ）。
- 実サービス結線後の再生・保存の実測（UI 側の準備は完了している）。
- Core 側の不具合: ApplyIn→ApplyOut の I/O 経路で既存クリップと完全一致する範囲が作れる
  （ui-spec §4.5「完全重複は作成時に止める」）。UI 側では二重判定せず Core に委ねている。
