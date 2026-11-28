# alhazen-core: frame pool / MF conversion ring の可変化案

対象は git 依存のフォーク `pity-zxcv/alhazen-core`（現在のアプリ側参照: `8d863050089973c92b6408f77c8fa89385199d03`）。このリポジトリへは push していない。アプリ側の依存 revision と設定値も変えていない。

## 現状

- `src/frame.rs` の `FramePool::KEEP` は 8 固定。GPU decode から CPU へ読み戻した BGRA byte buffer を reuse する pool で、1920x1080 BGRA なら最大約 66MiB、2560x1440 なら最大約 118MiB まで残りうる。
- `src/mf/win/processor.rs` の `RING` は 6 固定。D3D11 video processor の BGRA output から staging texture への copy を遅延回収する ring。
- `src/mf/win/video.rs` の `PENDING_RING` は 6 固定で、`pending.len() >= PENDING_RING - 1 || !processor.has_free_slot()` のとき最古を `reap` する。`processor` の staging slot 数と必ず一致させる必要がある。
- 既に `PlayerConfig::max_output_size` / `Player::set_max_output_size` で出力サイズはアプリから変えられる。今回足りないのは「枚数」の設定。

## フォークへの patch 案

方針: 公開 API は `PlayerConfig` に optional な枚数を足し、decoder 作成時の `OutputPrefs` へ載せる。MF decoder だけが ring 数を使い、全 backend の byte buffer pool は `FramePool` 側が使う。未指定は現状値（pool 8 / ring 6）なので後方互換。

```diff
diff --git a/src/frame.rs b/src/frame.rs
--- a/src/frame.rs
+++ b/src/frame.rs
@@
 pub(crate) struct FramePool {
     buffers: VecDeque<Arc<[u8]>>,
+    keep: usize,
 }
+
+impl FramePool {
+    pub(crate) fn with_keep(keep: usize) -> Self {
+        Self { buffers: VecDeque::new(), keep: keep.max(1) }
+    }
+}
@@
-    /// Buffers kept for reuse (the frame queue and the renderer hold a few at a time).
-    const KEEP: usize = 8;
-
@@
-        if self.buffers.len() >= Self::KEEP {
+        if self.buffers.len() >= self.keep {
             self.buffers.pop_front();
         }
```

`Default` は `FramePool::with_keep(8)` と同じ値を返す手実装に変える。

```diff
diff --git a/src/output.rs b/src/output.rs
--- a/src/output.rs
+++ b/src/output.rs
@@
 pub struct OutputPrefs {
     pub gpu_bgra: bool,
     pub native: bool,
     pub ten_bit: bool,
+    /// GPU readback byte buffers kept for reuse. `0` means the backend default.
+    pub frame_pool_len: usize,
+    /// MF D3D11 staging textures / pending converted pictures. `0` means the backend default.
+    pub conversion_ring_len: usize,
 }
```

`OutputPrefs::for_stream` では `frame_pool_len: 0, conversion_ring_len: 0` を既定にする。既存の `..OutputPrefs::for_stream(...)` 構築はそのままコンパイルできる。

```diff
diff --git a/src/player/mod.rs b/src/player/mod.rs
--- a/src/player/mod.rs
+++ b/src/player/mod.rs
@@
 pub struct PlayerConfig {
@@
     /// Largest frame size wanted, in pixels ...
     pub max_output_size: Option<(u32, u32)>,
+    /// GPU readback byte buffers kept for reuse. `None`: backend default (currently 8).
+    pub frame_pool_len: Option<usize>,
+    /// MF conversion staging/pending ring length. `None`: backend default (currently 6).
+    pub conversion_ring_len: Option<usize>,
 }
```

`Default for PlayerConfig` では両方 `None`。`open_demuxer_inner` で `OutputPrefs::for_stream` を作っている箇所、ならびに `pipeline.rs` の fallback/reopen 用 `OutputPrefs` 作成箇所で、次を共通 helper にする。

```rust
fn output_prefs(config_values..., formats: &[FrameFormat], stream: &StreamInfo) -> OutputPrefs {
    let mut prefs = OutputPrefs::for_stream(formats, stream);
    prefs.frame_pool_len = frame_pool_len.unwrap_or(0);
    prefs.conversion_ring_len = conversion_ring_len.unwrap_or(0);
    prefs
}
```

`pipeline.rs` では `Reopen` / `Fallback` にこの 2 値を持たせる。さもないと mid-stream reconfigure や backend fallback で既定値へ戻る。

```diff
diff --git a/src/mf/win/backend.rs b/src/mf/win/backend.rs
--- a/src/mf/win/backend.rs
+++ b/src/mf/win/backend.rs
@@
-        Ok(Box::new(super::MfVideoDecoder::new(codec, stream, true)?.with_ten_bit(prefs.ten_bit).with_gpu_bgra(prefs.gpu_bgra)))
+        Ok(Box::new(
+            super::MfVideoDecoder::new(codec, stream, true)?
+                .with_ten_bit(prefs.ten_bit)
+                .with_gpu_bgra(prefs.gpu_bgra)
+                .with_buffer_sizes(prefs.frame_pool_len, prefs.conversion_ring_len),
+        ))
```

```diff
diff --git a/src/mf/win/video.rs b/src/mf/win/video.rs
--- a/src/mf/win/video.rs
+++ b/src/mf/win/video.rs
@@
 struct Conversion {
@@
     pending: VecDeque<(Duration, usize, (u32, u32))>,
+    frame_pool_len: usize,
+    ring_len: usize,
 }
@@
-const PENDING_RING: usize = 6;
+const DEFAULT_RING: usize = 6;
+const DEFAULT_FRAME_POOL: usize = 8;
@@
-            pending: VecDeque::new()
+            pending: VecDeque::new(),
+            frame_pool_len: DEFAULT_FRAME_POOL,
+            ring_len: DEFAULT_RING,
@@
+    pub fn with_buffer_sizes(mut self, frame_pool_len: usize, ring_len: usize) -> Self {
+        if frame_pool_len != 0 { self.conversion.frame_pool_len = frame_pool_len.max(1); }
+        if ring_len != 0 { self.conversion.ring_len = ring_len.max(1); }
+        self
+    }
@@
-            let mut processor = Processor::new(&gpu.device, src, src)?;
+            let mut processor = Processor::new(&gpu.device, src, src, self.ring_len, self.frame_pool_len)?;
@@
-            self.processor = Some(Processor::new(&gpu.device, src, dst)?);
+            self.processor = Some(Processor::new(&gpu.device, src, dst, self.ring_len, self.frame_pool_len)?);
@@
-        if self.pending.len() >= PENDING_RING - 1 || !processor.has_free_slot() {
+        if self.pending.len() >= self.ring_len.saturating_sub(1) || !processor.has_free_slot() {
```

```diff
diff --git a/src/mf/win/processor.rs b/src/mf/win/processor.rs
--- a/src/mf/win/processor.rs
+++ b/src/mf/win/processor.rs
@@
-    pub fn new(device: &ID3D11Device, src: (u32, u32), dst: (u32, u32)) -> Result<Processor> {
+    pub fn new(
+        device: &ID3D11Device,
+        src: (u32, u32),
+        dst: (u32, u32),
+        ring_len: usize,
+        frame_pool_len: usize,
+    ) -> Result<Processor> {
@@
-            const RING: usize = 6;
+            let ring = ring_len.max(1);
-            let mut staging = Vec::with_capacity(RING);
-            for _ in 0..RING {
+            let mut staging = Vec::with_capacity(ring);
+            for _ in 0..ring {
                 staging.push(texture(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?);
             }
-            let free_slots = (0..RING).collect();
+            let free_slots = (0..ring).collect();
@@
-                pool: Default::default(),
+                pool: crate::frame::FramePool::with_keep(frame_pool_len),
```

## 制約と試験案

- `Processor` の staging 数と `video.rs` の pending 判定は同じ `ring_len` から作る。別々に設定できる API にはしない。
- `ring_len = 1` でも正しいが、毎回 `reap` 待ちになるため実質同期化する。アプリは速度とのトレードオフで選ぶ。
- `frame_pool_len` は queue 内・renderer 保持中の `Arc` までは強制解放できない。実効ピークは `frame_pool_len + frame_queue_len + renderer retention` に依存する。
- fork 側では少なくとも次を試す: `cargo test -p alhazen-core`、MF GPU BGRA playback で ring 1/2/6/12 の seek・EOF drain・resize（processor recreate）・HDR fallback。`resize` 時に pending を古い processor で回収して捨てる既存経路が ring 数変更後も同じであることを確認する。
- パフォーマンス比較は同一 240fps ファイルで decode throughput、frame drop、Private/WS/GPU memory を測る。ring を下げると staging texture は減るが、Map 待ちが増えて decoder 供給が遅れる可能性がある。

## アプリ側の初期値の考え方（未適用）

アプリ側はまだ変えない。適用するときは、preview 用は `max_output_size` に追随した小さい BGRA なので ring 2–3 から測定し、full-size 再生では現在値 6 を基準にする。frame pool は queue 3 + renderer 保持分を考慮して 4–6 から測るのが妥当だが、fork patch 適用後に実測して決める。
