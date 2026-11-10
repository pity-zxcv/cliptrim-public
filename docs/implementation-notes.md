# 実装記録 — ClipTrim（無劣化クリップ編集）

最終更新: 2026-11-10 / 対象: このリポジトリの実装。設計は [design.md](design.md)・[technical-spec.md](technical-spec.md)・[ui-spec.md](ui-spec.md) を正本とする。
設計との差分・最適化の判断は [improvements.md](improvements.md) にまとめてある。

この文書は「何を実装し、何を実測で確認し、何が未達か」を設計文書から分離して記録する。
数値はすべて実測値で、推測にはその旨を書く。

## 1. 実装した構成

| プロジェクト | 内容 | 実測 |
| --- | --- | --- |
| `ClipTrim.Core` | 有理数時刻、安全境界、範囲編集（ui-spec §4.1/§4.3/§4.5）、ExportPlanBuilder、容量見積もり、保存名、検証レポート | 単体試験 150 件成功 |
| `ClipTrim.Media` | ffprobe 解析、パケット索引（CSV/並行取得/ディスクキャッシュ）、適格性判定、mpv JSON IPC、サムネイル（一括生成）、波形、録画フォルダー | 試験 77 件成功（実素材試験は `CLIPTRIM_MEDIA_TESTS=1`） |
| `ClipTrim.Media/Export` | FFmpeg CLI による保存（AAC priming 経路）、出力検証（payload 照合・時刻・境界復号・全復号）、強検証 | 試験 22 件（Integration）成功 |
| `ClipTrim.Storage` | 保存トランザクション、receipt、セッション、容量、キャッシュ、元動画削除、ログ回転、残骸検出、読み取り保持 | 試験 47 件成功 |
| `ClipTrim.Cli` | probe / index / export / verify のヘッドレス実行 | 実素材・合成素材で実測済み |
| `ClipTrim.WinUI` | 1 画面 UI（XAML + ViewModel）、キーボード、状態機械、最近使った動画、出力の再生 | ヘッドレス検証 26 項目成功 |
| `ClipTrim.Desktop` | Win32 ホスト + WinUI XAML Island + 動画用 HWND + mpv 起動 + 合成ルート + 起動時後片付け | 実機で保存まで通し確認済み |

ソリューションは `ClipTrim.slnx`（11 プロジェクト）。`dotnet build ClipTrim.slnx` は 0 警告 / 0 エラー。

## 2. 実行環境（実測）

| 項目 | 値 |
| --- | --- |
| OS | Windows 11 Pro 10.0.26300 x64 |
| .NET SDK | 10.0.403（リポジトリ内 `.dotnet/` にローカル導入。システムには未導入） |
| FFmpeg / ffprobe | 8.1.1-full_build-www.gyan.dev |
| mpv | 0.42.0（`C:\Program Files\MPV Player\mpv.exe`） |
| Windows App SDK | 1.8.260921001（NuGet、`dotnet build` でビルド可能） |
| 実素材 | `D:\obs\Replay 2026-11-07 15-13-25.mp4` 2,378,388,311 bytes / SHA-256 `157dc7e1…ffe5c9b6ffe3` |

## 3. 性能（実測の要約）

詳細と前後比較の条件は [improvements.md](improvements.md) §7 を参照。

| 対象 | 実測 |
| --- | --- |
| probe（解析のみ / ディスクキャッシュ） | 166 ms / 1.1 ms |
| 索引（コールド / 2 回目以降） | 425〜615 ms / 16〜130 ms |
| サムネイル 172 枚（一括 / キャッシュ） | 1,310 ms / 504 ms |
| 開く→最初のフレーム（アプリ） | 267〜412 ms |
| 開く→索引完成（アプリ・キャッシュ利用） | 371〜529 ms |
| 保存 + Standard 検証（11.5 秒クリップ・154 MB） | 1.9 秒（プロセス内計測）/ 3.2 秒（CLI の壁時計） |
| 保存後の Strong 検証（全復号を含む） | 7.6〜9.1 秒 |
| UI 入力（タイムライン操作・ホバー） | 描画データ生成 p95 0.27 ms・ホバーヒット 0.12 ms |
| 再生位置の UI 更新 | 60 Hz に間引き（通知 240 回/秒） |

再測定は `tools\measure.ps1`（ビルド・全テスト・CLI・アプリの数値を一括出力）。

## 4. P0-A（WinUI ＋ 再生）の実測

実機で成立した HWND ツリー（実行中アプリから列挙）:

```text
ClipTrim.MainWindow                                 1280x820
├─ ClipTrim.XamlHost (WS_CHILD)
│   └─ Microsoft.UI.Content.DesktopChildSiteBridge   ← WinUI 3 の描画
├─ ClipTrim.VideoHost (WS_CHILD)                     ← プレビュー矩形に追従
│   └─ class='mpv'（mpv が --wid で作成。同一矩形）
└─ ClipTrim.PreviewOverlay (WS_CHILD, layered alpha=1) ← 動画領域の入力受け皿
```

mpv を埋め込んで実素材を再生したときの JSON IPC 実測:

| 項目 | 実測値 |
| --- | --- |
| hwdec-current | `d3d11va`（RX 9070 XT） |
| video-params.pixelformat / hw-pixelformat | `d3d11` / `nv12` |
| 解像度 / fps | 2560x1440 / container-fps 240・estimated-vf-fps 240 |
| frame-drop-count（3 秒再生） | 0 |
| 位置 | time-pos が前進（8.79 秒） |

- XAML の描画と、別 HWND の mpv 描画が同時に見えることをピクセルサンプリングで確認した。
- 入力: 動画領域のクリック/ホイールはオーバーレイが受け、フォーカスを XAML へ戻す。
- 子プロセス: 自プロセスを Job Object（KILL_ON_JOB_CLOSE）へ入れ、親終了時に mpv を取り残さない。
- 落とし穴（実測）: オーバーレイは `WS_EX_LAYERED` + `SetLayeredWindowAttributes(alpha=1)` が
  正しく適用されないと映像を覆う。適用されない場合は映像が隠れるため、実装では設定を必須にしている。
- 障害からの復旧: `IPlaybackRecovery`（Core）を mpv 実装が満たし、`RestartAsync` /
  `RestartWithoutHardwareDecodeAsync`（GPU→CPU）を UI の通知帯から呼べる。

## 5. P0-B（無劣化保存）の実測

### 5.1 音声の直前 access unit（technical-spec §7-2）を含む経路

保存経路は「音声のみの MP4 を 1 度作る → 映像=元動画・音声=その MP4 の 2 入力で stream copy」。
MP4 の seek は映像キーフレーム索引で解決されるため、元動画から音声だけを先行シークすると余計な
パケットが入るが、音声のみの MP4 に切り出せば sample 単位で位置を合わせられる。

| 項目 | 実測値 |
| --- | --- |
| 出力 | 153,920,865 bytes（priming なし経路 +392 bytes） |
| 映像 | 2750 パケット（元 ordinal 2250..4999）size/SHA-256 全一致・PTS = 元 − 144000・不一致 0 |
| 音声 | 物理 539 パケット（ordinal 438..976）。提示は先行分を除く。size/SHA-256 全一致 |
| AAC | 先頭 PTS=−1488 / skip_samples=1488（priming 1024 + 先行 464）。提示原点 0、末尾追加 448 tick |
| 設定 | hev1/mp4a、2560x1440 yuv420p bt709 tv sar=1:1、48kHz/2ch、hvcC・esds 実バイト一致 |
| 境界 | 先頭キーフレーム・先頭単独復号 0 エラー・終端 176000 tick（Sout を含まない） |
| 検証 | Standard 13/13・Strong 14/14（全復号 0 エラー・2750 フレーム） |
| 所要 | 保存 + Standard 1.9 秒（priming 経路の増分は実測 +約 130 ms） |

priming を物理保持しない経路（出力 153,920,473 bytes・物理 538 パケット・先頭 PTS=−464）も
同じ検証器で合格する。計画が priming を要求して出力に無い場合は**不合格**（テストで固定）。

フォールバック（保存は失敗させない）: 音声の事前抽出に失敗 / 2 入力の保存が検証で不合格 /
元動画の編集情報が提示内容を変える（ffmpeg 生成の一般 MP4 など）→ 単一入力経路へ戻し、
その事実を `ExportClipResult.AudioPrimingMode`（used / fallback-single-input / not-requested）に残す。

### 5.2 アプリ経由（Desktop 実行、`--autotest`）

| 段階 | 実測 |
| --- | --- |
| 読み込み → 最初のフレーム | 267〜412 ms |
| 読み込み → 索引完成 | 371〜529 ms（索引キャッシュヒット時） |
| I/O でクリップ作成 | 11.5 秒 / 見積 158MB / 保存ボタン「1件を保存」 |
| 保存前の元動画指紋 | `157dc7e1…ffe5c9b6ffe3`（開いた直後に低優先度で先読み。保存時の待ち 0 ms） |
| 保存 + Standard 検証 | 1.94 秒・出力 153,920,865 bytes・13 チェック合格・priming=used |
| コミット | partial → 正式名 rename、receipt 保存（source パス付き） |
| 保存後の強検証 | 7.6 秒で完了・receipt を Strong へ更新→「準備完了」 |
| 保存結果の再生 | 出力ファイルを実際に開いて再生し、終了・「編集に戻る」で元動画と位置へ復帰 |

## 6. 試験

| プロジェクト | 件数 | 実行方法 |
| --- | --- | --- |
| `ClipTrim.Core.Tests` | 150 | `dotnet test` |
| `ClipTrim.Media.Tests` | 77 | `dotnet test`（実素材は `CLIPTRIM_MEDIA_TESTS=1`） |
| `ClipTrim.Storage.Tests` | 47 | `dotnet test` |
| `ClipTrim.IntegrationTests` | 22 | `CLIPTRIM_MEDIA_TESTS=1 dotnet test` |
| `ClipTrim.WinUI.UiHarness` | 29 | `dotnet run --project src/ClipTrim.WinUI/UiHarness` |

- Core は実素材の数値（time_base 1/15360、1 フレーム 64 tick、境界間隔 16000 tick、
  希望 10.20–20.10 秒 → 144000–320000 tick / 2750 フレーム / 音声 439..976 + priming 438）を合成索引で固定。
- Media は JSON / CSV 単一 / CSV 4 分割並行の索引が全パケットで一致すること、ディスクキャッシュの往復・破損、
  サムネイル一括（172 枚 ≤6 秒・実 PTS 一致）、波形の旧実装一致、IPlaybackRecovery を固定。
- Export は moov サンプル表経路と ffprobe 経路の一致、改変検出（4 点を 32KB 反転）、
  priming の有無の両経路、元動画削除の通しと負のケース（Standard のみ・出力改変・出力削除・ハードリンク）を固定。

## 7. 確定した内部契約

1. 境界: `Sin = max{k in K | k <= Rin}`、`Sout = min{k in K ∪ {videoEOF} | k >= Rout}`。映像は `Sin <= PTS < Sout`。
2. 出力時刻: 全トラック共通で `元の PTS - Sin`。トラックごとに 0 へ詰めない。
3. 出力 timescale: 映像と音声の time_base の LCM（本素材 1/384000）。
4. 音声: 区間と重なる完全な access unit に加え、直前 access unit を物理保持する（`ExportPlanOptions.IncludeAudioPriming`
   既定 true）。保持できない素材では単一入力経路へ戻し、経路を `ExportClipResult.AudioPrimingMode` に残す。
   どちらの経路も計画と出力が食い違えば検証で不合格になる。
5. 元ファイル指紋: `SourceIdentity.Sha256` は開いた直後は空。`SameContentAs` は両方計算済みのときだけ true。
   保存前に確定する（Desktop は開いた直後に低優先度で先読みし、サイズ・更新時刻の不変を確認して使う）。
6. 保存: 一意な `.cliptrim-partial.mp4` へ直書き → Standard 検証 → `FlushFileBuffers` → 上書きなし rename → receipt。
7. 元動画の削除: Strong 検証済みの receipt がある場合だけ可能。UI が組み立てた receipt は使わず、
   保存領域の receipt を読み直してから削除する。編集中は元動画を `FileAccess.Read` + `FileShare.Read` で保持し、
   他プロセスからの書き換え・削除を防ぐ（削除の直前に解放する）。
8. 索引: 内容が同一（volume + fileId + size + mtime + ツール同一性）と確認できた場合だけディスクキャッシュを使う。
   取得は CSV の 4 分割並行を既定とし、併合の検査が 1 つでも崩れたら単一パスへ戻す。

## 8. 見た目（UI デザイン）

WinUI の標準テーマ（ThemeResource）を正本に、余白の多いカード型レイアウトへ刷新した。トークンは
`src/ClipTrim.WinUI/Themes/ClipTrimTheme.xaml` に集約し、画面側はトークンだけを参照する。
さらに [unslop](https://github.com/heydamir/unslop)（Damir Sokolovsky, CC BY 4.0）の監査手法で 9 パスを適用した
（記録は [unslop-audit.md](unslop-audit.md)）。方向は「静か・厳密・速い」「暗い編集卓」「映像だけが色を持つ」。

| 項目 | 内容 |
| --- | --- |
| 背景 | XAML Island ホストの `DesktopWindowXamlSource.SystemBackdrop = MicaBackdrop(MicaKind.BaseAlt)`。XAML ルートは透明。未対応環境（`MicaController.IsSupported()=false`）ではルート直下の不透明フォールバック層を表示 |
| カード | 角丸 16、面のランプ色（ダーク #19191B / ライト #FFFFFF）+ 1px のハーフライン（文字色 8%）。**ダークは影なし**（面の段差で奥行き）、ライトのみ 1 層 2px の薄い影 |
| 角丸・余白 | 4px グリッドのみ。カード 16 / 内側 8（= 外側 − 余白）/ コントロール 8 / キーキャップ・バッジ 4–6。外周 16・カード間 12・カード内 16,12・行間 4/8/12 |
| 文字 | 12（メタ）/13（副次）/14（本文）/16（見出し）。ウェイト 400/500。数値は Consolas＋右揃え（m:ss.mmm / 2.38 GB / #1234） |
| ボタン | 通常・プライマリ（アクセント）・ゴースト・アイコン・小。ホバーは面の色変化のみ（140ms・拡大しない）・押下 0.98・無効 0.4 |
| アクセント | システムアクセントを **3 種類だけ**（プライマリボタン・再生位置・選択中クリップ）。選択は面の段差＋ハーフライン＋番号でも示し、色だけに頼らない |
| タイトルバー | **ネイティブのキャプションを廃止**。`AppWindowTitleBar.ExtendsContentIntoTitleBar=true` + `PreferredHeightOption=Collapsed` でキャプション帯の高さを 0 にし、ヘッダをウィンドウ最上部へ。右端に自前の最小化/最大化・元に戻す/閉じる（46×32、角丸6、閉じるはホバー #C42B1C）。ヘッダ空白のドラッグで移動（スナップ有効）、ダブルタップで最大化切替。リサイズ枠と角丸・影はプラットフォーム（DWM）が担当 |
| 詳細 | ショートカットはキーキャップ（角丸4・高さ20・行28）。ヘルプはキーキャップ 2 列。「対象」はキーキャップ風のモノ表記。 |
| 検証用 | `CLIPTRIM_UI_THEME=Light|Dark` でテーマを固定できる。`tools/lint-grid.ps1` が 4px グリッド・角丸・文字サイズ・禁則文言を機械検査する（**違反 0**） |

実測（実機、DPI 100%）:

| 項目 | 実測 |
| --- | --- |
| Mica 適用 | 起動ログ `backdrop: MicaBackdrop(BaseAlt) applied`（両テーマで確認） |
| ルート余白の Mica グラデーション | ダーク: 12 色・輝度 15〜32（幅 17） / ライト: 18 色・輝度 194〜232（幅 38） |
| 本文コントラスト比 | ダーク 6.58:1 / ライト 7.65:1（≥4.5:1） |
| プレビュー | カード内側の井戸に 428x241（16:9）で配置。mpv の HWND が同じ矩形（実測） |
| レイアウト | 960×640: 通常 422 / 一覧あり 572 / 通知+一覧 626 DIP（≤640）。820: プレビュー行 398 DIP |
| 回帰 | UiHarness 28 項目すべて成功（60Hz 間引き・差分描画・ホバー経路は不変）、全テスト 324 件成功 |
| スクリーンショット | `out/ui/chrome-dark.png` / `out/ui/chrome-light.png` / `out/ui/header-right-zoom.png`（`tools\inspect-ui.ps1` で再取得可能） |
| ネイティブ帯の除去 | WindowRect − ClientRect = 16×8 px（縦 8px は上下 4px ずつのリサイズ枠のみ。旧キャプション帯は約 31px） |
| キャプションボタン | ヘッダ右端に 3 つのグリフクラスタを検出（中心 x=1127 / 1175 / 1223、間隔 48 = 46px + 2px） |

## 9. 保存先の選択と記憶

| 項目 | 実装 |
| --- | --- |
| 既定の保存先 | 元動画と同じフォルダーの Clips（ui-spec §6） |
| 選択 | 保存バーの「変更」→ OS のフォルダー選択。**Win32 の IFileOpenDialog（FOS_PICKFOLDERS）** を使う |
| 記憶 | %LOCALAPPDATA%\ClipTrim\settings.json の LastOutputDirectory（端末内のみ・外部送信なし） |
| 起動時の決定 | 記憶したフォルダーが実在すればそれ、無ければ既定へフォールバック |
| 選択後 | 空き容量・書込可否を再評価し、通知帯に「保存先を変更しました」。書けない場合は理由を出す（勝手に戻さない） |
| 開く | 「フォルダーを開く」でエクスプローラー。保存結果の「フォルダーで表示」も同じ経路 |

実測した経緯と注意:

- WinRT の FolderPicker はこの XAML Island ホストで**ダイアログが表示されず、呼び出しも完了しない**
  （--pick-folder-test で、ウィンドウが作られず await が返らないことを確認）。
- クラシック COM に置き換えた結果、#32770 の「保存先のフォルダーを選択」ダイアログが表示され、
  キャンセルで null が返ることを実測。
- 実機の通し: settings.json に保存先を書いて起動 → 保存結果がそのフォルダーに出る（D:\obs\ClipsCustom）。
  実在しないフォルダーを記憶していた場合は既定の D:\obs\Clips に保存される。
- 保存先の変更に伴い、XAML トークン（CT.*）は **アプリケーション Resources に登録**する方式へ変更した。
  ClipCard のように単独で InitializeComponent するコントロールは親の Resources を見ないため、
  旧来の MainView へのマージだけでは ClipCard 生成時に XamlParseException になった（実測・修正済み）。

## 10. 既知の制約・未達

1. priming 経路は音声のみの MP4 を一時作成する（録画長に比例。実測: 179 秒で 3.7 MB / 抽出 182 ms）。
   1 時間の録画では約 75 MB。成功・失敗・キャンセルで必ず削除し、1 日より古い残骸は次回保存前に片づけるが、
   極端に長い録画では区間周辺だけを抽出する方式に変える余地がある。
2. 切れ目の聴感確認（AAC の立ち上がり）は未実施。実機再生での確認項目として残している。
3. `CodecConfigHash` は ffprobe から hvcC/esds の実バイトが取れないため代用値（codec_tag + profile +
   level + extradata_size）。実際の extradata バイトは出力検証側で MP4 から読んで比較している。
4. 検証の高速経路（moov サンプル表）は「編集情報が no-op の MP4」だけに使う。疑わしい場合は ffprobe 経路へ戻す
   （fail-closed）。一般の ffmpeg 生成 MP4 は遅い経路になる。
5. サムネイル帯は安全境界ごとの色分け表示で、実画像を帯に敷く表示は未実装（一覧カードとホバーは実画像）。
6. UI の見た目の最終調整（DPI 125/150/200%、混在 DPI、960×640 の詰まり）は数値検証のみで、
   実ウィンドウでの目視は未実施（Mica の見え方はデスクトップの壁紙にも依存する）。
   見た目の確認は `tools\inspect-ui.ps1` とスクリーンショット（out/ui/*.png）で行う。
7. 元動画の削除操作そのものは実素材では実行していない（実素材を失わないため）。強検証完了と削除可否までを実測し、
   削除は合成素材のコピーで試験している。
8. mpv のバージョン表示だけが `mpv=none` になることがある（起動・再生は成功する）。
9. 索引の更なる高速化は ffprobe が 2.38 GB を読む費用が下限（CSV 単一で 650〜700 ms）。これ以上は
   moov を自前解析する別方式が必要で、無劣化契約への影響が大きいため今回は見送った。

## 11. 再現手順

```powershell
# ビルド
$env:DOTNET_ROOT = (Resolve-Path .\.dotnet).Path
$env:PATH = "$env:DOTNET_ROOT;$env:PATH"
.\.dotnet\dotnet.exe build ClipTrim.slnx

# 実測（ビルド・全テスト・CLI・アプリの数値を一括出力）
.\tools\measure.ps1

# アプリ（既定: 空画面）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop

# アプリで指定の動画を開く
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>"

# 実装の結合確認（解析 → 索引 → mpv 埋め込み再生 → シーク）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --selftest "<動画パス>"

# 画面を動かして保存 → 強検証 → 出力の再生まで通す自動確認
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>" --autotest

# CLI
.\.dotnet\dotnet.exe run --project src\ClipTrim.Cli -- probe "<動画パス>" --no-sha256
.\.dotnet\dotnet.exe run --project src\ClipTrim.Cli -- export --source "<動画パス>" --out "<出力先>" --range 10.20-20.10
```

## 12. 次の段階

- P3: 障害試験の拡充（容量不足、長い日本語パス、強制終了、外付け切断）と、削除操作の実機確認、
  AAC 切れ目の聴感確認。
- P4: 固定バージョンの FFmpeg/mpv を同梱した x64 配布物（.NET / Windows App SDK を同梱）、
  クリーン環境での起動確認。
- UI: サムネイル帯への実画像表示、DPI 実機での目視調整。