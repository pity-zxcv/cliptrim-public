# ClipTrim Rust 版 実装計画

2026-11-24 / 正本。各作業はこの文書と [rust-migration-research.md](rust-migration-research.md)（調査・crate の根拠）に従う。

## 1. 製品の思想（変えない）

- OBS のインスタントリプレイ（Valorant・KovaaK's など）を、**利用者の切り取り方とリプレイの癖を学習して自動でトリム**し、**無劣化**で保存する
- 残すのはたいてい録画の最後のほう、数十秒〜1 分。**1 本の録画につき範囲は基本 1 つ**
- 2 つ以上残すこともできるが、**範囲が 2 つ以上の録画は学習に使わない**（切り方がふだんと違うため）
- 複数クリップの結合・エフェクトなど汎用エディタの機能は作らない。「まとめたいなら普通の編集ソフトで」
- すべて Rust。外部プロセスは配布物に含めない（§4。開発環境の ffmpeg/mpv は fallback・退避用）

画面の正本は [design/mock/frost-v2.html](../design/mock/frost-v2.html)（Frost テーマ、2026-11-26 から）と `docs/ui-spec.md` v4（Frost に合わせて §9・§10 を更新済み。モックとの食い違いは ui-spec v4 §14 の決定を正とする）。
画面の構成（領域・操作・流れ）はモック v3（[design/mock/index.html](../design/mock/index.html)）のまま。以下「v3」はモック v3 を指し、C# 版の ui-spec v3 ではない。

## 2. 不変条件（壊すな）

C# 版と同じ。Rust 版の全 crate・全試験で守る。

1. **元動画・クリップを勝手に消さない**。削除は強検証の成功 + 利用者の確認の両方が必要。fail-closed
2. **保存する範囲は必ずプレビュー経由**。提案は最後まで見る、手で調整した範囲は端の確認再生を見るまで保存できない。画面だけでなく Backend でも強制する（ui-spec v4 §13.1-11）
3. **学習は fail-open**。特徴抽出・学習・提案の失敗で編集・保存を止めない
4. 録画の実体キー = パス + サイズ + 更新時刻（`LearningSignalCache.KeyOf` と同じ式）。保存前に効く仕組みに SHA-256 を使わない
5. **無劣化**: 映像・音声のパケットは再符号化しない。保存範囲は安全境界（キーフレーム）に吸着
6. C# 版が書いた既存データ（`%LOCALAPPDATA%\ClipTrim` のセッション・レシート・学習データ）を読める

## 3. 構成

リポジトリ直下を cargo workspace にする（C# のソリューションは差分試験の正解として当面残す）。

```text
Cargo.toml                 # workspace（prototypes/ は含めない）
rust-toolchain.toml        # 版を固定（GPUI の要求に合わせる）
crates/
  cliptrim-core      範囲・時刻（有理数）・安全境界・保存計画・学習（特徴量・IRLS・GBDT・Viterbi）・自動化ポリシー
                     依存は serde / num-* / thiserror 程度。UI・OS・メディアに依存しない
  cliptrim-media     MP4 読み取り（shiguredo_mp4）・索引・適格性・書き出し（ffmpeg.exe）・検証・強検証
                     mpv IPC・サムネイル・波形・音声特徴（symphonia）・ツールの場所の解決
  cliptrim-storage   原子的 JSON・セッション・レシート・学習データ・キャッシュ・ジャーナル（windows-rs）
  cliptrim-cli       cliptrim probe|index|export|verify|learn。C# 版と同じ引数・同じ JSON（差分試験の要）
  cliptrim-app       GPUI + gpui-kit。画面・操作・mpv の子 HWND 埋め込み（prototypes/gpui の延長）
tests/differential/  C# CLI と Rust CLI の突き合わせ
```

- ビルド出力（target/）は OneDrive の外に置く（同期とロックの問題。`CARGO_TARGET_DIR` を使う手順を README に書く）
- `cliptrim-app` は backend を **同じプロセス内で直接呼ぶ**（サイドカーは作らない）。画面から見た口は
  `cliptrim-app` 内の `Backend` trait にまとめ、試験では偽物に差し替えられるようにする

## 4. 外部ツールの扱い

**2026-11-25 時点で ffmpeg/ffprobe は配布物から除去済み**（N1-N6 完了。経緯と検証は implementation-notes）。
続いて再生を alhazen に切り替え（`cb83ad2`）、**mpv も配布物から除外**した（`6939a5f`、375MB → 46.4MB）。
配布物に外部プロセスは無い。コード内には ffmpeg への fallback 経路が残っており、
ffmpeg のある環境では異種入力（4:2:2 HEVC 等）で自動的にそちらへ落ちる。mpv は `CLIPTRIM_PLAYER=mpv` で退避できる。

| 処理 | 現在の実装 |
| --- | --- |
| 索引・probe | shiguredo_mp4 ネイティブ（probe CLI は差分診断用途のため ffprobe 優先・native fallback） |
| 無劣化書き出し | ネイティブ mux（ボックス直接構築）が既定。ffmpeg は `CLIPTRIM_EXPORT_WRITE=ffmpeg` |
| 検証のパケット読み取り | sample_table（ffprobe mov.c と同一の提示セマンティクス） |
| 検証の復号 | rust_h265（強検証の全復号は GOP 並列） |
| サムネイル | Media Foundation（NV12/P010）。色変換は BT.709/BT.2020 limited |
| 波形・音声特徴 | symphonia-codec-aac |
| 再生 | alhazen（フォーク `pity-zxcv/alhazen-core`）。復号フレームを GPUI が直接描く。mpv は `CLIPTRIM_PLAYER=mpv` で退避 |

GPUI は `vendor/` に 2 つ持つ（差分と上流版を上げる手順は `vendor/README.md`、差分は `vendor/patches/`）:

- `gpui-pre-windows`: 待機中の vsync を需要駆動にする最小パッチ（U4）+ GPU backdrop-filter の DirectX 側
- `gpui-pre`（0.3.12 全量）: `Window::paint_backdrop`（Frost テーマのすりガラス。2026-11-26）

## 5. 段階と担当

担当: **画面（cliptrim-app）は Opus 5.5**、**それ以外の Rust（core・media・storage・cli・試験）は SWE-2**（下の表は当時の割り振り）。
2026-11-25 から実装の委譲先は **SWE-2.1**（Devin。Orca の worker として起動）。画面の作業も利用者の指定で SWE-2.1 に任せることがある（Frost テーマ）。
各段階は git worktree の別ブランチで進め、指揮役がマージする。

| 段階 | 内容 | 担当 | 依存 |
| --- | --- | --- | --- |
| R0 | workspace の骨組み・共有型・`Backend` trait・試験と lint の土台・README | SWE-2 | — |
| R1 | cliptrim-core 全移植（C# Core の試験を 1:1 移植） | SWE-2 | R0 |
| R2 | cliptrim-storage（C# 版の既存 JSON を読める） | SWE-2 | R0 |
| R3 | cliptrim-media 読み取り（索引・probe・適格性）+ cli probe/index + 差分試験 | SWE-2 | R1 |
| R4 | cliptrim-media 書き出し・検証・強検証 + cli export/verify + 削除ゲート | SWE-2 | R1 R2 R3 |
| R5 | 再生（mpv）・サムネイル・波形・音声特徴 + cli learn | SWE-2 | R1 R3 |
| U1 | 画面: v3 の全画面を偽の Backend で作る（mpv 埋め込みは試作から） | Opus 5.5 | R0 |
| U2 | 画面を本物の Backend につなぐ | Opus 5.5 | U1 R1〜R5 |
| R6 | 結合・配布物（固定版 ffmpeg/mpv 同梱）・受け入れ試験 | SWE-2 | すべて |

R1・R2・U1 は R0 のあと並列に進められる。R3 と R5 も R1 のあと並列にできる。

## 6. 合格条件（全段階共通）

- `cargo build --workspace --all-targets` 警告 0、`cargo clippy --workspace --all-targets -- -D warnings` 0、`cargo fmt --check` 差分 0
- `cargo test --workspace` 全成功。移植元の C# 試験に対応する Rust 試験を持つ（件数を報告）
- media・cli は差分試験（C# CLI と同素材・同引数で JSON を突き合わせ）が一致。書き出しは「検証レポートが一致」を基準にする
- 実素材は読み取り専用。削除の試験は合成素材のコピーだけで行う
- UI: 余白・角丸・高さは 4 の倍数、文字 12/13/14/20（16 は許すが未使用）、ウェイト 400/500、色は ui-spec v4 §9 のトークンだけ
  （トークン名は mock の CSS 変数と同じ名前で `cliptrim-app` のテーマに置く）。
  Frost の例外（判定行の 48px / 300 の数字、浮く面の影、反転選択、面の角丸 20）は ui-spec v4 §10 に明記したものだけ許す
- `powershell -File tools/rust-check.ps1`（build・clippy・fmt・deslop・test）が通る
- 実装の記録は `docs/implementation-notes.md` に Rust 版の節として追記する

## 7. 出典

画面の細部は unslop（Damir Sokolovsky, CC BY 4.0, https://github.com/heydamir/unslop）の手法で調整した。
