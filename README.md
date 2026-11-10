# ClipTrim（仮称）

OBS の録画 MP4 から必要な場面だけを残し、**再エンコードせずに**圧縮パケットをそのままコピーして
別の MP4 として保存する Windows アプリ。UI は WinUI 3 / C# / .NET 10 / x64。

設計は以下を正本とする（食い違う場合は詳細仕様が優先）。

- [docs/design.md](docs/design.md) — 設計案 v3（要件・保存方式・範囲仕様・構成・受け入れ基準）
- [docs/technical-spec.md](docs/technical-spec.md) — 内部契約・保存検証・P0 の合格条件
- [docs/ui-spec.md](docs/ui-spec.md) — 画面・操作・状態・キーボードの詳細

実装状況と実測値は [docs/implementation-notes.md](docs/implementation-notes.md) を参照。

## 構成

```text
src/
  ClipTrim.Core/       境界計算、有理数時刻、範囲編集、ExportPlan、検証レポート、UI 向け抽象
  ClipTrim.Media/      ffprobe 解析、パケット索引、適格性、mpv JSON IPC、サムネイル、波形
  ClipTrim.Media/Export/  FFmpeg CLI による保存、出力検証（パケット照合・境界復号・全復号）
  ClipTrim.Storage/    保存トランザクション、receipt、セッション、容量、キャッシュ
  ClipTrim.Cli/        ヘッドレス検証用 CLI（cliptrim.exe）
  ClipTrim.WinUI/      1 画面 UI（XAML + ViewModel）。Window は作らない
  ClipTrim.Desktop/    Win32 ホスト。XAML Island と動画用 HWND を並べる
tests/
  ClipTrim.Core.Tests/       境界計算・範囲編集・命名・容量の単体試験
  ClipTrim.Media.Tests/      解析・索引・IPC の試験（実素材系は CLIPTRIM_MEDIA_TESTS=1 で有効）
  ClipTrim.Storage.Tests/    保存トランザクション・receipt・セッションの試験
  ClipTrim.IntegrationTests/ 実素材/合成素材による保存契約の試験
```

## ビルド

このリポジトリは .NET 10 SDK を `.dotnet/` にローカル導入して動かす（システムには入れない）。

```powershell
# 初回のみ: SDK を .dotnet へ導入
.\tools\install-dotnet.ps1

# ビルド
$env:DOTNET_ROOT = (Resolve-Path .\.dotnet).Path
$env:PATH = "$env:DOTNET_ROOT;$env:PATH"
.\.dotnet\dotnet.exe build ClipTrim.slnx
```

## 実行

```powershell
# 空画面で起動
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop

# 指定の動画を開いて起動
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>"

# 実装の結合確認（解析 → 索引 → mpv 埋め込み再生）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --selftest "<動画パス>"

# 画面を動かして保存まで通す自動確認（開発用）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>" --autotest
```

必要なツール（同梱物を優先、無ければ PATH / 既知のインストール先を探索する）:

- ffmpeg / ffprobe 8.1.1 以上（保存と解析）
- mpv 0.42 以上（D3D11VA での再生。`C:\Program Files\MPV Player` も探索する）

## ヘッドレス CLI

```powershell
cliptrim probe  "<動画>"
cliptrim index  "<動画>"
cliptrim export --source "<動画>" --out "<出力先>" --range 10.20-20.10
cliptrim verify "<plan.json>"
```

## 性能（実測値）

実素材 `D:\obs\Replay 2026-11-07 15-13-25.mp4`（2.38 GB / HEVC 2560x1440 240fps / AAC）での実測:

| 対象 | 実測 |
| --- | --- |
| probe（解析のみ / キャッシュ） | 166 ms / 1.1 ms |
| 索引（コールド / 2回目以降） | 425〜615 ms / 16〜130 ms |
| サムネイル（安全境界 172 枚 / キャッシュ時） | 1,310 ms / 504 ms |
| 開く→最初のフレーム（アプリ） | 267〜412 ms |
| 開く→索引完成（アプリ・索引キャッシュ利用） | 371〜529 ms |
| 保存 + Standard 検証（10.20〜20.10 秒の 1 クリップ / AAC priming あり） | 1.9 s（出力 153,920,865 bytes） |
| 保存後の Strong 検証（全復号を含む） | 7.6〜9.1 s |
| 起動→ウィンドウ表示 | 約 300 ms |
| 再生位置の UI 更新 | 60 Hz に間引き（240 回/秒 → 65 回/秒） |

再測定は `tools\measure.ps1` で行う（ビルド・全テスト・CLI・アプリの数値をまとめて出力）。

## 見た目

Windows 11 の Mica を活かした、余白の多いカード型レイアウト。

- 背景: XAML Island ホストの `DesktopWindowXamlSource.SystemBackdrop` に `MicaBackdrop`（`MicaKind.BaseAlt`）を設定。
  XAML のルートは透明で、余白部分に Mica が出る（未対応環境では不透明なテーマ背景へ自動フォールバック）。
- タイトルバー: **ネイティブのキャプションを持たない**（`ExtendsContentIntoTitleBar` + `PreferredHeightOption=Collapsed`）。
  画面最上部のヘッダがそのままウィンドウのキャプションになり、右端に自前の最小化・最大化/元に戻す・閉じるボタン（46×32）を置く。
  ヘッダの空白をドラッグするとウィンドウが動き（画面端スナップも効く）、ダブルタップで最大化/復元。
  ウィンドウのリサイズ枠はプラットフォームが持つ。角丸は DWM（`DWMWCP_ROUND`）、影は DWM の枠が担当。
- カード: 角丸 16 DIP、半透明のレイヤー背景 + 1px の枠 + 軽い影（背後に半透明の角丸 2 層）。
  ヘッダ／プレビュー／右パネル／再生バー／通知帯／タイムライン／保存バーの 7 枚。
- 角丸: カード 16・内側 12・ボタン 9・バッジ 6。余白: 外周 10・カード間 10・カード内 18/16。
- アクセント: システムアクセント（選択中クリップ・再生位置・プライマリボタン・フォーカス枠）。
- ボタン: 角丸。ホバーで軽く拡大（1.03 / 140ms）と色変化、押下 0.985、無効は不透明度 0.4。
- テーマ: ライト/ダーク/ハイコントラストに追従。タイトルバーも OS のテーマに合わせる。
  検証用に `CLIPTRIM_UI_THEME=Light|Dark` で固定できる。

## 開発の原則

- 再エンコード禁止。通常保存は圧縮パケットのコピーだけで行う（`-c copy` 固定）。
- 境界は安全境界（映像の独立復号開始点）へ吸着させ、画面に表示した範囲＝保存される範囲にする。
- 外部プロセスの引数は `ProcessStartInfo.ArgumentList` で渡す（日本語・空白入りパス）。
- ffmpeg の終了コードだけで成功と判定せず、出力の全パケットを照合する。
- 検証を省略して元動画を削除できる状態にしない。
- 編集中は元動画を読み取り専用で保持し、他プロセスからの書き換え・削除を防ぐ（保存・削除の直前だけ解除する）。
- 索引・probe はディスクキャッシュ（内容が同一と確認できた場合だけ再利用）を使う。
- 最適化は「検証を弱める」方向では行わない。速くする変更は必ず検証器と試験で裏付ける。