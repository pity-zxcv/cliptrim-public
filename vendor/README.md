# vendor/

## gpui-pre-windows 0.3.12

- 取り込み元: crates.io `gpui-pre-windows 0.3.12`
- checksum: `7201762420222d5b5ce5bdf0056996199212a3349bfb2457a3a0238c688681f3`
- ライセンス: `gpui-pre-windows/LICENSE-APACHE`（crate 配布物に同梱されているものをそのまま残す）
- 差し替え: ルート `Cargo.toml` の `[patch.crates-io]`

### 何を変えたか

Windows の `VSyncProvider` スレッドを需要駆動にする最小パッチ。描画需要が無い間は
垂直同期ごとの `RedrawWindow(RDW_INVALIDATE)` を送らず、スレッドを park する。
描画需要は GPUI 本体側が用意している `frame_waker` / `schedule_frame` で立て、
需要が発生したウィンドウだけを次の vsync で 1 回 invalidate する。連続した描画の
途中で park/unpark の競合で vsync を逃さないよう、直前に需要があったウィンドウは
次の 1 vsync では需要がまだ見えなくても invalidate する。
`WM_PAINT` の最中に入れ子のメッセージポンプへ入った場合は、従来どおり描画が
取りこぼされないよう frame source を再度起こす。

変更対象は `gpui-pre-windows/src/platform.rs`・`window.rs`・`events.rs` の 3 ファイルだけ。
同じ差分を `vendor/patches/gpui-pre-windows-idle-vsync.patch` にも残す。

### DXGI scanout 統計

再生プレビューの AV 同期計測用に、DirectComposition swap chain の `Present` 番号・提出 QPC・
`IDXGISwapChain::GetFrameStatistics` から計算した scanout QPC を読む最小 API を足す。
`scanout_after(hwnd, after_qpc)` は指定 QPC 以降に提出された frame の scanout が確定するまで
`Waiting` を返し、確定後に `ScanoutFrameTiming` を返す。描画経路そのものや present 間隔は変えない。

変更対象は `gpui-pre-windows/src/directx_renderer.rs`・`gpui_windows.rs`・追加の `scanout.rs`。
差分は `vendor/patches/gpui-pre-windows-scanout-stats.patch` に残す。

### 上流の版を上げるとき

1. 新しい crate を `vendor/gpui-pre-windows` に展開する（`.cargo-ok` は除く）
2. 上流で同等の需要駆動 vsync が入っていないか確認する
3. 入っていなければ `gpui-pre-windows/` を含む親フォルダーで
   `vendor/patches/gpui-pre-windows-idle-vsync.patch` を当て直し、
   競合した箇所は新しい実装に合わせて最小差分を作り直す
4. patch ファイルも新しい差分で更新し、`powershell -File tools/rust-check.ps1` と
   `powershell -File tools/publish-rust.ps1` を通す

上流に同じ変更を出す場合は、この patch をそのままたたき台にできるよう、
ClipTrim 固有の処理は入れない。

## gpui-pre 0.3.12

- 取り込み元: crates.io `gpui-pre 0.3.12`
- 差し替え: ルート `Cargo.toml` の `[patch.crates-io]`

### GPU backdrop-filter（Frost）

`crates/cliptrim-app` の Frost テーマで使う、CSS `backdrop-filter` 相当の GPU パスを
Device HUB の GPUI 移植から写した。`gpui-pre` 側は `Scene` に `Backdrop` primitive を足し、
`Window::paint_backdrop` / `BackdropFilter` / div の backdrop 描画経路を用意する。
`gpui-pre-windows` 側は DirectX のシーンをオフスクリーンへ焼き、downsample・blur・合成する
`backdrop_down` / `backdrop_blur` / `backdrop` シェーダーでその primitive を描く。
屈折やレンズのパラメーターも上流実装には残るが、ClipTrim は blur / saturation と縁の光だけを使う。

`src/gpu_timer.rs` は計測専用で、通常は何もしない。`DEVHUB_GPUI_GPUTIME=1` のときだけ
D3D11 timestamp query を回し、60 フレームごと（`DEVHUB_GPUI_GPUTIME_FRAMES` で変更可）に
frame / backdrop の GPU 時間を stderr へ出す。

対象ファイル:
- `gpui-pre`: `src/scene.rs`・`src/style.rs`・`src/window.rs`・`src/elements/div.rs`
- `gpui-pre-windows`: `build.rs`・`src/directx_renderer.rs`・`src/shaders.hlsl`・追加の
  `src/backdrop.rs`・`src/gpu_timer.rs`・`src/liquid_glass.hlsl`

差分は `vendor/patches/gpui-pre-backdrop.patch` と
`vendor/patches/gpui-pre-windows-backdrop.patch` に残す。Windows 側の patch は
backdrop 関係のファイルだけを対象にし、既存の idle-vsync patch（`platform.rs`・
`window.rs`・`events.rs`）とは重ならない。backdrop が使えない環境では primitive が描けなくても
アプリ側は面の半透明塗りを描き続け、`glass: false` では不透明寄りの面へ落ちる。
