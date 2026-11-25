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
