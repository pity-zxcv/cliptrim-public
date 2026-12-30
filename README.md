# ClipTrim

OBS のインスタントリプレイなどの録画 MP4 から必要な場面だけを切り出し、**再エンコードせずに無劣化で保存**する Windows (x64) 向けローカル専用デスクトップアプリです。Rust と [GPUI](https://www.gpui.rs/) で実装されています。

使い込むほど端末内で利用者の切り取り方の癖を学習し、録画を開いた時点でトリム範囲を自動提案します。

![ClipTrim Dark Mode](crates/cliptrim-app/screenshots/u3-review-tail-dark.png)

<details>
<summary>ライトモードのスクリーンショット</summary>

![ClipTrim Light Mode](crates/cliptrim-app/screenshots/u3-review-light.png)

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
- **任意（CLI 書き出し・mpv 再生・結合テスト用）**: FFmpeg / ffprobe 8.1.1+、mpv 0.42+

---

## クイックスタート（ビルド・起動）

```powershell
git clone https://github.com/pity-zxcv/cliptrim.git
cd cliptrim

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
# 必要に応じて固定版の FFmpeg / mpv を取得（SHA-256 検証済み）
.\tools\fetch-media-tools.ps1

# リリースビルドと zip 出力（mpv を同梱する場合は -IncludeMpv を追加）
.\tools\publish-rust.ps1 -ZipPath out\dist-rust\ClipTrim-rust-win-x64.zip
```

---

## 基本的な使い方

1. `cliptrim-app.exe` を起動し、OBS の録画フォルダーを選択します。
2. リストから録画を開き、提案範囲（または末尾 30 秒 / 60 秒プリセット）を確認再生します。必要に応じて開始・終了位置をタイムライン上で調整します。
3. 確認が終わったら `Enter`（または「保存して次へ」）で無劣化保存します。
4. 不要な元動画は確認画面の「ごみ箱」から移動（`Ctrl+Z` で復元可）するか、強検証後の片付け画面から削除できます。

---

## ヘッドレス CLI（`cliptrim`）

解析・無劣化書き出し・検証・学習モデルの評価は CLI からも実行できます。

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

- 本リポジトリのコードは **MIT License** の下で公開しています。詳細は [LICENSE](LICENSE) を参照してください。
- `vendor/gpui-pre` および `vendor/gpui-pre-windows` は元のライセンス（**Apache-2.0**）に従います。
