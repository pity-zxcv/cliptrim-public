# ClipTrim

OBS や AMD Radeon ReLive などで録画した MP4 から必要な場面だけを切り出し、**再エンコードせずに無劣化で保存**する Windows (x64) 向けローカル専用デスクトップアプリです。Rust と [GPUI](https://www.gpui.rs/) で実装されています。

使い込むほど端末内で利用者の切り取り方の癖を学習し、録画を開いた時点でトリム範囲を自動提案します。

![合成データを表示したダークモードの確認画面](crates/cliptrim-app/screenshots/review-dark.png)

<details>
<summary>ライトモードのスクリーンショット</summary>

![合成データを表示したライトモードの確認画面](crates/cliptrim-app/screenshots/review-light.png)

</details>

---

## 主な特徴

- **完全無劣化・高速な書き出し**
  - 映像の安全境界（独立復号開始点）へ自動吸着し、圧縮パケットをそのままコピーして MP4 を書き出します。
  - 画面に表示した範囲と実際に保存される範囲が一致し、書き出し後に出力パケットの検証を行います。
- **端末内での自動トリム学習（Auto-Cut Learning）**
  - 保存に成功した範囲を自動で学習データ（`%LOCALAPPDATA%\ClipTrim\learning\`）として蓄積し、外部への送信は一切行いません。
  - 位置の癖（Layer A）・L2 正則化ロジスティック回帰（Layer B-1）・2 次勾配ブースティング木（Layer B-2）・Platt 確率較正・Viterbi 復号を組み合わせ、録画単位の交差検証（LOO-CV）でモデルを自動選択します。
  - 学習・提案はすべて **fail-open** 設計のため、特徴抽出や推論が失敗しても編集・保存は止まりません。
- **安全を最優先した確認・片付けフロー**
  - 自動提案された範囲は、最後まで確認再生して承認するまで保存できません。
  - 確認画面の「ごみ箱」は 1 クリックで Windows のごみ箱へ移動でき、直後なら `Ctrl+Z` で元に戻せます（同名ファイル上書き防止の識別子付き）。
  - 元動画の完全削除は、出力の強検証の成功とユーザー自身の明示的な確認の両方が揃うまで実行できません。
- **ネイティブ再生と軽快な UI（Rust + GPUI）**
  - 標準再生エンジンとして `alhazen` を内蔵（`CLIPTRIM_PLAYER=mpv` で mpv への切り替えも可能）。
  - ライト / ダークテーマに対応し、録画一覧の先読みやキャッシュにより軽快に動作します。

---

## 動作環境

- **OS**: Windows 10 / 11 (x64)
- **ツールチェーン**: Rust（`rust-toolchain.toml` に記載のバージョンを `rustup` が自動選択します）
- **ビルド**には Visual Studio Build Tools の「C++ によるデスクトップ開発」、x64 MSVC、Windows SDK が必要です。
- **対応する録画**は MP4 の HEVC Main（hev1 / hvc1）または H.264（avc1、Baseline / Constrained Baseline / Main / High）で、8bit 4:2:0、B フレームなし、音声は AAC-LC が対象です。フレーム間隔が変わっても、時刻と各フレームの長さが連続する録画は元の間隔を保ちます。録画ソフトや設定によっては保存できません。
- HEVC の通常の再生とカット保存には FFmpeg や mpv の追加インストールは不要です。**H.264 の保存時の復号検証には FFmpeg が必要**です。ffmpeg と ffprobe を PATH に追加してください。全テストには FFmpeg / ffprobe、mpv、一部の試験には対応 GPU や実素材が必要です。

---

## クイックスタート（ビルド・起動）

```powershell
git clone https://github.com/pity-zxcv/cliptrim-public.git
cd cliptrim-public

# アプリだけを試す場合
cargo run --locked -p cliptrim-app -- --fake
```

実際の録画を開く場合は `--fake` を外します。開発用の全体検証には次の準備も必要です。

```powershell
# テスト用の FFmpeg / ffprobe と mpv を取得（ハッシュ照合あり）
powershell -File tools\fetch-media-tools.ps1

# 構造検査ツール（初回のみ）
cargo install deslop-please --version 0.3.0 --locked

# ビルド・Clippy・書式・構造検査・全テストを一括実行
powershell -File tools\rust-check.ps1
```

ビルド完了後、アプリと CLI を起動できます（`tools\rust-check.ps1` は `CARGO_TARGET_DIR` 未設定時に `%LOCALAPPDATA%\cargo-targets\cliptrim` へ出力します）：

```powershell
# アプリを起動（録画ファイル無しで UI を試す場合は --fake を追加）
& "$env:LOCALAPPDATA\cargo-targets\cliptrim\debug\cliptrim-app.exe"

# ヘッドレス CLI
& "$env:LOCALAPPDATA\cargo-targets\cliptrim\debug\cliptrim.exe" --help
```

### 配布用パッケージ（自己完結 zip）の作成

```powershell
# リリースビルドと zip 出力（既定では mpv を含みません）
.\tools\publish-rust.ps1 -ZipPath out\dist-rust\ClipTrim-rust-win-x64.zip
```

---

## 基本的な使い方

1. `cliptrim-app.exe` を起動し、録画フォルダーを選択します。
2. リストから録画を開き、提案範囲（または末尾 30 秒 / 60 秒プリセット）を確認再生します。必要に応じて開始・終了位置をタイムライン上で調整します。
3. 確認が終わったら `Enter`（または「保存して次へ」）で無劣化保存します。
4. 不要な元動画は確認画面の「ごみ箱」から移動（`Ctrl+Z` で復元可）するか、強検証後の片付け画面から削除できます。

---

## ハイライト解析の参照音（任意）

通常のトリムと自動学習には参照音は不要です。ハイライト解析では、参照音がなくても画面のイベントと音の特徴から候補を探します。波形照合を併用するには、利用権のある手元の録画から効果音が始まる時刻を秒で指定します。

```powershell
# 例。スロット 0 は命中音、1〜15 はキル確認音
.\hl-audio-template.exe ".\sample.mp4" 12.340 0
.\hl-audio-template.exe ".\sample.mp4" 24.510 1
```

登録ツールは指定区間の音声を 48 kHz モノラルで `%LOCALAPPDATA%\ClipTrim\audio-templates\` に保存します。命中音は 180 ms、キル確認音は 250 ms です。既存ファイルは上書きしません。変更後はアプリを再起動してください。参照音の有無や内容によって検出結果が変わります。

参照音の保存先は絶対パスの環境変数 `CLIPTRIM_AUDIO_TEMPLATES` で変更できます。参照音や実録画をリポジトリに追加したり配布物に含めたりしないでください。

## ヘッドレス CLI（`cliptrim`）

解析・無劣化書き出し・検証・学習モデルの評価は CLI からも実行できます。
書き出し計画を控える場合は `--plan-out` に未使用の `.json` ファイル名を指定してください。既存のファイルは上書きしません。

```powershell
cliptrim probe  "<動画パス>"
cliptrim index  "<動画パス>"
cliptrim export --source "<動画パス>" --out "<出力先>" --range 10.20-20.10
cliptrim verify "<plan.json>"

# 学習データの確認・再学習・交差検証・推論
cliptrim learn status  [--data-dir <dir>]
cliptrim learn train   [--data-dir <dir>]
cliptrim learn eval    [--data-dir <dir>]
cliptrim learn suggest "<動画パス>" [--data-dir <dir>]
cliptrim learn metrics [--data-dir <dir>]
```

---

## ワークスペース構成

```text
crates/
  cliptrim-core/          有理数時刻、安全境界、カット範囲、保存計画、学習モデル本体（Layer A / B-1 / B-2 / Platt / Viterbi）
  cliptrim-media/         MP4 ネイティブ解析・索引、音声特徴抽出（symphonia / FFmpeg）、サムネイル、波形、無劣化書き出し・検証
  cliptrim-storage/       原子的 JSON 永続化、セッション、レシート、学習ストア、検証済み削除
  cliptrim-learn/         学習データ収集、バックグラウンド再学習、推論キャッシュ、自動化レベル管理
  cliptrim-pipeline/      保存・検証パイプラインの組み立てと結合テスト
  cliptrim-cli/           ヘッドレス CLI（cliptrim）
  cliptrim-app/           GPUI デスクトップアプリ（再生・確認・保存・片付け）
  cliptrim-test-support/  テスト補助ユーティリティ
  hl-editlist/            ハイライト編集リストのモデル・検証
  hl-render/              GPU 合成・スマートレンダリング
  hl-analysis/            ハイライト解析
  hl-mcp/                 ハイライト編集向け MCP サーバー
  hl-app/                 GPUI ハイライトエディタ
  hl-phase0/              レンダリング検証用プロトタイプ
vendor/                   GPUI 向け最小パッチ（需要駆動 vsync・backdrop-filter・DXGI scanout）
tools/                    品質ゲート（rust-check.ps1）・配布ビルド（publish-rust.ps1）等
docs/                     設計書・仕様書・監査記録
```

---

## 設計ドキュメント

- [docs/design.md](docs/design.md) — 全体設計・要件・保存方式
- [docs/technical-spec.md](docs/technical-spec.md) — 内部契約・保存検証
- [docs/ui-spec.md](docs/ui-spec.md) — 画面・操作・キーボード仕様
- [docs/auto-cut-learning-plan.md](docs/auto-cut-learning-plan.md) — 自動カット学習の設計
- [docs/rust-rewrite-plan.md](docs/rust-rewrite-plan.md) — Rust + GPUI 版の構成計画
- [vendor/README.md](vendor/README.md) — `vendor/gpui-pre*` パッチの詳細

---

## ライセンス

- ClipTrim の独自コードには [MIT License](LICENSE) が適用されます。外部ライブラリや利用者が用意した映像・音声の権利はそれぞれの権利者に帰属します。
- 本プロジェクトは Riot Games による承認、提供、後援を受けていません。VALORANT は Riot Games, Inc. の商標です。
- `vendor/gpui-pre` および `vendor/gpui-pre-windows` は元のライセンス（**Apache-2.0**）に従います。
