# GPUI 試作（比較用・本実装ではない）

ClipTrim のフロントエンドを Rust + GPUI（`gpui-kit 0.9.1` → `gpui-pre 0.3.12`）で作り直せるかを確かめる試作。
既存の `src/` には手を入れていない。

![メイン画面](screenshots/main-1440x900.png)

## 動かし方

```powershell
# Rust 1.98.1 を rust-toolchain.toml で固定（gpui-pre-util が 1.93 以降の API を使うため、既定の stable 1.91 では通らない）
cargo build --release

# C# の CLI（probe / index）を target/cliptrim-cli に置く（試作はここを見る。CLIPTRIM_CLI でも指定可）
..\..\.dotnet\dotnet.exe build ..\..\src\ClipTrim.Cli -c Release -o target\cliptrim-cli

target\release\cliptrim-gpui.exe "D:\obs\Replay 2026-11-07 15-13-25.mp4"
```

操作: Space 再生/停止、←/→ 1 コマ（mpv の frame-step）、Shift+←/→ 1 秒、I/O 開始・終了、Esc 対象解除、
+/−/0 拡大・縮小・全体、Delete 削除、ホイールで拡大縮小、Shift+ホイールで移動、クリップ端のドラッグで境界変更。

検証用の引数: `--background`（フォーカスを奪わない）`--seek 秒` `--view 開始,長さ` `--airspace-test`
`--simulate-dpi 144` `--bench out.json --exit-after-bench`。

## 1. 子 HWND 埋め込み（最重要）— 成立

- `Window` が `raw_window_handle::HasWindowHandle` を実装しており、Win32 の HWND がそのまま取れる（`editor.rs: hwnd_of`）。
- その下に自前クラスの子 HWND（`WS_CHILD | WS_CLIPSIBLINGS | WS_DISABLED`）を作り、mpv.exe を `--wid` で埋め込む。
  起動引数は本体の `MpvLaunchOptions` と同じ（d3d11 / window 出力モード）。IPC は名前付きパイプを Rust から直接話す（`mpv.rs`）。
- 位置合わせ: ステージ内の `canvas` の prepaint でレイアウト結果（論理 px）× `scale_factor` を物理 px にし、変化時だけ `SetWindowPos`。
- **空域**: gpui-pre-windows は DComp ターゲットを `CreateTargetForHwnd(hwnd, topmost=false)` で張るため、子 HWND は常に GPUI の描画より手前。
  `--airspace-test` の赤い要素は映像の下に隠れる（[airspace-test.png](screenshots/airspace-test.png)）。
  逆に言えば **GPUI のポップアップ・ツールチップ・メニューは映像の上に出せない**（ui-spec §0-5「動画領域を覆うモーダルを使わない」とは整合）。
- `WS_DISABLED` のホスト上のクリック・ホイールは親（GPUI）へ届き、キーボードフォーカスも mpv に取られない。
- mpv は Job Object（KILL_ON_JOB_CLOSE）に入れ、アプリが落ちても残らない。

追従の実測（[layout-check.txt](screenshots/layout-check.txt)、`tools/layout-check.ps1`）:

| 状況 | クライアント | ホスト HWND | mpv HWND |
| --- | --- | --- | --- |
| 初期 1440×900 | 1440×900 | 974×548 | 974×548 |
| 縮小 1100×720 | 1084×712 | 640×360 | 640×360 |
| 拡大 1900×1100 | 1884×1092 | 1314×740 | 1314×740 |
| 別モニター（4K 側）へ移動 | 1426×893 | 960×541 | 960×541 |
| 最大化（4K） | 4096×2112 | 3128×1760 | 3128×1760 |
| DPI 96→144（模擬） | 2168×1354 | 1468×826 | 1468×826 |
| DPI 144→96 | 1440×900 | 974×548 | 974×548 |

この PC のモニターはすべて 96 DPI なので、DPI 変更は `WM_DPICHANGED` を同じプロセスから送って模擬した
（GPUI はこの wParam/lParam で倍率を切り替えるので、モニター間移動と同じ経路を通る）。実機の混在 DPI では未確認。

## 2. C# ロジックとの接続

`cliptrim probe <file> --no-sha256` と `cliptrim index <file>` を子プロセスで呼び、既存の JSON 出力をそのまま読む（`cli_bridge.rs`）。
CLI には手を入れていない。数値が文字列（`"2378388311"`）と数値で混在するので両対応で読む。

| | 子プロセス込み | うち C# 内部 |
| --- | --- | --- |
| probe | 211–223 ms | — |
| index | 138–158 ms | 38–40 ms（`elapsedMs`） |

課題:
- 起動ごとに .NET ランタイムの立ち上げ（~100–180 ms）が乗る。本実装は常駐サイドカー（stdio の JSON-RPC）にすべき。
- `index` の出力は件数だけで**安全境界の一覧が無い**ため、I/O の吸着は試作では未実装。サイドカーでは境界列（または「t 以下の最寄り境界」を返す呼び出し）が要る。
- 保存・検証・学習も同じサイドカー経由にすれば、C# の不変条件（強検証・fail-open）はそのまま C# 側に残せる。

## 3. 画面

上に映像、下にタイムライン（目盛り・サムネイル帯・クリップレーン・波形・スクロールバー・再生位置）、右にクリップ一覧と元動画の情報。
gpui-kit の部品は `TitleBar`（自前キャプション + Windows のボタン）`Button`（ghost / primary / tooltip）`Input`（名前）を使用。
サムネイルは ffmpeg の `-skip_frame nokey` で 1.5 秒ごと（119 枚、並列 6 本で ~120 ms、キャッシュは %TEMP%）、
波形は 4 kHz モノラルから 10 ms ごとのピーク。

デザイン規則（`theme.rs`）: 余白・角丸・高さは 4 の倍数、文字 12/13/14/16・ウェイト 400/500、アクセント（琥珀）は
主ボタン・再生位置・選択中クリップの 3 か所だけ、影なし（面の段差 + 1px 線）、映像以外は無彩色。

日本語の**表示**は既定のシステムフォント（DirectWrite のフォールバック）で崩れない（スクリーンショット参照）。
**IME での入力は自動検証していない**（GPUI の Windows 実装は IME を扱い、ウィンドウに MSCTFIME も付くが、変換中の表示位置などは手で確かめる必要がある）。

| | |
| --- | --- |
| [timeline-zoomed.png](screenshots/timeline-zoomed.png) | 30 秒幅に拡大 |
| [resize-1100x720.png](screenshots/resize-1100x720.png) | 縮小時（右パネルはスクロール） |
| [dpi-144-simulated.png](screenshots/dpi-144-simulated.png) | 150% 相当 |

## 4. 実測（`tools/measure.ps1`、3 回、24 論理コア、[measure-summary.json](screenshots/measure-summary.json)）

| 項目 | 値 |
| --- | --- |
| プロセス生成 → main | 14–15 ms |
| プロセス生成 → 最初のフレーム（GPUI） | 135–152 ms |
| プロセス生成 → 映像の最初のフレーム（mpv vo-configured） | 387–414 ms |
| ズーム/パン 1 フレームの CPU 時間（render+layout+paint） | p50 1.8 ms / p95 2.2–2.4 ms |
| フレーム間隔 | 未フォーカス時 p50 32–33 ms / p95 36 ms（GPUI が ~30fps に間引く）。前面時の予備計測は p50 3.5 ms / p95 5.0 ms |
| アイドル（一時停止） | アプリ CPU 6.2%/1 コア（全体 0.26%）WS 61 MB・private 91 MB / mpv 0.2%・WS 159 MB |
| 再生中（2560×1440 240fps HEVC） | アプリ 12.3%/1 コア（全体 0.51%）WS 63 MB / mpv 14.1%/1 コア・WS 183 MB |
| release exe（strip, thin LTO） | 24.8 MB（アイコン埋め込み込み） |

アイドル時のアプリ CPU は、試作が mpv の状態を 50 ms ごとにポーリング（IPC スレッドは 30 ms ごと）しているのが主因と見ている。
本実装では `observe_property` のイベント駆動にすれば下げられる。

## 5. 本実装に移す場合

見積もり（1 人・UI 部分のみ、C# 側はサイドカー化を含む）:

| 作業 | 目安 |
| --- | --- |
| C# サイドカー（JSON-RPC: probe/index/境界/保存/検証/学習/セッション） | 2–3 週 |
| 再生（mpv IPC のイベント駆動・復旧・hwdec 切替）を Rust へ | 1–2 週 |
| タイムライン（吸着・ドラッグ・分割・スコア帯・提案レーン・キーボード操作の全仕様） | 3–4 週 |
| 右パネル・確認フロー・保存バー・録画キュー・通知 | 3–4 週 |
| 配布（インストーラー・ツール同梱）・a11y・IME・DPI 実機確認 | 2 週 |
| 合計 | **11–15 週** |

危うさ:
- **API の変動**: gpui-pre は Zed の内部 crate のスナップショット。この試作中にも `on_scroll_wheel` → `on_scroll`、
  `ScrollWheelEvent` → `ScrollEvent` の改名に当たった。gpui-kit も 0.8 → 0.9.1 と動きが速い。版を `=` で固定し、上げるときは作業として見積もる必要がある。
- **ツールチェーン**: 1.93 以降の API を要求する（既定の 1.91 で `slice_as_array` が通らない）。rust-toolchain.toml で固定。
- **空域**: 映像の上には GPUI の要素を一切出せない（ツールチップ・メニュー・ドラッグ中の表示）。現仕様は映像に重ねない設計なので致命的ではない。
- **レイアウトの 1 フレーム遅れ**: 幅に依存する描画は前フレームの幅を使う。試作ではタイムラインの位置を `relative()`（割合）にして回避したが、
  サムネイルの密度はリサイズ直後の 1 フレームだけ古い。
- **a11y**: GPUI の UIA 対応はまだ薄い（WinUI からの後退になりうる）。
- **Windows 固有の検証**: 混在 DPI の実機、IME の変換中表示、ペン/タッチ、HDR は未確認。
- 良い点: 起動が速い（最初のフレーム ~140 ms）、描画が軽い（1 フレーム ~2 ms）、見た目を細部まで自分で決められる、単一 exe。

## ファイル

- `src/video_host.rs` 子 HWND / `src/mpv.rs` mpv 起動と IPC / `src/cli_bridge.rs` C# CLI 接続
- `src/media.rs` サムネイル・波形 / `src/editor.rs` 画面 / `src/theme.rs` トークン / `src/perf.rs` 計測
- `tools/wincap.rs` Windows.Graphics.Capture で 1 ウィンドウを撮る（隠れていても撮れ、フォーカスを奪わない）
- `tools/shot.ps1` `tools/layout-check.ps1` `tools/measure.ps1` 撮影・追従検査・実測
