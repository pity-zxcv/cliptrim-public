# ハイライトエディタ Phase 5 結果: 演出の型と仕上げ書き出し

## 2026-11-29: 演出の型・MCP・AMF 品質優先（hl-u4）

### 演出の型（スタイル）

- `hl-editlist` に EditList とは別ファイルの `HighlightStyleLibrary` / `HighlightStyle` を追加した。型は速度カーブ（approach / brake / slow / hold / release / exit と ease）、`frameSynthesis`、impact（punch kind・shake seed/振幅/減衰・flash・intensity）、LUT、キルの格ごとのエフェクト予算を 1 つの JSON に持つ。既定 4 型（`clean-impact`、`frost-velocity`、`cinematic-push`、`final-flash`）を `crates/hl-editlist/assets/default-styles.json` に同梱した。
- 予算は `normal / multi / clutch / final` ごとに punch・shake・flash・intensity・LUT の倍率を持つ。型を当てると通常の EditList primitive（`timeMap`・`frameSynthesis`・`Effect::Impact`・`lut`）へ展開するので、renderer は型を知らなくてよい。再適用は同じイベント付近の impact を置き換え、二重追加しない。
- 速度カーブは「キル位置にスロー点が来る」自己整合条件で解く。出力時間キーの速度積分がキルの出力位置自身を変えるため、元の等速クリップ上の出力位置をそのまま保つことは一般にはできない。適用後は `timeMap.invert(kill source offset)` と impact の `at` が一致する。
- 密度は impact 総数だけでなく shake・flash・速度変化を別集計し、10 秒あたりに正規化する。GUI の演出パネルは `密度 x.x/10秒・shake x.x・flash x.x・速度 x.x` を表示し、MCP `inspect_editlist` の `effectDensity` も同じ内訳になった。
- GUI の演出パネルにキルの格（通常/マルチ/クラッチ/最終）と既定型のボタンを置いた。選択キルがあればそのキル、無ければ選択クリップ中央へ 1 クリックで適用する。スタイル JSON の open/save も同じパネルにある。GUI にはキル格の自動推定を入れず、利用者または AI が明示する。

### MCP

- 道具は 7 個から 9 個。追加は `list_styles` と `apply_style` だけ。
- `list_styles` は built-in または `stylePath` の JSON を読み、型・速度カーブ・impact・LUT・予算・検証結果を返す。style file 内の相対 LUT パスは style file の場所から解決する。
- `apply_style` は `clipId`（必要なら `anchorSourceTime`）または `sourceId` + `sourceTime` を受け取り、既存クリップへ適用する。キルがクリップ内に無ければ既定で前 3 秒・後 2 秒のクリップを作る。EditList は原子書き込み後に読み戻して byte 相当の構造が一致することを確認し、transaction receipt・EditList hash・適用結果・密度を返す。検証失敗時は書き込まない。
- stdio 結合試験は一覧 4 件、kill への適用、transaction id、density、再読み込み後の impact 1 件を確認する。

### AMF 品質優先

- `OutputSettings.encoderQuality`（後方互換の serde default は `speed`）を追加し、GUI の出力設定に「速さ優先 / 品質優先」を出した。hardware H.264 の品質優先では direct AMF が `TRANSCODING + Quality`、High profile、CABAC、PCVBR、target bitrate の 1.5 倍 peak、2 倍 VBV、reference frame 2、 filler/HRD なしを使う。速さ優先は従来どおり `TRANSCODING + Speed`、Baseline、CBR、reference frame 1、filler/HRD ありで、既存計測の設定を変えない。
- 当初 `EnablePreAnalysis` / `RateControlPreanalysisEnable` を品質優先で有効にしたが、この環境（RX 9070 XT、AMF runtime 1.5.3.0）では ONNX Runtime 初期化ログのあと amffi の null pointer dereference でプロセスが落ちた。配布物に入れられないため両方は無効のままにした。`HighMotionQualityBoost` も pre-analysis 系の不安定な領域なので使わない。代わりに Quality preset + PCVBR + High/CABAC + reference 2 を使う。
- CLI 明示の `--amf-preset` は従来どおり優先する。EditList の `encoderQuality=quality` は CLI が既定の `transcoding-speed` のときだけ `transcoding-quality` へ切り替える。report の encoder name は実際に使った preset を使う。

### 画質・速度比較

条件: RX 9070 XT、1920x1080p60、4 秒・240 フレーム、H.264 target 12 Mbps、audio mute、`testsrc2` を x264 CRF 1 High profile/B frame なしで作った入力を decoded input 自体を参照として ffmpeg の `psnr`/`ssim` filter で比較。測定は同じ EditList・同じフレーム範囲・直列 1 回。成果物と生ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\amf-quality\`（`measurement-summary.json`、入力、両出力、render/psnr/ssim log）。PSNR/SSIM は lossless ではなく CRF 1 入力を参照にした再エンコード劣化の値で、投稿画質の絶対評価ではない。品質優先は peak 18 Mbps・VBV 24 Mbps を許すため、file size の増加も品質差の一部である。

| モード | AMF readback | wall elapsed | realtime | file size | PSNR avg / Y | SSIM All / Y |
|---|---|---:|---:|---:|---:|---:|
| 速さ優先 | Speed・Baseline・CBR 12/12 Mbps・ref 1 | 0.803 s | 4.98x | 7,107,827 B | 24.7916 / 23.8865 dB | 0.966597 / 0.974074 |
| 品質優先 | Quality・High・CABAC・PCVBR 12/18 Mbps・ref 2 | 1.171 s | 3.42x | 7,654,609 B | 24.8184 / 23.9043 dB | 0.968812 / 0.975763 |

この短い高負荷サンプルでは品質優先は +0.027 dB PSNR・+0.002215 SSIM で、速度は 4.98x から 3.42x へ低下した。差は小さいが方向は一貫し、readback 上は意図した encoder 設定に切り替わっている。長尺・実ゲーム画面での差は今後の実素材計測で確認する。

### 回帰試験

- `hl-editlist`: 既定 4 型の検証、style JSON round-trip、相対 LUT 解決、kill への適用でクリップ/timeMap/impact/LUT/密度ができること、再適用で impact が増えないこと、速度変化込みの EditList 検証。
- `hl-render`: `encoderQuality` が `transcoding-quality` を選び、CLI 明示 preset が優先されること。既存 AMF mock/fault injection と実 AMF render tests は従来どおり。
- `hl-mcp`: 9 道具の列挙、`list_styles`、kill への `apply_style`、transaction/readback/density。
- 最終検証: `powershell -File tools/rust-check.ps1` が build / clippy / fmt / deslop / test まで完走し、末尾は `OK: build / clippy / fmt / deslop / test all passed`。最終 binary で EditList の `encoderQuality=quality` が report encoder `amf-transcoding-quality` と AMF readback `quality_preset=2` を出すことを確認した。



## 2026-11-29: 長尺実素材の書き出し品質と alhazen 枠数 patch（hl-u11）

### 長尺実素材での encoder 比較

条件: `D:\obs\sample-13.mp4`（読み取り専用、2560x1440・240fps・HEVC・BT.709）から 4 シーン 16 秒ずつ、計 64 秒・3840 フレームの Edit を作った。シーンは解析 JSON の motion/sceneChange/killfeed から、静止（100-116s）・速いパン（50-66s）・フラッシュ/シーン変化（68-84s）・キルフィード（118-134s）を選んだ。キルフィード部には u4 の impact（punch/shake/flash）を 3 回入れ、全クリップは windowed 5-tap equal、出力は 2560x1440p60 H.264 24 Mbps mute。レンダリング直後・encoder 直前の NV12 を `--frames-raw-nv12` で 1 回だけ採取し、各出力との差を ffmpeg `libvmaf`（vmaf_v0.6.1）で見た。raw dump は frame ごとの GPU readback + 約 20 GiB 書き込みを伴うため速度計測からは分け、AMF speed は raw dump なしで別途測り直した。binary は rust-check が作る shared debug binary。成果物と生ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-u11-quality\`（`measurement-summary.json`、各 render/VMAF/GPU log、`reference.nv12`）。

| encoder / preset | realtime | bitrate | VMAF mean / min | GPU video engine avg | VRAM avg / max |
|---|---:|---:|---:|---:|---:|
| AMF direct `transcoding-speed` | 1.41x | 24.014 Mbps | 93.701 / 69.98 | 49.9% | 255 / 295 MiB |
| AMF direct `transcoding-balanced` | 1.40x | 24.014 Mbps | 93.701 / 69.98 | 49.0% | 259 / 295 MiB |
| AMF direct `transcoding-quality` | 1.01x | 24.144 Mbps | 95.441 / 84.08 | 50.9% | 255 / 295 MiB |
| MF SinkWriter | 1.17x | 24.012 Mbps | 96.559 / 72.12 | 50.6% | 281 / 600 MiB |

シーン別 VMAF mean:

| encoder / preset | 静止 | 速いパン | フラッシュ | キルフィード |
|---|---:|---:|---:|---:|
| AMF speed / balanced | 94.517 | 93.995 | 94.561 | 91.844 |
| AMF quality | 96.453 | 94.560 | 95.862 | 95.084 |
| MF SinkWriter | 96.518 | 97.932 | 96.357 | 95.494 |

所見:

- AMF speed と balanced は出力ファイルが byte 同一（SHA-256 `588b0a34…d65eb`）で、速度も同じだった。readback 上 `quality_preset` は 1/0 に分かれているが、この RX 9070 XT + AMF 1.5.3.0 では同じ bitstream になった。
- AMF quality は High/CABAC/PCVBR/ref 2 へ実際に切り替わり、全体 +1.74 VMAF、キルフィードでは +3.24 VMAF 改善した。代わりに 1.41x から 1.01x へ遅くなる。
- MF SinkWriter は今回の材料では最も mean VMAF が高く、AMF quality より速かった。ただし VRAM max が約 600 MiB（AMF の約 295 MiB の 2 倍）に跳ね、encoder 名・詳細設定が readback できず profile も Baseline のままなので、品質が材料依存で再現するかの確認が要る。min VMAF はフラッシュ境界で 72.12 まで落ち、AMF quality の 84.08 より低い。
- 既定プリセットは今回は変えない。speed は最速だが品質が劣り、quality は品質が上がるが 1x 前後まで落ち、MF は mean は良いが VRAM と制御性に懸念がある。どれも全面的に優位ではないため、現行の speed 既定 + 最終成果物向けの quality 選択という u4 の形を維持する。次に見直すなら、MF の VRAM 急増と encoder 設定 readback を調べてから backend auto 優先順を測定ベースで決める。
- 計測では `hl-render` に一時的な `--frames-raw-nv12` 計測口を入れ、parallel / smart-render child には継承させず、8-bit NV12・偶数サイズだけを採取した。encoder 直前 reference を取る診断用であり、アプリ本体の常設機能としては残していない。再現用 patch は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-u11-quality\raw-nv12-instrumentation.patch` にある。

### alhazen frame pool / MF conversion ring patch

`pity-zxcv/alhazen-core` のローカルクローン `%LOCALAPPDATA%\ClipTrim-dev-artifacts\alhazen-fork\` に、設計書どおり `PlayerConfig::frame_pool_len` / `conversion_ring_len`（`None` は backend 既定）、`OutputPrefs` の 2 値、MF decoder の `with_buffer_sizes`、可変 `FramePool::with_keep`、MF staging/pending ring の可変化を patch として用意した。fallback/reopen/backend switch で値が失われないようにし、ring 1/2/6/12 で EOF drain と processor recreate、HDR fallback を通る試験を足した。fork には push していない。ローカル commit は `60cf2a87eee1ec4ba22256c3711f090717f13733`。アプリ側の依存 revision も変えていない。

BGRA 1 フレームと、既定 ring6/pool8 から減る上限の見積もり（queue や renderer が保持する `Arc` は別）:

| output | 1 frame | ring2/pool4 で減る上限 | ring3/pool4 | ring3/pool6 |
|---|---:|---:|---:|---:|
| 2560x1440 | 14.0625 MiB | 112.5 MiB | 98.4375 MiB | 70.3125 MiB |
| 1920x1080 | 7.910156 MiB | 63.28125 MiB | 55.371094 MiB | 39.550781 MiB |
| 1280x720 | 3.515625 MiB | 28.125 MiB | 24.609375 MiB | 17.578125 MiB |

preview が 720p なら ring3/pool4 でも約 24.6 MiB、1080p full-size なら約 55.4 MiB 減る計算。ring を下げると Map 待ちが増え得るため、アプリ側値は fork 取り込み後に decode throughput と drop を測って決める。

## 2026-11-30: MCP の AI 操作性（hl-u9）

### MCP batch / scaffold / kill / beat

- `analyze_media_batch` を追加し、1 回の呼び出しで最大 32 件を解析する。並行数は CPU 数から決めた既定値と利用者指定の小さい方を使い、GPU/CPU 保護のため hard limit は 4。`get_analysis_batch_status` が `jobId` ごとの total/completed/failed/running/pending/ratio と item ごとの cache/error/analysis を返す。解析本体は `hl-analysis::analyze_cached` の共有 cache（path+size+mtime+options）を使い、workspace copy は従来どおり残る。
- `analyze_media` と batch response の events には安定な `id`/`eventIndex` を付ける。`scaffold_editlist` は analysis JSON から width/height/fps/duration/colorSpace/sourceType を埋めた EditList を作り、任意で workspace に transaction 付きで書く。`create_clip_from_kill_event` は kill event id と前後秒数だけを受け、analysis media path と EditList source の対応・clamp・既存クリップ再利用・analysisRef を MCP 側で処理する。AI は sourceId/sourceTime を組み立てない。
- `import_beat_markers` / `align_clip_to_beat` を追加した。拍の output timeline 変換は `hl-analysis::audio_track_marker_beats`、marker dedup と clip 作成・beat alignment は `hl-editlist::operations` に置き、MCP は GUI と同じ算法を呼ぶ。`render_proxy_segment` の start/end は optional になり、両方を省略するとタイムライン全体を低品質 proxy で確認できる。end が timeline を超えた場合は timeline 末尾へ clamp して response に記録する。
- MCP error は JSON-RPC error の `data` に `code` / `field` / `message` / `next` / `retryable` を入れる方向に統一した。未知 event id では valid kill event id の例、validation 失敗では validation errors を返す。

### 試験

- stdio integration test で 15 道具の列挙、batch 完了と進捗照会、shared cache の再利用、metadata scaffold、kill event id からの clip 作成/再利用、beat import/align、whole-timeline proxy、artifact の非上書きと相対パス rebase、構造化 error を確認する。
- 最終検証は `powershell -File tools/rust-check.ps1` の完走結果を報告に添える。

### 残課題

- 現時点では `hl-app` 側に GUI 用の `create_clip_from_event` / beat import / beat align / audio beat mapping の実装が残っている。`hl-editlist::operations` と `hl-analysis::beatmap` は GUI と同じ手順を写した共有実装だが、hl-app は u7 で分割中のため今回は触らず、hl-app 本体を共有実装へ寄せる重複解消は u7 完了後に行う。

## Dogfood follow-up（2026-11-29）

GUI/MCP で実素材 4 本から highlight Edit を通し作りした記録を `docs/highlight-dogfood.md` に追加した。dogfood で見つかった小さい問題として、解析対象 source の focus 順、古い clip index での style 適用失敗、style 適用後の output time が clip-local だった問題、MCP write verification の過剰な厳密等値を修正した。大きい課題（アクセシビリティ、kill 候補の整理、batch beat alignment、MCP batch/scaffold API）は同文書に提案として残した。

## 2026-11-29: hl-app の構造分割（hl-u7）

- 振る舞いと公開名を変えずに `hl-app` の大きなファイルを責務別へ分けた。`app.rs` は shared state/types を残す `app/mod.rs` と、入力・WorkEvent・lifecycle の `runtime/`、playback、preview、project、analysis、export、描画の `view/` に分けた。`panels.rs` はパネル別、`view.rs` は layout/timeline/speed に分け、`render_center` だけを view の合成点へ残して layout との相互依存を避けた。
- `model.rs` は EditList の状態と公開型を `model/mod.rs` に残し、永続化・timeline・undo/redo・clip 編集・speed key・audio・marker・effect・設定・event/beat 操作へ分けた。`EditorModel` の公開メソッド名と `hl_app::model` / `hl_app::app` から見える試験用 API は変えていない。
- 下位層の media key/waveform/scan/probe を `media_state.rs` と `scan.rs` に寄せ、project→analysis/runtime、project 内部、view 内部に出た module cycle を依存方向の整理で解消した。`EditorModel` の操作面が元から広いことは公開 API を変えられない今回の範囲では縮められないため、既存 architectural debt として `shallow-module hl_app::model` を lint baseline に記録した（新規の cycle/tangle ではない）。
- 分割後は `crates/hl-app/src` 12 項目、`app/` 10 項目、`model/` 11 項目で、hl-app 内の最大ファイルは `app/analysis/ops.rs` の 844 行。`media`・`media_key`・`preview_audio` は公開名を保ったまま `src/media/` に集め、目標の 1 ファイル 1200 行以下・1 フォルダー 12 項目以下を満たす。
- 検証: `powershell -File tools/rust-check.ps1` が build / clippy / fmt / deslop / test まで完走。実アプリを `--demo --background` で起動し、実録画の preview・速度カーブ・3 クリップの timeline・side panel が描画されることを `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-app-split\hl-app-after-split.png` で確認した。

## 2026-11-29: 描画・音声・書き出し品質バグ（hl-v2）

対象は review 追加案 #2/#4/#5/#9。変更は `crates/hl-render` に限定した。実験成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v2-quality\`、比較用の u11 成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-u11-quality\`。

### 実装

- **#2 atlas 境界**: `blend.rs` の Y plane / chroma plane を別々に mirror + half-texel clamp し、双線形サンプルが atlas 内の隣接 slot や黒い余白へ出ないようにした。shake/rotation では逆写像した出力隅が source frame に収まる程度まで zoom を足す自動 overscan（2x cap）を加え、identity transform には何もしない。大きすぎる平行移動は zoom だけでは救えないので、その場合も mirrored edge が deterministic fallback になる。明暗が交互に変わる 320x192 素材で作った before/after/absdiff 証跡は `atlas-proof/atlas-frame010-before-after-diff.png`。before の右端に出た隣接 slot 由来の緑縞は after では消え、残る輝度縞は NV12 conversion 側の 1-2px 誤差に限定された。回帰試験は `windowed_uniform_frames_do_not_bleed_across_atlas_slot_edges`。
- **#4 音声**: 0.85x–1.15x の beat alignment は無音化せず linear interpolation で game audio を resample する。強 slow/fast は従来どおり無音だが、authored `Impact` の 80ms 前から 1.2s 後までは原速 one-shot として残し、銃声/キル音の transient を保持する。decode range も同じ分だけ余白付きで読む。clip 境界・one-shot 境界・mute 切替は 15ms ramp、music ducking は 20ms attack / 80ms release の smoothstep にした。試験は `keep_resamples_moderate_beat_alignment_speed_instead_of_muting`、`strong_slow_keeps_original_rate_impact_one_shot`、`ducking_uses_attack_and_release_ramps`。
- **#5 GOP/IDR**: AMF は `IDRPeriod` だけに依存しない。実機では `Usage`/`Init` が million-frame default を復元し、post-Init の readback も期待どおり変わらないことがあった。AMF の per-submission 仕様に合わせて `IDRPeriod=0` にし、2 秒ごとの input surface で `ForcePictureType=IDR`・`InsertSPS`・`InsertPPS` を立てる方式にした。SPS/PPS を伴わない Force だけでは non-random-access I slice になる実機挙動があったため、この組み合わせが必要だった。MF は output media type の `MF_MT_MAX_KEYFRAME_SPACING`、`CODECAPI_AVEncMPVGOPSize`、GOP boundary での `CODECAPI_AVEncVideoForceKeyFrame` を併用する。5 秒 probe では AMF/MF とも 0,2,4s に sync sample、64 秒実素材では両方 0,2,...,62s の 32 keyframes になった。
- **#9 pipeline reuse**: clip ごとの `FrameStore`/`Blender`/`Nv12Converter` 再構築をやめ、input size/format/colorimetry・output size/bit depth/transfer・clip LUT が同じなら `ClipPipeline` を再利用する。decoder stream も同じ source で次の decode start へ自然に進める場合だけ継続し、backward jump や別 source では store を reset して安全に作り直す。`preview_playback` は input bit depth に応じた 8-bit/P010 frame store を作り、effective colorimetry を Blender へ渡すため、10-bit HDR input を既存の BGRA SDR preview へ tone-map できる。HDR preview regression は `hevc_main10_pq_output_is_tagged_and_p010_input_tone_maps_to_sdr` 内で確認する。

### u11 実素材との比較

条件は u11 と同じく `D:\obs\sample-13.mp4` から 4 シーン 16 秒ずつ、計 64 秒・3840 フレーム、2560x1440p60 H.264 24 Mbps mute。reference は u11 の encoder 直前 NV12 dump。今回の値は final GOP 実装後に測り直した。

| encoder | u11 realtime | v2 realtime | speed変化 | v2 bitrate | v2 VMAF mean / min |
|---|---:|---:|---:|---:|---:|
| AMF speed | 1.409x | 1.820x | +29.2% | 24.012 Mbps | TBD |
| MF SinkWriter | 1.169x | 1.595x | +36.4% | 24.013 Mbps | TBD |

速度改善は decoder/blender/converter/framestore reuse によるものだが、今回は同時に 2 秒 GOP 強制の encoder コストも入っている。つまり単独の reuse 効果ではなく、品質修正込みの end-to-end before/after として読む必要がある。VMAF の min は killfeed の impact/flash 区間に集中する。v2 は意図的に impact へ overscan を足すため、u11 reference と完全に同じ画素ではない点に注意。
