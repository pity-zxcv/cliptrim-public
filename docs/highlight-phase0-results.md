# ハイライトエディタ Phase 0 実測結果

2026-11-27。`crates/hl-phase0` で、MF HW decode → D3D11 compute shader → D3D11 Video Processor → MF SinkWriter HW encode を測った。GPU は `AMD Radeon RX 9070 XT`、decoder は `HEVCVideoExtension`、decoder は `IMFDXGIDeviceManager` を受け入れた。

## 判定

**初回どおり「数倍の実時間倍速」という厳密な Phase 0 基準には届かないが、「Vegas より速い」という設計動機は明確に確認できた。** 60 秒窓・正しいレート制御での最速構成は H.264 HW encode 1080p60 の **2.58x**、native 1440p60 では H.264 HW encode の **2.15x** だった。一方、同じ 60 秒を Vegas Pro 2026 で Smart Resample 付き H.264 出力すると 0.331–0.414x で、native 1440p60 同士ではこの harness が **約 5.2–5.9 倍速い**。

ボトルネックは HW encode 経路では引き続き AMD unified video codec engine（decode/encode 合算で 94–97%）であり、encode だけ別スレッドにしても 1–2% しか変わらなかった。MF software H.264 は `MF_LOW_LATENCY` を外すと 2.01–2.19x まで上がり、video engine を 73–75% まで下げるが、CPU 2–3 コア程度しか使わず HW 1080p を超えなかった。CPU readback は 1.35x で最も悪い。

## 実素材 probe

3 本とも新しめの 1440p240 リプレイを選んだ。OBS 設定どおり HEVC Main / 8bit NV12(yuv420p) / BT.709 系で、音声は AAC-LC 48kHz stereo だった。GOP はいずれも 250 frame。なお `D:\obs` の在庫には古い 1080p120・1440p120 もあり、OBS 設定が時期で変わっている。240fps 現行素材はどれも約 179–180s で、意味のある長さ差のある 240fps 3 本は存在しなかった（下記 3 本も 179.68–179.94s）。

| file | codec/profile/depth | size | fps | frames / duration | bitrate Mbps | GOP frames | audio |
|---|---|---:|---:|---:|---:|---|---|
| 2026-11-27 00-52-18.mp4 | hevc profile_idc 1 level 156 / 8bit yuv420p | 2560x1440 | 240.000 | 43151 / 179.796s | 78.4 | mean 250 / max 250 | AAC-LC 48kHz stereo (1 track) |
| 2026-11-20 20-35-00.mp4 | hevc profile_idc 1 level 156 / 8bit yuv420p | 2560x1440 | 240.000 | 43124 / 179.683s | 87.2 | mean 250 / max 250 | AAC-LC 48kHz stereo (1 track) |
| 2026-11-13 14-32-39.mp4 | hevc profile_idc 1 level 156 / 8bit yuv420p | 2560x1440 | 240.000 | 43185 / 179.938s | 89.6 | mean 250 / max 250 | AAC-LC 48kHz stereo (1 track) |

## 測り方

- 入力は mp4 sample table から sequential packet を読み、HEVC length-prefix を Annex B に変換して MF decoder へ送る。decoder output は DXGI texture 以外を拒否する
- decoder output texture は shader input に直接 bind できず、全 frame で GPU 内 `CopySubresourceRegion` の intermediate NV12 が必要だった（`direct_inputs=0`）。この copy も測定に含む
- B は 240fps 入力を presentation time 順に 4 frame ずつ equal weight で平均し、`R16G16B16A16_FLOAT` に書く。タスク指定の「blur_amount 1.0 → 4 frame」を優先し、f0e 式の偶数→奇数化で 5 frame になる案は採用しなかった。BT.709 limited YUV から RGB へ変換し、gamma 空間で平均後、linear へ変換して FP16 に置く（AMD Video Processor は FP16 入力を linear として扱うことが実測で分かった）
- C は Video Processor で FP16→NV12（native と 1920x1080 への downscale）し、`MFCreateDXGISurfaceBuffer` で texture のまま SinkWriter に渡す。HEVC/H.264 × 1440p60/1080p60。出力は video-only
- D は decode 後に intermediate copy + staging readback + `Map` を毎 frame 行う
- **測定窓は各入力の先頭 1200 frame（5.00s）**、各条件 3 run。終了まで 180s 全体を回すと非常に長時間になるため、実素材の連続区間で throughput を測った。起動・drain コストも毎 run に含む
- C の出力は harness 内で mp4 sample table を再読みし、300 frame・約 5.00s であることを確認した。cliptrim.exe probe（ffprobe 8.1.1 経路）でも duration 4.999967s の再生可能な H.264 stream を確認した。目視 PNG は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase0\*-frame30.png`
- 生データは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase0\phase0-report.json`、コンソールは `phase0-run.log`

## 集計（全 3 本 × 3 run）

fps は A/D が入力 frame/sec、B/C が出力 frame/sec。実時間倍率も A/D は 240fps 入力基準、B/C は 60fps 出力基準。CPU は 1 コア=100%。AMD の counter instance は `engtype_video codec engine` で、decode/encode を分離できないため unified として記録する。

| stage | configuration | avg fps | max fps | avg realtime | max realtime | CPU avg | video codec avg | 3D avg | max VRAM |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| A | decode-only | 1019.5 | 1081.5 | 4.25x | 4.51x | 19.1% | 94.4% | 0.0% | 341 MB |
| B | 240-to-60-4tap-blend | 232.5 | 262.6 | 3.87x | 4.38x | 21.2% | 94.9% | 5.1% | 352 MB |
| C | h264-1920x1080p60-1080p | 132.0 | 140.0 | 2.20x | 2.33x | 36.6% | 80.8% | 6.6% | 358 MB |
| C | h264-2560x1440p60-native | 106.7 | 110.7 | 1.78x | 1.84x | 36.5% | 80.8% | 6.5% | 358 MB |
| C | hevc-1920x1080p60-1080p | 122.6 | 130.3 | 2.04x | 2.17x | 32.6% | 87.4% | 6.2% | 361 MB |
| C | hevc-2560x1440p60-native | 91.4 | 96.5 | 1.52x | 1.61x | 28.5% | 87.1% | 5.2% | 381 MB |
| D | decode-readback | 308.0 | 334.7 | 1.28x | 1.39x | 9.0% | 70.7% | 7.7% | 333 MB |

## 全 run 明細

| file | stage | configuration | run | fps | realtime | CPU | video codec | 3D | VRAM MB max |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| 2026-11-27 00-52-18.mp4 | A | decode-only | 1 | 1081.5 | 4.51x | 33.8% | 98.3% | 0.0% | 62 |
| 2026-11-27 00-52-18.mp4 | D | decode-readback | 1 | 334.7 | 1.39x | 6.1% | 71.9% | 8.3% | 72 |
| 2026-11-27 00-52-18.mp4 | B | 240-to-60-4tap-blend | 1 | 262.6 | 4.38x | 16.4% | 97.4% | 6.1% | 173 |
| 2026-11-27 00-52-18.mp4 | C | hevc-2560x1440p60-native | 1 | 93.8 | 1.56x | 26.9% | 88.6% | 5.0% | 321 |
| 2026-11-27 00-52-18.mp4 | C | hevc-1920x1080p60-1080p | 1 | 130.3 | 2.17x | 29.2% | 89.7% | 6.1% | 340 |
| 2026-11-27 00-52-18.mp4 | C | h264-2560x1440p60-native | 1 | 110.7 | 1.84x | 38.0% | 81.8% | 7.3% | 340 |
| 2026-11-27 00-52-18.mp4 | C | h264-1920x1080p60-1080p | 1 | 137.7 | 2.29x | 35.9% | 82.9% | 7.0% | 340 |
| 2026-11-27 00-52-18.mp4 | A | decode-only | 2 | 1063.1 | 4.43x | 16.6% | 93.5% | 0.0% | 340 |
| 2026-11-27 00-52-18.mp4 | D | decode-readback | 2 | 316.0 | 1.32x | 13.6% | 68.7% | 7.9% | 333 |
| 2026-11-27 00-52-18.mp4 | B | 240-to-60-4tap-blend | 2 | 229.6 | 3.83x | 25.1% | 93.3% | 5.0% | 352 |
| 2026-11-27 00-52-18.mp4 | C | hevc-2560x1440p60-native | 2 | 96.5 | 1.61x | 27.7% | 90.4% | 5.7% | 381 |
| 2026-11-27 00-52-18.mp4 | C | hevc-1920x1080p60-1080p | 2 | 125.1 | 2.09x | 29.3% | 88.5% | 6.9% | 351 |
| 2026-11-27 00-52-18.mp4 | C | h264-2560x1440p60-native | 2 | 107.7 | 1.80x | 28.6% | 81.8% | 7.0% | 340 |
| 2026-11-27 00-52-18.mp4 | C | h264-1920x1080p60-1080p | 2 | 140.0 | 2.33x | 35.0% | 82.8% | 6.2% | 340 |
| 2026-11-27 00-52-18.mp4 | A | decode-only | 3 | 1035.1 | 4.31x | 13.5% | 90.2% | 0.0% | 340 |
| 2026-11-27 00-52-18.mp4 | D | decode-readback | 3 | 311.4 | 1.30x | 8.1% | 67.5% | 7.8% | 333 |
| 2026-11-27 00-52-18.mp4 | B | 240-to-60-4tap-blend | 3 | 212.0 | 3.53x | 24.3% | 90.2% | 4.2% | 352 |
| 2026-11-27 00-52-18.mp4 | C | hevc-2560x1440p60-native | 3 | 92.7 | 1.55x | 29.0% | 86.8% | 5.5% | 381 |
| 2026-11-27 00-52-18.mp4 | C | hevc-1920x1080p60-1080p | 3 | 124.4 | 2.07x | 31.7% | 88.7% | 7.1% | 353 |
| 2026-11-27 00-52-18.mp4 | C | h264-2560x1440p60-native | 3 | 109.6 | 1.83x | 37.1% | 82.9% | 6.5% | 340 |
| 2026-11-27 00-52-18.mp4 | C | h264-1920x1080p60-1080p | 3 | 138.6 | 2.31x | 38.3% | 82.1% | 5.9% | 340 |
| 2026-11-20 20-35-00.mp4 | A | decode-only | 1 | 963.9 | 4.02x | 17.6% | 89.9% | 0.0% | 340 |
| 2026-11-20 20-35-00.mp4 | D | decode-readback | 1 | 297.4 | 1.24x | 8.1% | 70.6% | 7.5% | 333 |
| 2026-11-20 20-35-00.mp4 | B | 240-to-60-4tap-blend | 1 | 207.6 | 3.46x | 19.5% | 90.6% | 4.2% | 352 |
| 2026-11-20 20-35-00.mp4 | C | hevc-2560x1440p60-native | 1 | 92.2 | 1.54x | 28.3% | 88.8% | 5.3% | 381 |
| 2026-11-20 20-35-00.mp4 | C | hevc-1920x1080p60-1080p | 1 | 120.6 | 2.01x | 29.5% | 88.4% | 6.8% | 351 |
| 2026-11-20 20-35-00.mp4 | C | h264-2560x1440p60-native | 1 | 104.1 | 1.74x | 35.2% | 80.7% | 6.6% | 341 |
| 2026-11-20 20-35-00.mp4 | C | h264-1920x1080p60-1080p | 1 | 132.0 | 2.20x | 37.8% | 81.6% | 6.1% | 341 |
| 2026-11-20 20-35-00.mp4 | A | decode-only | 2 | 977.7 | 4.07x | 15.3% | 92.0% | 0.0% | 341 |
| 2026-11-20 20-35-00.mp4 | D | decode-readback | 2 | 294.4 | 1.23x | 9.2% | 70.0% | 7.4% | 333 |
| 2026-11-20 20-35-00.mp4 | B | 240-to-60-4tap-blend | 2 | 222.5 | 3.71x | 20.9% | 93.6% | 4.7% | 352 |
| 2026-11-20 20-35-00.mp4 | C | hevc-2560x1440p60-native | 2 | 92.0 | 1.53x | 25.4% | 88.4% | 5.3% | 381 |
| 2026-11-20 20-35-00.mp4 | C | hevc-1920x1080p60-1080p | 2 | 121.8 | 2.03x | 31.7% | 88.2% | 6.4% | 351 |
| 2026-11-20 20-35-00.mp4 | C | h264-2560x1440p60-native | 2 | 106.3 | 1.77x | 36.5% | 81.2% | 6.8% | 340 |
| 2026-11-20 20-35-00.mp4 | C | h264-1920x1080p60-1080p | 2 | 134.1 | 2.23x | 41.2% | 82.7% | 6.3% | 340 |
| 2026-11-20 20-35-00.mp4 | A | decode-only | 3 | 1005.7 | 4.19x | 21.0% | 93.2% | 0.0% | 340 |
| 2026-11-20 20-35-00.mp4 | D | decode-readback | 3 | 293.2 | 1.22x | 8.8% | 69.9% | 7.2% | 333 |
| 2026-11-20 20-35-00.mp4 | B | 240-to-60-4tap-blend | 3 | 226.1 | 3.77x | 25.9% | 95.6% | 5.0% | 352 |
| 2026-11-20 20-35-00.mp4 | C | hevc-2560x1440p60-native | 3 | 92.2 | 1.54x | 29.8% | 89.3% | 5.3% | 381 |
| 2026-11-20 20-35-00.mp4 | C | hevc-1920x1080p60-1080p | 3 | 122.5 | 2.04x | 33.8% | 88.5% | 6.2% | 351 |
| 2026-11-20 20-35-00.mp4 | C | h264-2560x1440p60-native | 3 | 105.8 | 1.76x | 39.1% | 81.5% | 6.8% | 340 |
| 2026-11-20 20-35-00.mp4 | C | h264-1920x1080p60-1080p | 3 | 115.5 | 1.92x | 31.3% | 72.3% | 6.5% | 340 |
| 2026-11-13 14-32-39.mp4 | A | decode-only | 1 | 1019.4 | 4.25x | 25.2% | 96.9% | 0.0% | 340 |
| 2026-11-13 14-32-39.mp4 | D | decode-readback | 1 | 302.1 | 1.26x | 9.8% | 71.0% | 7.6% | 333 |
| 2026-11-13 14-32-39.mp4 | B | 240-to-60-4tap-blend | 1 | 243.6 | 4.06x | 14.0% | 97.7% | 5.8% | 352 |
| 2026-11-13 14-32-39.mp4 | C | hevc-2560x1440p60-native | 1 | 88.7 | 1.48x | 30.0% | 84.1% | 5.0% | 381 |
| 2026-11-13 14-32-39.mp4 | C | hevc-1920x1080p60-1080p | 1 | 120.0 | 2.00x | 34.4% | 85.0% | 5.5% | 351 |
| 2026-11-13 14-32-39.mp4 | C | h264-2560x1440p60-native | 1 | 104.4 | 1.74x | 36.4% | 79.0% | 6.1% | 341 |
| 2026-11-13 14-32-39.mp4 | C | h264-1920x1080p60-1080p | 1 | 129.9 | 2.16x | 38.6% | 80.8% | 7.1% | 341 |
| 2026-11-13 14-32-39.mp4 | A | decode-only | 2 | 1004.8 | 4.19x | 11.8% | 97.9% | 0.0% | 341 |
| 2026-11-13 14-32-39.mp4 | D | decode-readback | 2 | 310.2 | 1.29x | 9.7% | 73.6% | 7.8% | 333 |
| 2026-11-13 14-32-39.mp4 | B | 240-to-60-4tap-blend | 2 | 243.4 | 4.06x | 19.0% | 97.8% | 5.6% | 352 |
| 2026-11-13 14-32-39.mp4 | C | hevc-2560x1440p60-native | 2 | 87.4 | 1.46x | 26.4% | 83.6% | 4.9% | 381 |
| 2026-11-13 14-32-39.mp4 | C | hevc-1920x1080p60-1080p | 2 | 119.2 | 1.99x | 39.7% | 85.0% | 5.2% | 351 |
| 2026-11-13 14-32-39.mp4 | C | h264-2560x1440p60-native | 2 | 106.5 | 1.78x | 40.0% | 79.3% | 5.8% | 341 |
| 2026-11-13 14-32-39.mp4 | C | h264-1920x1080p60-1080p | 2 | 130.3 | 2.17x | 40.0% | 81.8% | 7.3% | 341 |
| 2026-11-13 14-32-39.mp4 | A | decode-only | 3 | 1023.9 | 4.27x | 17.3% | 97.3% | 0.0% | 341 |
| 2026-11-13 14-32-39.mp4 | D | decode-readback | 3 | 313.0 | 1.30x | 7.7% | 73.5% | 7.9% | 333 |
| 2026-11-13 14-32-39.mp4 | B | 240-to-60-4tap-blend | 3 | 244.9 | 4.08x | 25.5% | 97.7% | 5.7% | 352 |
| 2026-11-13 14-32-39.mp4 | C | hevc-2560x1440p60-native | 3 | 86.9 | 1.45x | 33.0% | 84.1% | 4.8% | 381 |
| 2026-11-13 14-32-39.mp4 | C | hevc-1920x1080p60-1080p | 3 | 119.2 | 1.99x | 34.1% | 84.9% | 5.2% | 361 |
| 2026-11-13 14-32-39.mp4 | C | h264-2560x1440p60-native | 3 | 105.1 | 1.75x | 37.8% | 79.3% | 5.4% | 358 |
| 2026-11-13 14-32-39.mp4 | C | h264-1920x1080p60-1080p | 3 | 129.7 | 2.16x | 31.7% | 80.5% | 7.2% | 358 |

## 出力検査とエンコーダー挙動

- すべての C run は status `ok` で、期待 300 frame・約 5s を pass した
- PNG はゲーム画面として明るさ・色相がおおむね正しい。調査中に FP16 を G22 として渡すとほぼ黒になる AMD 固有らしき変換問題があり、linear `RGB_FULL_G10_NONE_P709` へ変更して修正した
- レート制御は未完成ではないが不正確だった。H.264 は 36Mbps 指定に対し約 72Mbps、HEVC は 24Mbps 指定に対し 0.2–0.4Mbps になった。Phase 0 のスループット判定には影響しないが、継続する場合は encoder property を調べる必要がある



## AMF 直結（実験）

当初は `crates/hl-render` に実験用の直接 AMF H.264 encoder を追加し、MF SinkWriter を既定のまま `--encoder-backend amf` で差し替えられるようにした。AMF 初期化には crates.io の `amffi 0.1.0`（MIT）を使い、同じ D3D11 device 上の NV12 texture を `AMFSurface` として投入する。CPU で画素に触れず読み戻さない。出力は Annex B の圧縮データとして受け取り、ffmpeg は elementary stream を donor MP4 に変換する用途だけに使い、最終 MP4 は既存 packet mux が packet copy で書く。測定時点は音声なし条件で、AAC 経路は未実装だった。

### 既定化（2026-11-28）

利用者の判断で 1440p60 2.496x を十分として撤退を取り消し、AMF 直結を採用した。`hl-render` の映像 encoder 既定は `auto` で、8-bit SDR H.264 の hardware encoder 出力では AMF `TRANSCODING+SPEED`・queue depth 8 を使う。`amfrt64.dll` が無い、AMF 初期化に失敗する、HEVC・10bit/HDR・software encoder など AMF 非対応の出力では、従来の Media Foundation encoder へ fail-open で切り替わり、`RenderReport.warnings` に理由を残す。CLI は `--encoder mf|amf|auto`（既定 `auto`、旧 `--encoder-backend` も別名として受理）を持つ。

音声つき H.264 では、映像を AMF、AAC を既存の Media Foundation AAC encoder で別ファイルに書き、両方の圧縮 packet を既存 packet mux で結合する。smart render の bridge/reencode と parallel encode の子プロセスは同じ `RenderOptions` を引き継ぐので同じ選択に揃う。parallel encode が意図的に作る software encoder segment は AMF 非対応として MF software を使う。AMF の elementary stream はメモリにためず temporary `.h264` へ逐次書き、finalize 後に donor MP4 経由で packet copy する。

AMF 側の実効設定は readback で確認した。`usage=Transcoding`、`quality=Speed`、CBR、target/peak bitrate 36.0 Mbps、VBV 36.0 Mbit、PreAnalysis false、preencode 0、B picture/pattern 0、参照 1、profile Baseline、level 4.2/5.2、IDR period 1,000,000。MF 出力も 60 秒中の keyframe が先頭だけなので、実効 GOP は同じである。出力は両者とも 3,600 frame・60 秒・BT.709 limited・音声なし・実 bitrate 36.02〜36.08 Mbps だった。

### エンコード単体（600 frame、合成 NV12 texture、36 Mbps CBR）

| 解像度 | encoder | q2 fps (x) | q4 fps (x) | q8 fps (x) | q16 fps (x) |
|---|---|---:|---:|---:|---:|
| 1080p60 | MF | — | — | 265.2 (4.42x) | — |
| 1080p60 | AMF transcoding+balanced | 472.4 (7.87x) | 571.1 (9.52x) | 573.5 (9.56x) | 576.1 (9.60x) |
| 1080p60 | AMF transcoding+speed | 465.3 (7.76x) | 561.2 (9.35x) | 569.3 (9.49x) | 571.9 (9.53x) |
| 1080p60 | AMF lowlatency+speed | 473.0 (7.88x) | 566.8 (9.45x) | 574.0 (9.57x) | 456.9 (7.61x) |
| 1440p60 | MF | — | — | 174.3 (2.91x) | — |
| 1440p60 | AMF transcoding+balanced | 357.3 (5.95x) | 364.7 (6.08x) | 343.4 (5.72x) | 330.3 (5.51x) |
| 1440p60 | AMF transcoding+speed | 350.0 (5.83x) | 367.4 (6.12x) | 366.7 (6.11x) | 365.2 (6.09x) |
| 1440p60 | AMF lowlatency+speed | 352.9 (5.88x) | 367.4 (6.12x) | 364.9 (6.08x) | 365.4 (6.09x) |

アプリ側の bounded queue があるため `AMF_INPUT_FULL` は全条件で 0 回だった。q2 は遅く、q4 でほぼ頭打ち。1440p の balanced q8/q16 と 1080p の lowlatency q16 にだけ再現性不明の低下が見えた。エンコード単体では AMF は必要な 180 fps を大きく上回る。

### 書き出し全体（同じ 60 秒窓、process 開始から MP4 finalize まで、各 3 回）

| 解像度 | encoder | wall seconds | 実時間倍率 | 平均倍率 |
|---|---|---|---:|---:|
| 1080p60 | MF | 24.623 / 24.315 / 24.207 | 2.44 / 2.47 / 2.48 | **2.461x** |
| 1080p60 | AMF transcoding+speed q8 | 21.108 / 20.647 / 20.723 | 2.84 / 2.91 / 2.90 | **2.881x** |
| 1440p60 | MF | 30.985 / 30.301 / 29.628 | 1.94 / 1.98 / 2.03 | **1.981x** |
| 1440p60 | AMF transcoding+speed q8 | 24.049 / 24.008 / 24.045 | 2.49 / 2.50 / 2.50 | **2.496x** |

**判定: 不合格。** 1080p60 は MF より約 17% 速いが 3.0x に届かず、20.0 秒を切れなかった。1440p60 は MF より約 26% 速い 2.496x。正式 run の PDH では video codec unified が MF 1080p 86.96%、AMF 1080p 87.13%、MF 1440p 88.18%、AMF 1440p 87.82%（平均。ピーク 95〜100%）だった。3D は 3〜5%、copy は 1% 未満。AMF の app queue blocked は 1080p で約 14.1〜14.3 秒、1440pで約 18.4〜18.5 秒あり、encoder 投入側は unified VCN の処理待ちで止まっている。残りのボトルネックは AMF API や mux ではなく、240 fps HEVC decode と 60 fps H.264 encode が同じ VCN を分け合う点である。

画質は MF 出力と AMF 出力の同じ frame を PNG で比較した。frame 600/1200 の PSNR は 1080pで 39.33/39.52 dB、1440pで 38.79/39.06 dB、SSIM はそれぞれ 0.981822/0.985211、0.978386/0.982719。目視でも色ずれ・帯域化・顕著な block 差はない。比較 PNG と metric は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\amf-direct\quality`、raw report は `...\amf-direct
un2\amf-bench-report.json` と `...\amf-direct
inal\amf-bench-report.json` にある。

## 追測定（60 秒窓・レート制御修正・CPU encode・Vegas 比較）

### 測り方

初回の 5 秒窓は起動と drain/finalize の影響が大きいため、`Replay 2026-11-20 20-35-00.mp4` の先頭 60 秒（14,400 input frame、3,600 output frame）を 1 run 測った。3 本×3 run のばらつきは初回表、同じ素材の 5 秒窓との直接比較は修正済み encoder で測り直した値を使う。`startup` は encoder/converter/decoder 初期化、`drain` は decoder flush、`finalize` は SinkWriter finalize、main input loop は frame 処理と encoder 投入を含む。

エンコードは CBR へ修正した。`MF_SINK_WRITER_ENCODER_CONFIG` の property store、`SetInputMediaType` の encoding parameters、`IMFSinkWriterEx::GetTransformForStream` から取得した encoder MFT への `ICodecAPI` の 3 経路で `RateControlMode=CBR`、`MeanBitRate`（H.264 36Mbps、HEVC 24Mbps）、`MaxBitRate`、`BufferSize` を設定し、ICodecAPI では set/readback が成功した。出力 mp4 の実測 bitrate は下表のとおりで、初回の H.264 約 72Mbps・HEVC 0.2–0.4Mbps という異常は解消した。

### 60 秒窓と 5 秒窓

| 条件 | 5s x | 60s x | startup s | drain s | finalize s | CPU %（1コア換算） | unified video % | 3D % | output Mbps |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| A decode only | 4.12 | 4.20 | 0.001 | 0.000 | 0.000 | 14.5 | 93.3 | 0.0 | — |
| D decode + CPU readback | 1.24 | 1.35 | 0.001 | 0.003 | 0.000 | 8.7 | 76.9 | 8.1 | — |
| B decode + 4tap blend | 4.02 | 3.83 | 0.007 | 0.000 | 0.000 | 20.2 | 94.6 | 5.0 | — |
| C H.264 HW sync 1440p60 | 1.79 | 2.15 | 0.231 | 0.000 | 0.247 | 23.4 | 95.6 | 7.4 | 36.01 |
| C H.264 HW pipeline 1440p60 | — | 2.10 | 0.161 | 0.000 | 0.300 | 21.6 | 94.6 | 7.3 | 36.00 |
| C H.264 MF CPU 1440p60 | — | 2.01 | 0.024 | 0.030 | 0.216 | 280.4 | 73.1 | 9.3 | 34.99 |
| C H.264 HW sync 1080p60 | 2.20 | 2.58 | 0.239 | 0.000 | 0.176 | 29.0 | 94.0 | 7.5 | 36.01 |
| C H.264 HW pipeline 1080p60 | — | 2.55 | 0.158 | 0.000 | 0.195 | 23.9 | 93.4 | 7.7 | 36.01 |
| C H.264 MF CPU 1080p60 | — | 2.19 | 0.023 | 0.000 | 0.145 | 206.3 | 74.8 | 7.7 | 33.43 |
| C HEVC HW sync 1440p60 | 1.49 | 1.69 | 0.188 | 0.008 | 0.101 | 16.8 | 96.5 | 5.8 | 24.10 |
| C HEVC HW pipeline 1440p60 | — | 1.68 | 0.112 | 0.000 | 0.093 | 23.8 | 96.6 | 5.8 | 24.10 |
| C HEVC HW sync 1080p60 | 2.05 | 2.26 | 0.155 | 0.005 | 0.055 | 23.4 | 96.5 | 6.6 | 24.08 |
| C HEVC HW pipeline 1080p60 | — | 2.25 | 0.268 | 0.000 | 0.045 | 19.9 | 96.2 | 6.5 | 24.08 |

5 秒窓と 60 秒窓の差は A/B では数%程度だが、encoder 付きでは H.264 1080p で 2.20x→2.58x、H.264 1440p で 1.79x→2.15x、HEVC 1080p で 2.05x→2.26x と 10–20% 開いた。startup+finalize は 0.2–0.5s 程度なので、5 秒窓では固定費と encoder の立ち上がりを過大に見ていたことになる。もっとも 60 秒窓でも倍率の順位は変わらない。

### CPU encode と pipeline

MF software H.264 encoder は、最初 `MF_LOW_LATENCY=1` のままでは 1440p 1.37x・1080p 1.62x だった。`MF_LOW_LATENCY` を software encoder では 0 にし、ICodecAPI で `AVLowLatencyMode=false`、`NumWorkerThreads=16` を設定すると **1440p 2.01x・1080p 2.19x** に改善した。`NumWorkerThreads=0(auto)` と 16 の差はほぼなかったが、low-latency 解除の差は大きい。画質は同じ 36Mbps 指定で、実測 33.4–35.0Mbps。目視 PNG は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase0\software60-t16-nolowlat` の `*-encoded.png`、HW との比較用 contact sheet は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase0\extended60\encoder-quality-contact.jpg` に保存した。

HW encode の producer/consumer 化（decode+blend 側と encoder worker を bounded queue で分離）は速くならなかった。H.264 1080p は sync 2.58x・pipeline 2.55x、1440p は sync 2.15x・pipeline 2.10x。pipeline の encoder queue blocked time は 1080p で 18.0s/23.5s、1440pで 23.0s/28.6s と大半を占め、encoder 自体がボトルネックで、sync 実装が順番待ちで損しているわけではないことが分かる。現状の分離は encode consumer までで decode と blend は同一 producer だが、decode+blend 単独が 3.83x、pipeline 実測が encoder 限界の 99% 前後に達しているため、decode と blend をさらに分けても single encoder の end-to-end は 1% 程度しか変わらない見込みである。

### Vegas Pro 2026 との比較

`vegas2026.exe /NOLOGO /SCRIPT:<cs>` で自動化できた。C# script はプロジェクトを 60fps progressive/Best にし、同じ素材の先頭 60 秒を 1 本の video event として配置し、`VideoEvent.ResampleMode=Smart` に設定して `Vegas.Render(RenderArgs)` の wall time を測った。script・result・出力 mp4・PNG は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase0\vegas` にある。純正 template には 1440p60 がなかったため、template binary の width/height/fps/bitrate field を patch して `Renderer.CreateRenderTemplate(byte[])` で ephemeral custom template を作り、1440p60/36Mbps を検証した。純正 default template は moov のない不正な mp4 を出力したため採用していない。Vegas 側は Smart Resample の内部実装が公開されていないので、Rust 側の 4tap equal average と完全に同じ重みであることは証明できない。

| 条件 | 出力設定 | render s | 実時間倍率 | 同解像度の最速 ClipTrim 比 |
|---|---|---:|---:|---:|
| Vegas 1080p CPU（純正 template） | 1920x1080 59.94fps / 20Mbps / CPU | 162.941 | 0.368x | 7.0x |
| Vegas 1080p AMD VCE（純正 template） | 1920x1080 59.94fps / 20Mbps / AMF | 181.223 | 0.331x | 7.8x |
| Vegas 1440p CPU（custom template） | 2560x1440 60fps / 36Mbps / CPU | 144.854 | 0.414x | 5.2x |
| Vegas 1440p AMD VCE（custom template） | 2560x1440 60fps / 36Mbps / AMF | 164.914 | 0.364x | 5.9x |

1080p の純正 template は 59.94fps/20Mbps で、今回の Rust 側 60fps/36Mbps と完全一致しない。それでも Vegas のほうが 7 倍程度遅い。1440p は 60fps/36Mbps にそろえた custom template で、出力は ffprobe 上 3600 frame・60.0s・36.1–36.6Mbps、CPU/AMD とも正常な H.264 mp4 だった。

### 更新結論

最速 end-to-end は **H.264 HW sync 1080p60 の 2.58x**、native 1440p60 は **H.264 HW sync の 2.15x** である。厳密な「数倍」基準では不合格だが、Vegas 比では native 1440p で **約 5.2–5.9 倍**、1080p でも約 7 倍と大きい。したがって「Vegas より速いハイライト書き出し」を作る動機は成立する一方、Phase 0 の目標を数倍速のままにするなら設計見直しが必要である。

設計上の対策は次のとおりである。HW encode では unified video engine が支配的なので、直接 MFT 化や細かい pipeline よりも、encoder 負荷を減らす・1080p を使う・segment ごとに複数 encoder へ並列化する・必要なら CPU encoder を併用する方が効く。CPU encoder は low-latency を外せば HW に近い 2.0–2.2x まで来るが、MF SinkWriter 経路では CPU をまだ 2–3 コア程度しか使えず、単独で HW 1080p を超えなかった。decode を間引くと 4tap frame blend の時間密度と見た目が変わるため、同じハイライト品質を保つ設計では間引けない。readback 経路は 1.35x で最悪なので、D3D11 texture のまま流す方針自体は維持すべきである。

## iGPU AMF 単体と cross-adapter 検討（2026-11-28、hl-q4）

`hl-phase0 --encode-only amf --adapter integrated|discrete` を追加し、エンコード入力は事前生成した動きのある NV12 texture、H.264 36Mbps CBR・60fps・600 frame・AMF transcoding+speed・queue depth 8で測った。対象 iGPU は Ryzen 9 9900X 内蔵の `AMD Radeon(TM) Graphics`（LUID low `0x000148d9`）、dGPU control は RX 9070 XT。raw report は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-q4-igpu-amf\matrix\`。

| adapter | 解像度 | fps（3 run） | 平均 fps | 平均実時間倍率 |
|---|---|---:|---:|---:|
| iGPU | 2560x1440 | 193.2 / 189.2 / 180.4 | **187.6** | **3.13x** |
| iGPU | 1920x1080 | 247.0 / 320.8 / 316.5 | **294.7** | **4.91x** |
| dGPU control | 2560x1440 | 292.9 / 311.5 / 298.6 | 301.0 | 5.02x |
| dGPU control | 1920x1080 | 423.3 / 451.0 / 247.8 | 374.1 | 6.23x |

判定: **1440p は実装継続条件の 200fps 未満なので SHARED_CROSS_ADAPTER 経路は実装しない**。1080p は 200fps を超えたが、プロジェクトの継続基準である 1440p60 では平均 187.6fps、最悪 run は 180.4fps だった。187.6fps は 60fps 出力の 3.13x で現行 end-to-end より高い一方、依頼の明示条件では 200fps 以上のみ実装、180fps 以下は打ち切りであり、180–200fps は明示されていない。今回は最悪 run が 180fps 近く、GPU間転送・同期・decode 同時実行を足すと 200fps 条件を安定して満たさないと判断し、実装しない側に倒した。この判断は閾値ルールの解釈であり、iGPU offload の理論上の上限を否定するものではない。なお測定中は別プロセスの GPU 負荷があり、dGPU control の 1080p 3 run 目にも大きな外れが出ている。

dGPU 側の copy 削減も再確認した。decoder output は MF decoder 所有の NV12 texture array slice で、Phase 0 の slice SRV 作成は失敗し `direct_inputs=0` のままだった。decoder が surface を所有するためアプリ側は shader-resource bind flag を選べず、直接 SRV 化はこの構成では成立しない。ただし中間 NV12/atlas への `CopySubresourceRegion` は既存 PDH で copy engine 0〜2%程度、3D engine も数%で、end-to-end を支配していない。NV12 変換先の reuse も試作したが、AMF input の非同期保持に対する完了同期が必要なうえ、削減できるのは VCN 外の小さい負荷だけなので既定化せず取り下げた。

同じ 60 秒窓・同素材・3 run で AMF 直結の control を再測した。測定中は別 worker の `hl_audio_eval` や Minecraft が GPU を使っており、外れ run を含むが、中央値は既存 baseline を再現している。production 経路には変更を入れていないので、採用後の before/after 差はない。

| 解像度 | 既存 baseline | hl-q4 control 3 run | 中央値 |
|---|---:|---:|---:|
| 2560x1440 60fps | 2.50x | 1.839x / 2.465x / 2.570x | **2.465x** |
| 1920x1080 60fps | 2.88x | 2.894x / 2.934x / 1.948x | **2.894x** |

したがって今回の高速化差分は **0%（変更なし）** である。安定して速い経路は見つからず、既定の AMF 直結を維持する。raw measurement は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-q4-e2e\before-*run*.result.json` に保存した。


## SHARED_CROSS_ADAPTER 実装試行（2026-11-28、hl-q4 継続）

利用者方針に従い、180–200fps 帯でも D3D12 cross-adapter 経路を試作した。`--encoder-adapter igpu` を追加し、dGPU 側 NV12 を NT-handle shared texture にコピーし、D3D12 copy queue で Y/UV 2 plane を `SHARED | SHARED_CROSS_ADAPTER` heap 上の buffer へ copy footprint どおりに転送、iGPU 側で iGPU-local NV12 texture へコピーして AMF に渡す設計を `hl-render` に実装した。CPU は画素を Map/copy せず、初版では D3D11 event query と D3D12 fence event による CPU wait で同期する。初期化に失敗した場合は従来の dGPU AMF へ fail-open する。

試行で分かった driver 要件:

- D3D11 の shared NV12 texture は `D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE` の両方が必要だった。`SHARED_NTHANDLE` だけでは `E_INVALIDARG`。
- 少なくともこの AMD driver では shared NV12 に `D3D11_BIND_VIDEO_ENCODER` を付けると `E_INVALIDARG` になる。AMF は native DXGI surface として受け取るため、この bind flag なしで初期化自体は進む。
- cross-adapter heap・fence の作成/共有には `GENERIC_ALL`、fence は `D3D12_FENCE_FLAG_SHARED | D3D12_FENCE_FLAG_SHARED_CROSS_ADAPTER` を使う。

現在も未解決の blocker: production render 内で iGPU AMF component を作ると `AMF create H.264 encoder: CodecNotSupported` になる。一方、同時刻に `hl-phase0 --encode-only amf --adapter integrated` の単独 process では同じ iGPU（LUID low `0x000148d9`）で H.264 encoder を作成でき、60 frame smoke は 123.8fps で完走した。iGPU device より先に dGPU device / decoder / MF smart-render probe が存在する process 内では、AMD AMF が iGPU encoder component を作れない可能性が高い。AMF component を D3D12 device より先に作る順序へ変えても同じ失敗だったため、D3D12 干渉ではなく process 内 multi-adapter initialization 順序が疑わしい。次の候補は iGPU AMF encoder を dGPU `Gpu` 作成より前に初期化して render encoder に引き渡す、または iGPU encode を helper process に分離し NT handle/fence を process 間共有する。

fail-open smoke（cross 初期化失敗後、dGPU AMF に戻ったもの。cross 測定ではない）:

| run | output | realtime | encoder |
| --- | --- | ---: | --- |
| igpu2 fallback | 1080p60 | 2.453x | `amf-transcoding-speed` |
| igpu3 fallback | 1080p60 | 2.490x | `amf-transcoding-speed` |
| igpu4 fallback | 1080p60 | 2.734x | `amf-transcoding-speed` |

したがって cross-adapter 経路の end-to-end 速度・画質・PSNR/SSIM は未測定で、既定化もしていない。raw artifact は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-q4-cross\smoke\`。

## SHARED_CROSS_ADAPTER probe と打ち切り判定（2026-11-28、hl-q4 最終試行）

本体から切り離した `hl-render/examples/cross_probe.rs` を作り、D3D12 Debug Layer・synchronized queue validation・DRED breadcrumb/page-fault 取得を有効にして 1920x1080 NV12 1 frame の round trip を検証した。probe は copy footprint を `GetCopyableFootprints` から取得し、Y plane（`DXGI_FORMAT_R8` 1920x1080、rowPitch 2048）と UV plane（`DXGI_FORMAT_R8G8` 960x540、rowPitch 2048）を合計 3,317,632 bytes、64KiB align 後 3,342,336 bytes の `SHARED | SHARED_CROSS_ADAPTER` buffer 経由で転送する。CPU が触れるのは初期 pattern と最終 validation だけで、転送自体は GPU copy command のみである。

| probe 条件 | 結果 |
|---|---|
| direct texture-footprint copy / COPY queue / queue wait | PASS |
| staged same-adapter buffer copy / COPY queue / queue wait | PASS |
| direct・staged × COPY・DIRECT queue × queue wait・CPU wait・cross-queue chain の 12 組合せ | 12/12 PASS |
| D3D11 shared NV12 source + D3D12 local | PASS |
| D3D12 source + D3D11 shared NV12 local | PASS |
| D3D11 shared NV12 source/local 両方 | PASS |
| iGPU AMF encoder を D3D12 device より先に初期化 + D3D11 shared source/local | PASS |
| D3D12 で開いた後の D3D11 shared NV12 source を D3D11 から更新して転送 | PASS |

最初の D3D11 source 版で出た `E_INVALIDARG` は cross-adapter 転送ではなく probe 側の staging 初期化ミスだった。D3D11 の NV12 は plane ごとの subresource ではなく subresource 0 へ Y+UV が連続した layout で Map されるため、plane 1 を Map していた実装を直すと PASS した。したがって footprint alignment・linear buffer copy・cross-adapter heap・shared fence・COPY queue の基本構成は、この AMD driver 上で少なくとも単発 round trip は成立する。

一方、同じ staged COPY queue 構成を本体へ反映した v8 では、1080p60 smoke が 6.694 秒・0 frame で失敗し、最初の `create dGPU copy command allocator` が `DXGI_ERROR_DEVICE_REMOVED (0x887A0005)` になった。`--amf-queue-depth 1` でも同じ箇所で失敗した。attach 時に「D3D12 で開いた shared texture へ D3D11 copy → cross copy → iGPU local copy」の self-test を行う v9 も試した。probe では同じ post-open 更新が PASS したが、本体 v9 は 30 秒以内に output packet を 1 つも出せず、temporary elementary stream は 0 bytes のままだった。self-test 内で停止したのか実デコード/ブレンド後の copy で停止したのかはログだけでは区別できない。probe では再現しないため、原因は footprint/fence/heap そのものではなく、実デコード/ブレンドを伴う D3D11 workload との共存、または renderer/AMF/process 内の device 状態との相互作用に限定できる。ただし今回の範囲ではさらなる切り分けには至らず、cross-encoded output は 1 frame も得られなかった。したがって end-to-end fps、PSNR/SSIM、画質検証は測定不能であり、cross-adapter 経路は **打ち切り** とする。

`--encoder-adapter igpu` は experimental opt-in のまま残し、Auto/dGPU には影響しないことを v8 control で確認した。同じ 1080p60・60 秒素材で `--encoder-adapter dgpu` は exit 0、3600 frame/60.0 秒、2.829x、warnings なしだった。iGPU 指定時の attach 初期化失敗は従来どおり dGPU AMF へ fail-open するが、cross copy 開始後の device removed は既に書き出し途中のため production fallback 対象にせず、experimental 経路の失敗として報告する。raw artifact は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-q4-probe\` と `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-q4-final\smoke\` にある。
