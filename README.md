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

## 普段の起動

普段使う場合は、デスクトップまたはスタートメニューの **ClipTrim** をダブルクリックして起動する。
起動用EXEは `%LOCALAPPDATA%\Programs\ClipTrim\ClipTrim.Desktop.exe`。
.NET・Windows App SDK・再生/保存ツールを同梱しているため、起動時のビルドやSDK導入は不要。
起動中に更新した場合は新しい版を`versions`配下へ配置し、ショートカットを更新する。開いている旧版を終了し、デスクトップのClipTrimを開き直すと反映される。

開発中のコードを起動用アプリへ反映する場合:

```powershell
.\tools\publish-app.ps1
```

通常はEXEと依存ファイルをまとめたフォルダー形式で保存する。移動する場合はフォルダー全体を移動する。

別のPCへ配る zip を作る場合（固定バージョンの FFmpeg/mpv・.NET・Windows App SDK をすべて同梱）:

```powershell
.\tools\fetch-media-tools.ps1   # 固定版ツールの取得（初回のみ・SHA-256 検証済み）
.\tools\publish-app.ps1 -InstallDirectory out\dist\ClipTrim -NoShortcuts `
    -ZipPath out\dist\ClipTrim-win-x64.zip
```

zip を展開したフォルダーの `ClipTrim.Desktop.exe` で起動できる。利用者のPCに.NETや他のツールを入れる必要はない。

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

- ffmpeg / ffprobe 8.1.1 以上（保存と解析。配布物には 8.1.1 essentials_build を固定同梱）
- mpv 0.42 以上（D3D11VA での再生。配布物には 0.42.0 公式ビルドを固定同梱。
  `C:\Program Files\MPV Player` も探索する）

## ヘッドレス CLI

```powershell
cliptrim probe  "<動画>"
cliptrim index  "<動画>"
cliptrim export --source "<動画>" --out "<出力先>" --range 10.20-20.10
cliptrim verify "<plan.json>"
```

## 切り方の学習（M0〜M4）

録画の切り方を学習して、次回以降に保存範囲を提案する。学習データは
`%LOCALAPPDATA%\ClipTrim\learning\` に置く（`cache\` には置かない。容量上限で消えないように）。

- **記録**: 保存が全成功したときだけ、保存した範囲を正解ラベルとして記録する（ラベル付けの作業は要らない）。
  元動画を削除する前に特徴量を確定させるので、削除後も学習に使える。
- **学習**: 保存のたびに全データで学習をやり直す（増分学習はしない）。採否は
  CV のクリップ再現率で判定し、現行より 0.02 以上悪ければ据え置く。
- **提案**: 学習済みモデルがあれば、開いたときに保存範囲を提案する。提案は
  **プレビューを最後まで再生して承認するまで保存対象にならない**（`ExportableClipSelector` が止める）。
- **学習の失敗で編集・保存を止めない**（学習は fail-open）。モデルが無い時期は
  単純な規則で代用し、その旨を画面に出す。

学習の状態は CLI で確認できる:

```powershell
cliptrim learn status [--data-dir <dir>]    # 学習例・特徴・使用量
cliptrim learn import [--data-dir <dir>]    # 既存セッションと receipt から取り込み
cliptrim learn eval   [--data-dir <dir>]    # 交差検証を回し、基準と候補モデルごとの指標を出す
cliptrim learn suggest <動画> [--data-dir <dir>]  # 採用中モデルで提案を JSON で出す
```

**現状**: 学習の 1 周（記録 → 再学習 → モデル採用 → 提案）は動作し、
`tests/ClipTrim.IntegrationTests/LearningLoopTests.cs` で実証済み。
学習の質は合成データで計画書の目標を満たしている
（CV クリップ再現率 **0.915** / 適合率 0.962 / 境界誤差の中央値 0.00）。
**実素材での評価はまだ**（`cliptrim learn eval`。学習例が 3 本以上必要）。
詳細は [docs/auto-cut-learning-plan.md](docs/auto-cut-learning-plan.md) と
[docs/implementation-notes.md](docs/implementation-notes.md) を参照。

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
- カード: 角丸 16 DIP、面のランプ色 + 1px のハーフライン（文字色 8%）。
  ヘッダ／プレビュー／右パネル／再生バー／通知帯／タイムライン／保存バーの 7 枚。
- 余白: 4px のグリッドのみ（外周 16・カード間 12・カード内 16/12・行間 4/8/12）。
  角丸: カード 16・内側 8・コントロール 8・キーキャップ/バッジ 4–6（内側 = 外側 − 余白）。
- 面の色: ダークはグラファイトのランプ（#0F0F10 / #141415 / #19191B / #232325）、ライトは #F2F2F3 / #FAFAFA / #FFFFFF / #F4F4F5。
  **ダークは影を使わず面の段差とハーフライン**で奥行きを作り、ライトのみ小さく柔らかい影を落とす。
- アクセント: システムアクセントを 3 か所だけ（プライマリボタン・再生位置・選択中クリップ）。他はニュートラル。
- 文字: 12（メタ）/13（副次）/14（本文）/16（見出し）。ウェイト 400/500。数値はモノスペースで右揃え。
- ボタン: 角丸 8。ホバーは面と色の変化のみ（140ms、拡大しない）、押下は 0.98 の縮小。
- ショートカット表示はキーキャップ。選択状態は「面の段差＋ハイアライン＋番号」で示し、色だけに頼らない。
- テーマ: ライト/ダーク/ハイコントラストに追従。タイトルバーも OS のテーマに合わせる。
  検証用に `CLIPTRIM_UI_THEME=Light|Dark` で固定できる。

## 保存先

- 初期値は **元動画と同じフォルダーの Clips**。保存バーの「変更」で OS のフォルダー選択を開き、任意のフォルダーを選べる。
- 選んだ保存先は **%LOCALAPPDATA%\ClipTrim\settings.json に記憶**し、次回起動・別の録画でも同じ場所を使う
  （記憶したフォルダーが消えている場合は既定の「元動画フォルダー\Clips」へ戻る）。
- 保存先の空き容量・書き込み可否を表示し、足りなければ保存ボタンを無効にして理由を出す。
- 「フォルダーを開く」でエクスプローラーを開ける（保存結果の「フォルダーで表示」も同じ）。
- フォルダー選択は Win32 標準の IFileOpenDialog を使う。WinRT の FolderPicker は
  この XAML Island ホストでは表示されないことを実測したため採用しない。

## Rust 版（Windows x64）

開発の本流は Rust + GPUI 版。C# 版は差分試験の比較対象として残している。
配布フォルダーの `cliptrim-app.exe` を開き、OBS の録画フォルダーを選ぶ。
提案された範囲を確認再生し、必要なら端を調整する。全範囲の確認が終わると保存できる。
確認画面の「ごみ箱」は 1 回で Windows のごみ箱へ移動し、すぐ後なら「元に戻す」か Ctrl+Z で戻せる（従来の画面 `--look frost` では 2 回押し）。片付けでの完全削除には強検証と本人の確認が必要。
同名の新しい録画を保護するため、ごみ箱へ移す動画には拡張子の前に ` (ClipTrim-識別子)` が付く。
復元後はこの部分を外すと元の名前に戻せる。同名の録画がある場合は上書きしないこと。

```text
crates/
  cliptrim-core/     共有型: 有理数時刻（TimeBase/MediaTime）、パケット索引の要素、
                     安全境界、残す範囲（CutRange/ClipSet）、録画の実体キー
                     （SourceIdentity）、エラー型、C# と同じ形の serde
  cliptrim-media/    索引・波形・サムネイル・無劣化書き出し・検証
  cliptrim-storage/  セッション・保存記録・学習データ・元動画の削除
  cliptrim-pipeline/ 保存・検証サービスの組み立てと結合試験
  cliptrim-learn/    学習例の記録・提案
  cliptrim-cli/      cliptrim コマンド（probe/index/export/verify/learn）
  cliptrim-app/      GPUI アプリ・再生・確認・保存・片付け
```

### ビルド・実行（Rust 版）

ツールチェーンは `rust-toolchain.toml` で 1.98.1 / x86_64-pc-windows-msvc に固定してある
（rustup が自動で使う）。gpui / gpui-kit は prototypes/gpui と同じ版に固定。

```powershell
# 構造検査ツール（初回のみ）
cargo install deslop-please --version 0.3.0 --locked

# 品質ゲート（build -D warnings / clippy -D warnings / fmt --check / deslop-please / test）
powershell -File tools\rust-check.ps1

# 品質ゲートでビルドしたアプリ（合成データで試す場合は --fake を追加）
& "$env:LOCALAPPDATA\cargo-targets\cliptrim\debug\cliptrim-app.exe"

# CLI
& "$env:LOCALAPPDATA\cargo-targets\cliptrim\debug\cliptrim.exe" --help
```

リポジトリは OneDrive 配下にあるため、`CARGO_TARGET_DIR` が未設定なら
`tools\rust-check.ps1` は `%LOCALAPPDATA%\cargo-targets\cliptrim` を使う。
共有先を増やさないよう環境変数は上書きしない。
合成動画で保存から削除までの結合試験を行うには、固定版ツールを取得して
`$env:CLIPTRIM_MEDIA_TESTS = "1"` を設定してから品質ゲートを実行する。

### 配布物（Rust 版・R6a）

```powershell
.\tools\fetch-media-tools.ps1   # 固定版 FFmpeg/mpv の取得（初回のみ・SHA-256 検証済み）
.\tools\publish-rust.ps1 -ZipPath out\dist-rust\ClipTrim-rust-win-x64.zip
```

`out\dist-rust\ClipTrim\` に `cliptrim-app.exe`・`cliptrim.exe`（ヘッドレス CLI）・
VC ランタイム・`licenses\`・`build-info.json`・`はじめに.txt` を配置する。
再生は標準で alhazen を使い、FFmpeg は同梱しない。mpv を同梱する場合は
`publish-rust.ps1` に `-IncludeMpv` を指定する。利用時は `CLIPTRIM_PLAYER=mpv` で切り替える。
`CARGO_TARGET_DIR` と sccache の扱いは `tools\rust-check.ps1` と同じ。
C# 版の `publish-app.ps1` に相当し、.NET や SDK が無い環境でも動く自己完結の構成になる。

## 開発の原則

- 見た目は [unslop](https://github.com/heydamir/unslop)（Damir Sokolovsky, CC BY 4.0）の監査手法で点検する（[docs/unslop-audit.md](docs/unslop-audit.md)）。
  余白は 4px グリッド、面はニュートラル、アクセントは 3 か所、装飾より内容を優先する。
- 再エンコード禁止。通常保存は圧縮パケットのコピーだけで行う（`-c copy` 固定）。
- 境界は安全境界（映像の独立復号開始点）へ吸着させ、画面に表示した範囲＝保存される範囲にする。
- 外部プロセスの引数は `ProcessStartInfo.ArgumentList` で渡す（日本語・空白入りパス）。
- ffmpeg の終了コードだけで成功と判定せず、出力の全パケットを照合する。
- 検証を省略して元動画を削除できる状態にしない。
- 編集中は元動画を読み取り専用で保持し、他プロセスからの書き換え・削除を防ぐ（保存・削除の直前だけ解除する）。
- 索引・probe はディスクキャッシュ（内容が同一と確認できた場合だけ再利用）を使う。
- 最適化は「検証を弱める」方向では行わない。速くする変更は必ず検証器と試験で裏付ける。
