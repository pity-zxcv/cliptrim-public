# ClipTrim — 開発メモ（エージェント向け）

OBS 録画から無劣化カットを保存するローカル専用アプリ。C# / .NET 10 / WinUI 3（Win32 ホスト + XAML Island）、x64 のみ。

## ビルドと検証

```powershell
# ソリューション全体（ローカル SDK を使う）
.\.dotnet\dotnet.exe build ClipTrim.slnx -v quiet -nologo

# テスト
.\.dotnet\dotnet.exe test tests/ClipTrim.Core.Tests
.\.dotnet\dotnet.exe test tests/ClipTrim.Media.Tests
.\.dotnet\dotnet.exe test tests/ClipTrim.Storage.Tests
.\.dotnet\dotnet.exe test tests/ClipTrim.IntegrationTests

# UI ハーネス（WinUI を起動せずに VM・描画・性能を機械検査）
.\.dotnet\dotnet.exe run --project src/ClipTrim.WinUI/UiHarness

# XAML のグリッド・角丸・文字サイズ lint（unslop 合格条件）
powershell -File tools/lint-grid.ps1
```

合格条件: **0 警告 0 エラー**、全テスト成功、lint 違反 0。並列実行でまれにタイミング系が落ちる（Media の mpv タイムアウト・Integration の強検証削除・性能測定）→ 単独再実行で確認する。

## 不変条件（壊すな）

- **元動画・クリップを勝手に消さない**。完全な削除は強検証の成功 + ユーザー確認の両方が必要。例外: 確認画面の「ごみ箱」（1 回押し + その場で「元に戻す」。従来の Frost 画面では 2 段階の「削除」）と backend の `trash_source` は**ごみ箱へ移すだけ**の軽い口で、復元できるため強検証を待たない（ui-spec §3.4）
- **提案・自動化は必ずプレビュー経由**。全件確認が終わるまで保存ボタンは開かない
- **学習は fail-open**。特徴抽出・学習・提案・除外メタの失敗で編集・保存を止めない
- 録画の実体キー = パス + サイズ + 更新時刻（`LearningSignalCache.KeyOf`）。SHA-256 は保存時点で未確定のことがあるため、保存前に効く仕組み（学習の記録対象外など）に SHA は使わない

## Rust 版（移行中・こちらが本流）

計画の正本は `docs/rust-rewrite-plan.md`、画面の正本は `design/mock/clear.html`（ガラスの画面・既定）と `docs/ui-spec.md` §0。従来の画面は `--look frost` で開き、正本は `design/mock/frost-v2.html` と ui-spec v4 §1 以降。
製品の思想: リプレイ末尾の自動トリム専用。範囲は基本 1 つ、2 つ以上の録画は学習に使わない。汎用の編集機能は作らない。

```powershell
# build（警告 0）・clippy -D warnings・fmt・test を一括で。target は OneDrive の外に出る
powershell -File tools/rust-check.ps1
```

- 画面（`crates/cliptrim-app`）の規則は、ガラスの画面は ui-spec §0、Frost の画面は §9（トークン）・§10（余白・角丸・文字・色・動き・コピー）に従う。下の「UI 変更時の合格条件」は C# 版のもので、Rust 版の画面には使わない
- C# 版（下記）は差分試験の正解として残す。変更しない
- **`CARGO_TARGET_DIR` を明示設定しない**（export・env 指定・ツール側の上書きすべて禁止）。rust-check.ps1 は全クローン/worktree/セッション複製で 1 つの固定 shared target を使う設計になっており、外側で上書きすると target が複製ごとに増殖してディスクを数百 GB 食う（2026-11 に実害済み）。cargo を直接呼ぶ場合も同様に未設定のままにする

## UI 変更時の合格条件（C# 版・unslop 手法）

正本は `docs/unslop-audit.md`（9 パス適用済みの記録）と `src/ClipTrim.WinUI/Themes/ClipTrimTheme.xaml`。UI を足す・変えるとき:

1. **余白・角丸・高さは 4 の倍数**（小さなコントロール内の微調整のみ 2 可）。`tools/lint-grid.ps1` で機械検査
2. **CT.* トークンだけを使う** — 生の色・FontSize・FontWeight を XAML に書かない。文字は 12/13/14/16、ウェイト 400/500
3. **アクセントは 3 箇所だけ**（主ボタン / 再生位置 / 選択中クリップ）。状態は色ではなく文字チップで示す
4. **ダークは影を使わない**（面の段差 + 1px ハーフライン）。装飾を足さない — 映像だけが色を持つ
5. **コピー**: 短く・感嘆符なし・内部事情（HWND/XAML/仕様書番号）を出さない・句点なし・同じものは同じ文言
6. **同じ操作を 2 箇所に置かない** — 見た目が似て挙動が違う口を増やさない
7. モーションは色/面の変化のみ 120–180ms・CubicEase 統一・ホバーで拡大しない（押下 0.98 は可）

## 構成

- `src/ClipTrim.Core` — 範囲計算・保存計画・学習アルゴリズム・自動化ポリシー
- `src/ClipTrim.Media` — ffprobe・索引・mpv IPC・サムネイル・波形・エクスポート・検証
- `src/ClipTrim.Storage` — セッション・レシート・学習データ（`learning/`）・原子的永続化
- `src/ClipTrim.Cli` — `probe` `index` `export` `verify` `learn` コマンド
- `src/ClipTrim.WinUI` — XAML・ViewModel・タイムライン・確認フロー・録画キュー
- `src/ClipTrim.Desktop` — Win32 ホスト・サービス組み立て

ドキュメント: `docs/ui-spec.md`（画面・操作）、`docs/auto-cut-learning-plan.md`（学習の設計）、`docs/implementation-notes.md`（実装の記録。節ごとに追記する運用）、`docs/unslop-audit.md`（UI 監査）。
