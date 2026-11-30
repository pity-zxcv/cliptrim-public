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

## 2026-11-29: キルフィード GPU ROI・長区間抽出・低確信度サルベージ（hl-v6）

### 実装

- キルフィード検出の opt-in 経路では全画面縮小画像からの切り出しをやめ、D3D11 compute shader が Y/UV plane から通常の解析縮小画像とキルフィード ROI を別々に作る。ROI は全画面正規化座標 `x=0.66, y=0.06, w=0.34, h=0.22` で、2560x1440 入力では 434x158 の RGB になる。160px など小さい全画面解析幅を選んでも ROI 解像度は落ちない。ROI 座標は shader 定数で検証し、負値・非 finite・1.0 を超える矩形は fail-closed にする。
- `TimedRgbFrame` は通常縮小画像と `killfeed_roi` を一緒に持てる。既定経路では legacy full-frame を使い、ROI は opt-in 時だけキルフィード検出・証拠画像に使う。`KillfeedFrame` は画像の全画面正規化 source rect を持ち、レーン座標は供給された画像が全画面縮小でも ROI クロップでも同じ全画面座標から写像する。
- `extract_video_frames` は 4 秒を超える target gap で連続デコードをやめ、キーフレーム/デコード順対応から必要区間だけを再シークしてデコードする。密集 target では従来どおり連続デコードし、backpressure・drain・cancel の終端を区間ごとに行う。`examples/measure_frame_extraction.rs` は sparse target と 4fps dense target の抽出時間を比較する。
- opt-in の v6 tracker はレーン fingerprint の ordered DP matching を保ちつつ、上行移動を許し下行移動を拒否する。新規行は既存行より上でもアクティブ行数が増えたときに作る。一方、行数が増えていないときに、直前まで見えていた未一致トラックと同じレーンまたはそれより上へ現れた行はシフト断片とみなして再種しない。古い行の減光と入れ替わる本当の下位新規行は残す。最後の高スコア行は round/clip 境界で全確認帧数に足りなくても rescue するが、弱い未確認行は rescue しない。
- opt-in の高解像度 ROI ではエージェント顔・髪の黄色っぽい画素まで残るため、自分キル黄色枠は従来の局所集中度だけでなく列方向の連続 yellow run でも認める。細い枠は基準サイズ換算で画素数が小さくなるため、垂直連続性がある場合は局所画素閾値を下げた。行頭 10% 未満の portrait 領域は attacker 側の黄色票にしない。
- アプリ側は confidence 0.80 未満の未確認・非手動 own kill を通常候補と混ぜず、末尾の「要確認 N 件・採用は利用者が決めます」帯に出す。行ラベルは `要確認・` 始まり、確認ボタンはこの帯の選択時だけ `採用` になる。検出器の採否ではなくレビュー導線であり、採用は利用者操作だけで確定する。

### 評価セット拡張とラベル手順

`D:\obs` は読み取り専用で走査した。既存 6 fixture のうち `sample-15.mp4` は媒体が `D:\obs` に残っていないため、検出器変更後の再解析ができない。追加候補は 2560x1440 HEVC 240fps・約179秒の 11月 replay で、走査結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6-killfeed\eval-set-inventory.md` にある。

ラベル手順は次のとおり。対象は commit せず、コンタクトシートも `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6-killfeed\label-scan\` に置く。

```sh
ffmpeg -hide_banner -loglevel error -ss 0 -t 180 -i "D:/obs/<media>" \
  -vf "crop=870:316:1690:86,scale=435:158,fps=2,tile=4x15" \
  -frames:v 6 "<artifact-dir>/sheet%02d.png"
```

crop は 2560x1440 における ROI `x=0.66,y=0.06,w=0.34,h=0.22` の整数近似で、1 tile は 0.5 秒、1 sheet は row-major に 30 秒、6 sheet で 180 秒を見る。`labeled/sheetNN.png` は各 tile に秒数を重ねた確認用である。行が視認できるようになった時刻を 0.5 秒単位で記録し、黄色強調が attacker 側なら `ownKill`、victim 側なら `ownDeath`、それ以外のキル行は `otherKill` とする。ラウンド開始 UI・スコアボード・中央装備表示はキルフィード行に数えない。同時表示の複数行は同時刻の重複イベントとして数える。

この手順で `Replay 2026-11-29 10-34-28.mp4` に 15 行（`ownKill` 1・`ownDeath` 2・`otherKill` 12）を付け、`crates/hl-analysis/tests/fixtures/sample-16.killfeed-labels.json` へ追加した。先頭ですでに見えている行は初出時刻を推定できないため 0.0 秒とした。`sample-17.mp4` も走査したが fixture 化は未了である。

### 計測

評価コマンドは `hl_killfeed_eval <labels-json> <media-mp4> [artifact-dir] [sample-width] [sample-fps]` で、今回は full-frame `160`・`4fps`。ROI は full-frame 幅に依存しない。±0.5 秒 greedy 対応は従来どおり。生 JSON・証拠画像・runner は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6-killfeed\eval-v6-final\` にある。

| material | rows TP/FP/FN | rows P/R/F1 | own TP/FP/FN | own P/R/F1 |
|---|---:|---:|---:|---:|
| 2026-11-23-0335 | 18/0/4 | 1.000/0.818/0.900 | 7/0/1 | 1.000/0.875/0.933 |
| 2026-11-23-2135 | 15/2/1 | 0.882/0.938/0.909 | 3/0/0 | 1.000/1.000/1.000 |
| 2026-11-25-0624 | 15/1/0 | 0.938/1.000/0.968 | 5/1/0 | 0.833/1.000/0.909 |
| 2026-11-25-0720 | 16/4/4 | 0.800/0.800/0.800 | 4/1/3 | 0.800/0.571/0.667 |
| 2026-11-26-2051 | 14/1/0 | 0.933/1.000/0.966 | 6/1/0 | 0.857/1.000/0.923 |
| 2026-11-29-1034（新規） | 15/0/0 | 1.000/1.000/1.000 | 1/0/0 | 1.000/1.000/1.000 |
| 既存 5 本 aggregate | 78/8/9 | 0.907/0.897/0.902 | 25/3/4 | 0.893/0.862/0.877 |
| 再解析可能な 6 本 aggregate | 93/8/9 | 0.921/0.912/0.916 | 26/3/4 | 0.897/0.867/0.881 |

比較用の Phase 3f 既存 5 本（11/27 を除く再解析可能分へ換算）は rows TP/FP/FN 84/4/3・P/R/F1 0.955/0.966/0.960、own 27/1/2・0.964/0.931/0.947 だった。したがって今回の最終値は own recall・rows recall が下がり、FP も増えており、閾値変更の採用条件「6 本評価で FP が増えない」は満たせなかった。11/25 07:20 の FP の多くは性能 HUD に重なった実在行をラベルより早く拾う timing/labeling 差だが、評価ルール上は FP として残る。0624/1126 の lane shift 断片、0720 の複数行同時入れ替わり、0335 の短間隔連続行は未解決である。

新規 11/29 10:34 では rows precision/recall とも 1.0、own kill も 1/1 を検出できた。これは高解像度 ROI と黄色 run が未知素材へある程度一般化することを示すが、既存 5 本の悪化を相殺するものではない。解析 wall time は 180 秒素材あたり 48.9–61.0 秒（約 3.0–3.7x realtime、exe 起動・decode・GPU scale/readback・評価 JSON 出力込み）だった。sparse extraction 用の測定例 `measure_frame_extraction` を追加したが、今回の最終計測は end-to-end 解析時間であり、dense 比較の正式値は残課題とする。

### 2026-11-29 追試: 悪化原因の切り分けと既定経路の復元

初回評価は baseline 条件を壊していた。`sample_width=160` は ROI 有効時の補助画像幅で、legacy full-frame 比較には使えないため、既定を 480px/4fps full-frame へ戻し、キルフィード検出を `KillfeedAnalysisMode` で切り替えられるようにした。既定は `LegacyFullFrame`（phase3f tracker・480px 全画面縮小）。`TrackerV6FullFrame`、`LegacyRoi`、`RoiV6` は評価用 opt-in で、cache key にも mode を含める。アプリ/MCP の既定解析は `AnalyzeOptions::highlight_video()` 経由で legacy のままである。

同一 6 本・同一抽出フレームで 4 経路を切り分けた。`legacy-fullframe` は既存 5 本 aggregate rows 84/4/3・own 27/1/2 で Phase 3f baseline を厳密に再現し、新規 11/29 10:34 でも rows 15/0/0・own 1/0/0 だった。したがって sparse extraction を含む現在の decode/scaler 経路は、少なくとも 4fps dense 評価では baseline 精度を壊していない。

| mode | set | rows TP/FP/FN | rows P/R/F1 | own TP/FP/FN | own P/R/F1 |
|---|---|---:|---:|---:|---:|
| legacy-fullframe（既定） | 既存 5 本 | **84/4/3** | **0.955/0.966/0.960** | **27/1/2** | **0.964/0.931/0.947** |
| tracker-v6-fullframe | 既存 5 本 | 81/4/6 | 0.953/0.931/0.942 | 27/1/2 | 0.964/0.931/0.947 |
| legacy-roi | 既存 5 本 | 83/9/4 | 0.902/0.954/0.927 | 0/0/29 | 0.000/0.000/0.000 |
| roi-v6（初回 v6） | 既存 5 本 | 78/8/9 | 0.907/0.897/0.902 | 25/3/4 | 0.893/0.862/0.877 |
| legacy-fullframe（既定） | 6 本 | **99/4/3** | **0.961/0.971/0.966** | **28/1/2** | **0.966/0.933/0.949** |
| tracker-v6-fullframe | 6 本 | 96/4/6 | 0.960/0.941/0.950 | 28/1/2 | 0.966/0.933/0.949 |
| legacy-roi | 6 本 | 98/9/4 | 0.916/0.961/0.938 | 0/0/30 | 0.000/0.000/0.000 |
| roi-v6（初回 v6） | 6 本 | 93/8/9 | 0.921/0.912/0.916 | 26/3/4 | 0.897/0.867/0.881 |

原因の分離:

1. **tracker の構造変更**は full-frame でも rows recall を落とした。0335 では 21/0/1 → 19/0/3、2135 では 16/0/0 → 15/1/1。短間隔行を上行シフト断片と誤って潰す方向であり、0720 の FP を 1 件減らす代償としても全体 recall が悪い。
2. **GPU ROI 単独**は rows ではほぼ recall を保つが FP を増やし（既存 5 本 4 → 9）、legacy 黄縁判定を高解像度入力へそのまま持ち込むと own kill が全滅した。したがって ROI だけを既定にすることはできない。
3. **黄色 run を含む v6 判定**は ROI 上の own kill を復活させ、1034 では 1/1 を検出した。ただし rows の FP/FN は解消しない。0624/1126 の余分な行断片がそのまま own FP になる。
4. **transition rescue**は 6 本全体で 1 件だけ発火し、その 1 件は TP ではなく 2135 の FP だった。TP 改善が確認できないため rescue は削除し、確認帧数ルールを legacy と同じに戻した。
5. **sparse extraction**は評価抽出が 0.25 秒間隔で連続している限り 1 つの dense segment になり、今回の P/R 差を作らない。長区間シークは別途 `measure_frame_extraction` で sparse/dense の同一 presentation index の画素 hash を比較するようにした。
6. **低確信度サルベージ**は detector の採否を変えない UI レビュー導線なので P/R に影響しない。通常候補へ混ぜず、利用者が採用を決める要件はそのまま残す。

素材別の既定/new-path 対応（rows と own の TP/FP/FN）:

| material | legacy-fullframe rows | roi-v6 rows | legacy-fullframe own | roi-v6 own |
|---|---:|---:|---:|---:|
| 2026-11-23-0335 | **21/0/1** | 18/0/4 | **7/0/1** | 7/0/1 |
| 2026-11-23-2135 | **16/0/0** | 15/2/1 | **3/0/0** | 3/0/0 |
| 2026-11-25-0624 | **15/0/0** | 15/1/0 | **5/0/0** | 5/1/0 |
| 2026-11-25-0720 | **18/4/2** | 16/4/4 | **6/1/1** | 4/1/3 |
| 2026-11-26-2051 | **14/0/0** | 14/1/0 | **6/0/0** | 6/1/0 |
| 2026-11-29-1034 | **15/0/0** | 15/0/0 | **1/0/0** | 1/0/0 |

この結果、既定経路は baseline と同じ精度へ戻し、ROI/v6 tracker は既定では使わない。追試後の修正として、full-frame 入力では v6 tracker の画素数正規化を無効にして legacy と同じ生画素数を使い、ROI 上の列数換算で掛ける/割るを誤っていた left-edge と x-max の換算を修正した。これらは opt-in 精度の是正であって、既定の legacy 判定には入らない。0335 の短間隔同時行、0720 の複数行同時入れ替わり、ROI 上の lane-shift 断片は未解決である。

切り分け用 runner は共有 target の exe を直接実行せず、`%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6\bin\hl_killfeed_ablate.exe` へコピーして実行した。生 JSON・素材別 4 mode 表は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6-killfeed\ablation\`、集計表は `ablation-table.txt` にある。1 素材あたり 49.5–67.8 秒で 4 mode を評価できた（同一 decode 済みフレームを使い回す `hl_killfeed_ablate`）。

修正後の同一 6 本 validation でも既定値は変わらず rows 99/4/3・P/R/F1 0.961/0.971/0.966、own 28/1/2・0.966/0.933/0.949（既存 5 本では rows 84/4/3、own 27/1/2）だった。rescue 削除後の opt-in `roi-v6` は rows 93/6/9・own 26/3/4 で、初回 v6 より FP は 8→6 へ減ったが recall は改善せず baseline 条件を満たさない。`tracker-v6-fullframe` は rows 96/4/6・own 28/1/2 で、FP は baseline と同じでも recall が下がる。したがって ROI/v6 は引き続き既定 off の評価用経路である。生 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6-killfeed\ablation-fixed\`、集計は `ablation-fixed-table.txt` にある。

sparse extraction の実測では、11/29 10:34 の 180 秒素材で 4 点 sparse target が 0.855 秒、4fps dense target が 46.629 秒（54.6x）だった。sparse で再シークした presentation index と dense 連続デコードの同 index は full-frame/ROI とも画素 hash が一致し、`sparseMatchesDenseDecode=true` だった。評価解析自体は 0.25 秒間隔の dense target なので、この再シーク経路は今回の P/R 差の原因ではない。結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v6-killfeed\frame-extraction-1034\frame-extraction-measurement.json`。

## 2026-11-29: 既定 legacy tracker の残件修正（hl-w2）

対象は v6 時点で残っていた 0335 の短間隔同時行と 0720 の複数行同時入れ替わり。既定の 480px full-frame legacy 経路だけを変え、ROI/v6 の opt-in 経路は変えていない。調査には decoder 出力と同じ 480px/4fps フレームを `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-w2-killfeed\exact-frames\` に保存し、まず Python replica が既存 baseline を素材別に完全一致させることを確認してから使った。正式な採用判定は Rust 側 `hl_killfeed_eval` の media decode 実行である。

### 採用した変更

- track identity に 8 秒の上限を付けた。通常の確認済み行は 4fps でおおよそ 20 sample（5 秒）で終わる一方、0335 の問題 track は upward lane shift をたどって 39 sample まで延び、152.75 の同時行を吸収していた。8 秒を超えた track には以後の行を一致させず、期限切れ identity は上行シフト断片の duplicate suppression にも使わない。0335 では 152.50 に新しい自分キル行、152.75 に同時の相手キル行が別イベントとして立つ。
- 最下段 lane で最初に検出された自分キルについて、行イベントの時刻は変えず、黄色枠による own attribution の時刻だけを、行が下 2 lane を抜けて lane 3 以上へ進んだ最初の時刻へ遅らせる。0720 の 124.5/125.75 に見える最下段の行は性能 HUD と重なっており、126.0 の重複自分キル 2 件の attribution が片方に潰れていた。行検出そのものの時刻は変えない。

回帰試験は `killfeed_legacy::tests` に 4 件追加した（期限切れ track の DP matching 禁止、期限切れ track を fragment suppression から外すこと、最下段 own attribution の遅延、非最下段では従来時刻を使うこと）。

### 6 本 validation（既定 legacy-fullframe）

| material | rows TP/FP/FN before → after | own TP/FP/FN before → after |
|---|---:|---:|
| 2026-11-23-0335 | 21/0/1 → **22/0/0** | 7/0/1 → **8/0/0** |
| 2026-11-23-2135 | 16/0/0 → **16/0/0** | 3/0/0 → **3/0/0** |
| 2026-11-25-0624 | 15/0/0 → **15/0/0** | 5/0/0 → **5/0/0** |
| 2026-11-25-0720 | 18/4/2 → **18/4/2** | 6/1/1 → **7/0/0** |
| 2026-11-26-2051 | 14/0/0 → **14/0/0** | 6/0/0 → **6/0/0** |
| 2026-11-29-1034 | 15/0/0 → **15/0/0** | 1/0/0 → **1/0/0** |
| aggregate | 99/4/3 → **100/4/2** | 28/1/2 → **30/0/0** |

集計の P/R/F1 は rows が 0.961/0.971/0.966 から **0.962/0.980/0.971**、own kills が 0.966/0.933/0.949 から **1.000/1.000/1.000** になった。rows の FP は 4 のままで増えていない。正式結果 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-w2-killfeed\official-final\` にある。

### 試して採らなかったもの

- track identity 上限を 7.0–7.5 秒相当（28/30 frame）へ短くすると、0335 の 151.5/152.0 に早すぎる replacement が出て、6 本集計で rows 99/5/3・own 28/2/2 と FP が増えた。31–33 frame は同じ結果で、中央の 32 frame（8 秒）を採用した。
- row event 自体を下位 lane から上位 lane へ進む時刻へ遅らせる実験では、0720 は改善する一方、0624 の 150.0 行が 151.25 へ遅れて rows 15/0/0 → 14/1/1、own 5/0/0 → 4/1/1 に悪化した。行イベントの遅延は採用せず、own attribution だけの遅延に限定した。

0720 の rows 側には引き続き 123.50/155.50/159.00/170.00 の FP と、126.00 duplicate row・158.00 otherFeed の FN が残っている。own kills は全 6 本で FP/FN 0 になったが、複数行同時入れ替わりの row 検出自体は未解決である。2026-11-29-1038 は既存 fixture が無く、今回は評価集合へ追加していない。


## 2026-11-30: キル検出の holdout 過学習チェック（hl-w4）

w2 で調整に使った 6 本とは別に、D:\obs から 6 本（2026-10-20-0231 / 10-22-1510 / 11-16-2320 / 11-17-1826 / 11-22-2338 / 11-29-1038）を選び、検出器出力を見ずに 2fps の killfeed ROI コンタクトシートと拡大クロップでラベルした。fixture は `crates/hl-analysis/tests/fixtures/valorant-replay-2026-*.killfeed-labels.json`、集合定義は `killfeed-eval-sets.json` の `validation` / `holdout`。`11-16-2320` は 23-20-05 / 23-20-46 の重複 replay があったため、ROI ピクセル比較で `sample-07.mp4` と確認した。uncertain 行は 0 件だった。評価は現 master の既定 `legacy-fullframe`・480px・4fps・±0.5s。検出ロジックは変更していない。結果 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-w4-killfeed\eval-holdout\` と `eval-validation\`。

### holdout 6 本（既定 legacy-fullframe）

| material | rows TP/FP/FN | rows P/R/F1 | own TP/FP/FN | own P/R/F1 |
|---|---:|---:|---:|---:|
| 2026-10-20-0231 | 12/0/0 | 1.000/1.000/1.000 | 3/0/2 | 1.000/0.600/0.750 |
| 2026-10-22-1510 | 20/1/1 | 0.952/0.952/0.952 | 8/1/0 | 0.889/1.000/0.941 |
| 2026-11-16-2320 | 19/3/1 | 0.864/0.950/0.905 | 4/0/0 | 1.000/1.000/1.000 |
| 2026-11-17-1826 | 16/3/1 | 0.842/0.941/0.889 | 5/0/0 | 1.000/1.000/1.000 |
| 2026-11-22-2338 | 13/1/1 | 0.929/0.929/0.929 | 4/0/0 | 1.000/1.000/1.000 |
| 2026-11-29-1038 | 15/1/0 | 0.938/1.000/0.968 | 3/2/0 | 0.600/1.000/0.750 |
| **holdout aggregate** | **95/9/4** | **0.913/0.960/0.936** | **27/3/2** | **0.900/0.931/0.915** |
| validation aggregate（再実行） | **100/4/2** | **0.962/0.980/0.971** | **30/0/0** | **1.000/1.000/1.000** |

validation は w2 の最終値をそのまま再現した。holdout では rows が -0.048 P / -0.021 R、own kills が -0.100 P / -0.069 R 下がり、特に own kill の 1.000/1.000 は調整セットへの過学習だったと判断できる。ただし holdout でも row 検出自体は 0.936 F1 を保ち、劣化の大半は own attribution と row tracking の重複である。

### FP/FN の原因分類（修正は未実施）

| 原因 | 該当 | 影響 |
|---|---|---|
| 行の fingerprint 喪失・lane 移動・fade-out 後の再取得による duplicate/fragment | rows FP: 11-16 28.25/146.00、11-17 163.25/165.25、11-22 134.75、11-29 159.75 | rows FP 6。11-29 159.75 は同じ fragment に own attribution も乗り own FP 1 |
| 行の出現アニメーション・性能 HUD 重なりで検出時刻が ±0.5s を超えて遅れる | 10-22: truth 120.00 / pred 120.75、11-16: truth 80.00 / pred 80.75 | それぞれ rows FP+FN 1 組 |
| 同時または短間隔に入る複数行の merge/取りこぼし | 11-17 143.00 の 2 行中 1 行、11-22 138.00 の kill+otherFeed 同時行中 1 行 | rows FN 2 |
| 480px full-frame で黄色 own 枠の vote が弱く、own attribution だけ落ちる | 10-20 50.50/137.50。行自体は TP | own FN 2 |
| アシスト肖像・agent 色などの弱い黄色を own 本体と誤認 | 10-22 4.25、11-29 56.75 | own FP 2 |
| blind ラベルの漏れ（評価後の原因確認で実在行を確認） | 11-17 89.50。84.50 行の expiry と入れ替わる同時刻で、ラベル作製時は count 不変に見えた | rows FP 1 として計上。ラベルは blind 条件を保つため変更していない |

11-17 89.50 を仮に実在行として数える sensitivity では rows は 96/8/4（P/R/F1 0.923/0.960/0.941）になるが、正式値は frozen blind labels に対する 95/9/4 のままとする。own kill 29 件中 27 件は行・ attribution とも合っており、行検出より先に own attribution の信頼性（弱い黄色 vote の閾値・アシスト黄色の排除）と、lane shift/fade-out 中の track identity が次の改善対象である。

### ツール追加

`hl_killfeed_eval_set` example を追加し、`killfeed-eval-sets.json` の named set をまとめて評価して per-media JSON と aggregate JSON を書けるようにした。`KillfeedLabel` は後方互換で `certainty` / `note` を受け、`uncertain` 行を truth から外しつつ ±0.5s 内の予測も採点対象から外す。回帰試験は uncertain 行の rows/own 除外、named set 選択、旧 fixture JSON の読み込み互換をカバーする。

## 2026-11-30: legacy キル検出の仕組み修正実験と blind test 却下（hl-w6）

w4 の holdout 過学習を受け、既存 12 本（validation 6 + holdout 6）で legacy full-frame の修正実験を行った。調査は decoder と同じ 480px/4fps frame を cache し、Python replica が baseline と 10-20 のイベント列を完全一致させることを確認してから使った。frame dump example は `hl_dump_killfeed_frames`（開発用・既定経路ではない）。実験 artifact は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/hl-w6-killfeed/`。

最終的に、実験 detector は blind test で旧 detector を上回らなかったため **既定 detector へは採用しなかった**。`crates/hl-analysis/src/killfeed_legacy.rs` は master `c26187b`（w2/w4 時点）の挙動へ戻し、fixture・ラベル修正・評価補助 example・本記録だけを残す。以下の「開発集合の実験値」は採用版ではなく、却下された実験 detector の値である。

### 実験した変更

- 行が複数 sample 見えなかったあと再出現した場合、減衰・平均済み fingerprint だけでなく、最後に直接観測した fingerprint も一致判定に使う。
- 弱い黄色 vote を拾う vertical-run rescue を track 開始後おおよそ 2 秒だけに限定する。
- `(left_votes >= 2 && left_votes * 2 >= count) || strong_left_votes >= 4` の時間的な一貫性条件で own attribution を立てる。

試して採らなかった構造変更は、memory frames 変更、同一 lane の連続 visible 必須化、count-based bottom-row 作成、若い上位 lane track の block、cosine fingerprint similarity、全期間の vertical-run/runmass rescue である。いずれも 12 本開発集合で少なくとも 1 録画を悪化させたか、own FP/FN を増やした。

### ラベル修正（残す）

w4/w6 の blind fixture は、評価後の原因確認で得た画素証拠がある行だけを修正した。

| material | 修正 | 根拠 |
|---|---|---|
| 2026-10-22-1510 | 120.00 `otherKill` → 121.00 | 4fps exact crop で 120.50 まで行ピクセルが無く、120.75 に初めて完全表示。2fps first-visible 規約では 121.0 |
| 2026-11-16-2320 | 28.00 `otherKill`、145.50 `otherKill` を追加 | zoom/contact sheet で実在行を確認 |
| 2026-11-17-1826 | 89.50 `otherKill` を追加 | 84.50 行 expiry と同時で count が変わらず blind scan で漏れたが、実在行を確認 |
| 2026-11-22-2338 | persistent `otherFeed` を 138.00 → 134.50 | 134.0 death row の下に 134.5 から見え、138.0 まで継続 |
| 2026-11-29-1038 | 159.50 `ownKill` を追加 | 154.5 行 fade 後に黄色枠の `Cilly -> クローヴ` 行が新規に見える |

### 開発 12 本では効いたが一般化しなかった実験値

w4 baseline は validation rows 100/4/2・own 30/0/0、holdout rows 95/9/4・own 27/3/2 だった。却下した実験 detector の Rust 実装では次のとおりだった（TP/FP/FN）。

| material | rows | own |
|---|---:|---:|
| validation aggregate | 100/4/2 | 30/0/0 |
| holdout aggregate | 101/3/2 | 30/0/0 |
| **12 本合計** | **201/7/4** | **60/0/0** |

holdout では w4 baseline より rows TP +6・FP -6・FN -2、own TP +3・FP -3・FN -2 で、12 本のどの録画でも悪化しなかった。しかし、この改善は blind test に一般化しなかったため採用しない。

### blind test 集合とラベル手順

調整終了後に、既存 12 本へ一度も入れていない 4 本を録画 inventory から選んだ（内容や detector 出力は選択に使っていない）。

1. `sample-03.mp4`
2. `sample-04.mp4`
3. `sample-05.mp4`
4. `sample-06.mp4`

ラベルは detector を見ず、全時間を 1fps contact sheet（行寿命より短い間隔）で走査し、loose frame/row-change aid が示す区間を 2fps tight crop と拡大 keyframe で目視確認した。aid が見落とし、全時間走査だけで見つかった行は **0 件**だった。fixture 48 行中 40 行は確定、8 行は同時多発区間で exact count/own attribution が残ったため `uncertain` とし、標準 evaluator どおり rows/own の truth から外し、±0.5s 内予測も採点しない。`sample-05.mp4` は全時間走査で行が 0 件で、false positive 耐性だけを検査する素材である。

### test 4 本での新旧比較（1 回評価・調整なし）

新実験 detector の test 評価を 1 回行ったあと、採否比較のため旧 detector（master `c26187b`、w2/w4 時点）も同じ fixture で 1 回評価した。旧評価には w4 時点の `%LOCALAPPDATA%/ClipTrim-dev-artifacts/hl-w4-killfeed/bin/hl_killfeed_eval_set.exe`（2026-11-29 23:59、w6 編集前に shared target から copy 済み）を使った。どちらも既定 `legacy-fullframe`・480px・4fps・±0.5s。この比較を見て detector の再調整はしていない。

| material | rows old TP/FP/FN・P/R/F1 | rows new TP/FP/FN・P/R/F1 | own old TP/FP/FN・P/R/F1 | own new TP/FP/FN・P/R/F1 |
|---|---:|---:|---:|---:|
| 2026-11-01-0326 | 13/5/3・0.722/0.812/0.765 | 13/6/3・0.684/0.812/0.743 | 1/2/2・0.333/0.333/0.333 | 1/2/2・0.333/0.333/0.333 |
| 2026-11-07-1518 | 12/2/0・0.857/1.000/0.923 | 12/2/0・0.857/1.000/0.923 | 2/0/1・1.000/0.667/0.800 | 2/0/1・1.000/0.667/0.800 |
| 2026-11-10-1354 | 0/0/0 | 0/0/0 | 0/0/0 | 0/0/0 |
| 2026-11-13-1432 | 12/1/0・0.923/1.000/0.960 | 12/1/0・0.923/1.000/0.960 | 5/0/1・1.000/0.833/0.909 | 5/0/1・1.000/0.833/0.909 |
| **aggregate** | **37/8/3・0.822/0.925/0.871** | **37/9/3・0.804/0.925/0.860** | **8/2/4・0.800/0.667/0.727** | **8/2/4・0.800/0.667/0.727** |

採用基準は「test 合計で own F1 と rows F1 の両方が旧以上」だった。own F1 は同じ 0.727 だが、rows F1 は旧 0.871 に対し新 0.860 と悪化したため、新実験 detector は却下した。差は 11-01 の rows FP が旧 5・新 6 の 1 件だけで、他の 3 本は新旧一致だった。uncertain 8 行に対応する予測 8 件（うち own 予測 3 件）は evaluator が採点から外した。行ゼロ素材では新旧とも FP 0 だった。

したがって現在の既定 detector は旧来の w2/w4 挙動であり、その blind test 精度は rows P/R/F1 **0.822/0.925/0.871**、own P/R/F1 **0.800/0.667/0.727** である。開発 12 本の w4 baseline（validation rows 100/4/2・own 30/0/0、holdout rows 95/9/4・own 27/3/2）よりも test の own recall は低く、過学習・分布差は解決していない。

### 11-01 での残誤差に関する観察

11-01 の rows TP/FP/FN は旧 13/5/3・新 13/6/3、own は新旧とも 1/2/2 で、test 劣化の中心だった。原因確認は test 評価後の説明用であり、これを見て detector は調整していない。

- 解像度・fps・色空間は開発素材と同じ 2560x1440・240fps・BT.709 で、解像度差ではない。
- 行は通常の cyan/red で、色覚設定による enemy/team 色置き換えは見えない。行の大きさと右寄せ位置も大きく変わらず、HUD scale 差が主因とは見えない。
- 168 秒付近の full frame では、killfeed の下の方の行が `Client FPS` / `Network RTT` / `Shooting Error` の性能 telemetry に重なっている。長い player name を含む行が横に長く、5 行同時表示で縦にも広がるため、telemetry が行右端と黄色枠を遮る。
- detector event は 165.75/166.0/166.75/167.0/169.75/170.75 に過剰分割・遅延しており、truth の 166.0/167.0x2 周辺で fragment/duplicate が起きている。own attribution は新旧とも 166.75/170.75/172.25 に出て、後ろ 2 件が FP になった。truth 3.0 の行も pred 3.75 で ±0.5s を外れ、出現アニメーション/HUD 重なりの影響が残る。
- pink smoke/flash の背景で行内部の team 色コントラストが落ちる区間もある。11-01 と比較した dev 素材はいずれも Split の minimap/景観に見え、性能 telemetry も両方で有効なので、マップや telemetry 設定そのものの差ではない。minimap の向き・見え方は異なるが detector が見る killfeed 行 geometry は同じで、直接原因は dense cascade・長い名前・telemetry 重なりと考える。
- 11-01 には uncertain 行がないため、この劣化はラベル除外の影響ではない。

残件は、密集同時行の exact count/tracking、性能 telemetry との重なり、長い player name による行幅変化、出現アニメーション中の ±0.5s timing、そして own attribution の recall である。次に直す場合は test の数値で逐次調整せず、新しい開発集合と独立 test を用意し直す必要がある。


## 2026-11-30: 画面操作の詰まり・アイドル負荷・部分書き出し再試行（hl-x1）

hl-x1 では next-neon/next-sol の画面側項目を実装した。対象は `crates/hl-app` と、下書き除外の回帰試験に必要な `crates/hl-editlist` だけである。

### アイドル負荷

- `ExternalWatchTick` はこれまで毎秒 EditList 全体を読み、さらにイベント処理の末尾で無条件に `cx.notify()` していた。これを、更新時刻とサイズの stamp が変わった時だけ内容 fingerprint を読む形に変えた。stamp が変わらない限り外部変更フラグの再描画もせず、tick では analysis queue も回さない。サイズと更新時刻を保ったまま内容だけを書き換える攻撃的な更新までは検知しないが、要求どおり監視自体は metadata だけになった。
- `amf_runtime_available` は hl-render 側の runtime probe なので hl-render は変えず、hl-app の preflight 呼び出し側で `OnceLock` cache した。next-neon の指摘どおり probe は hl-render にあったが、変更範囲内では呼び出し側 cache が必要最小だった。
- 計測は shared target の exe を直接使わず、`%LOCALAPPDATA%/ClipTrim-dev-artifacts/hl-x1/bin/` に copy した。空の EditList に約 64 MB の JSON 空白 padding を足した fixture を開き、tools/measure-footprint.ps1 の `idle_cpu_percent_all_cores` を見た。before（修正前 exe）の smoke 値は 2.86%、after は 0.76% だった。大きな EditListで内容再読込が支配的な worst case を作るための fixture であり、通常の小さな EditList では差はこれより小さい。

### 自動下書き

- 下書きプレビューは playback generation と結び付け、少なくとも 1 frame 表示されたうえで自然終了した時だけ confirmation を作る。先頭 frame が出ただけ、停止、error、別 generation の終了では採用できない。next-neon が指摘した「最初の RingReady で previewed になる」事実はコードどおりだった。
- プレビュー中に cluster 除外・hero/style 変更をすると、旧 playback を止めて再生成し、成功時は新しい下書きのプレビューを自動で始める。操作が「停止だけ」になり再度押し直しが必要だった詰まりをなくした。
- 全 cluster を除外して `NoUsableKills` になっても、除外集合は UI state に残し、確認済み状態だけを無効化する。従来は失敗時に新しい除外集合が state へ反映されず、表示中の古い下書きから同じ除外を繰り返すだけで 5 件目以降を戻せなかった。hl-editlist 側には全除外が `NoUsableKills` になる再現試験を追加した。
- 下書きには draft id・生成時の `project_generation`・`EditorModel::revision` を持たせ、preview 完了時の confirmation にも同じ世代を記録する。採用時に現在値と合わなければ「下書きの元の編集が変わっています・作り直してください」として拒否する。next-sol §2-1 の token 方式そのものではないが、GUI 内では draft id + edit generation + preview completion が同じ役割を果たす。MCP 側には既に baseHash/draftHash による previewToken がある。

### 2 形式書き出し

- export worker は 1 件目が失敗しても残りの job を続行し、job ごとの成功 report / error を返す。表示は成功した出力の経路・frames・速度を残し、失敗件数と format label を添える。
- 失敗した job だけを `retry_jobs` に保持し、toolbar の「失敗分を再試行」でその job だけを再実行する。成功済みのもう一方の出力は再描画しない。next-sol §2-2 の指摘どおり、従来は先の失敗で後続 job を止め、成功 report も捨てていた。

### 試験

- `external_watch_reads_contents_only_after_size_or_mtime_changes`
- `cached_bool_once_runs_probe_only_once`
- `auto_draft_confirmation_requires_a_frame_and_complete_playback`
- `auto_draft_confirmation_is_bound_to_the_edit_generation`
- `failed_rebuild_keeps_modification_state_but_invalidates_confirmation`
- `excluding_every_cluster_returns_no_usable_kills`
- `export_outcome_summary_keeps_successes_when_another_format_fails`
- `export_retry_jobs_keep_only_failed_formats`
- `export_outcome_summary_reports_failure_when_nothing_succeeded`

rust-check は shared target lock が長時間解放されず、この記録時点では最終完走できていない。production code は shared target の hl-app.exe までリンク済みで、アイドル計測はその copy で行った。

## 2026-11-30: エンコード/描画品質（hl-y1）

### 実装

- direct AMF encoder を H.264 専用から H.264 / HEVC / AV1 に拡張した。HEVC は VPS/SPS/PPS、AV1 は Sequence Header OBU から `hvc1`/`av01` sample entry を作り、length-prefixed sample へ変換しながら従来どおり ffmpeg を介さず MP4 に書く。AV1 は sequence header と temporal delimiter を sample から外し、key frame を frame header の RAP 判定で sync sample にする。出力 `colr` は `avc1`/`hev1`/`hvc1`/`av01` すべてに書けるようにした。
- `Codec::Av1` を editlist schema / validation / smart-render match / GUI 出力設定に追加した。10-bit output は HEVC/AV1 のみ有効で、direct AMF は 10-bit 時に P010 surface、HEVC Main10、BT.2020 primaries + PQ/HLG transfer を使う。H.264 の 10-bit/HDR は拒否する。iGPU cross-adapter path は H.264 専用なので HEVC/AV1 では warning 付きで dGPU AMF に落とす。
- LUT 補間を hardware trilinear から tetrahedral に変えた。GPU blend shader と CPU validation sample に同じ simplex 判定を実装し、`c001` が混入しないこと・simplex 内の重みを unit test で確認する。
- FP16 intermediate から NV12/P010 への変換で、縮小率 2.5x までは Lanczos2、それ以上は従来の area filter を使う。量子化前に deterministic triangular dither（半 output code）を入れ、8-bit/10-bit 両方で banding を抑える。
- AV1 MP4 input は sample entry metadata と frame count を読めるようにし、decoder には raw OBU sample を渡す。主目的は direct AV1 出力の probe/回帰試験であり、汎用 AV1 編集対応を保証するものではない。

### 実素材 encoder matrix

条件: u11 と同じ 4 シーン 64 秒・3840 フレーム、2560x1440p60、target 24 Mbps、raw NV12 reference に対する ffmpeg/libvmaf。encoder 単体を ffmpeg AMF で測り、アプリ render 時間や GPU copy は含まない。成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-y1\encoder-matrix\`。速度は共有マシン上の wall clock で数 % 以上の誤差があり、特に後半は別 rust-check と重なった。VRAM は 10/30 秒 encode を `%GPU Process Memory%` counter で見たプロセス帰属値で、フルアプリ render pipeline ではない。

| variant | realtime | bitrate | VMAF mean / min | VRAM avg / max |
|---|---:|---:|---:|---:|
| h264 speed CBR | 2.80x | 24.01 Mbps | 97.554 / 62.367 | 28.6 / 57.1 MiB |
| h264 quality PCVBR base | 2.81x | 23.52 Mbps | 98.017 / 86.629 | 39.6 / 79.1 MiB |
| h264 quality + HMQB | 3.13x | 23.52 Mbps | 98.015 / 86.629 | 未測定 |
| h264 quality + VBAQ | 3.12x | 23.51 Mbps | 97.006 / 79.104 | 未測定 |
| h264 quality + VBAQ + HMQB | 2.10x | 23.51 Mbps | 97.006 / 79.104 | 未測定 |
| h264 quality + B-frame x2 | 1.69x | 24.36 Mbps | 98.031 / 87.934 | 未測定 |
| hevc speed CBR | 1.76x | 24.01 Mbps | 97.749 / 81.262 | 27.7 / 57.1 MiB |
| hevc quality PCVBR | 1.14x | 23.91 Mbps | 98.424 / 90.589 | 235.6 / 472.1 MiB |
| av1 speed CBR | 2.84x | 21.77 Mbps | 98.258 / 89.280 | 27.7 / 57.1 MiB |
| av1 quality PCVBR | 0.98x | 24.05 Mbps | 98.493 / 91.062 | 236.2 / 473.6 MiB |

HMQB は base と bitstream が byte 同一、VBAQ+HMQB は VBAQ と byte 同一だった。したがって HMQB はこの材料/設定では効いていない。VBAQ は bitstream を変えるが VMAF mean -1.01・min -7.53 と明確に悪い。B-frame x2 は mean +0.014・min +1.30 だけで速度は 2.81x から 1.69x へ落ちるため既定に入れる価値はない。PA は 1440p60 実素材で ONNX Runtime 初期化後に出力が 13 MiB で停止し、プロセスを終了するまで進まなかった（小さい probe では動く）。RX 9070 XT / AMF 1.5.3.0 では採用できない。

QVBR/HQVBR も試したが、target 24 Mbps に対して AV1 speed QVBR 7.33 Mbps / VMAF 88.997、HQVBR 15.82 Mbps / 95.032、HEVC quality QVBR 6.00 Mbps / 87.660・HQVBR 13.68 Mbps / 95.586 と bitrate を大きく下回り、同ビットレート比較にできない。固定ビットレート出力の既定には使わず、PCVBR/CBR を維持する。CQP は bitrate 制御ではなく投稿向け既定にできないため採用しなかった。

### 既定と投稿先の提案

- H.264 quality の現行構成（PCVBR・VBAQ/HMQB/B-frame/PA なし）はこの matrix でも妥当で、今回新たに既定を変える根拠はなかった。app 互換性と制御性のため既定 codec は H.264 のままにする。
- AV1 speed CBR は H.264 quality より速く、bitrate が低く、VMAF mean/min も高い。YouTube 向けで AV1 対応が分かっている運用なら第一候補。av1 quality は最高品質だが 1x を切るため高画質プリセット専用。
- X/TikTok 向けは ingest 互換性優先で H.264 quality を推す。HEVC quality は AV1 quality に近い VMAFだが 1.14x で quality memory も大きく、互換性の利点が限定的なので明示選択に留める。
- 10-bit/HDR は HEVC/AV1 のみを許す実装とした。実 HDR 素材での end-to-end VMAF/色確認はまだ残っている。

### direct AMF HEVC/AV1 の現状（experimental）

HEVC/AV1 直結は実装したが RX 9070 XT / AMF 1.5.3.0 では完成せず、UI の選択肢から外して `CLIPTRIM_EXPERIMENTAL_AMF_CODECS=1` 設定時だけ出すようにした。schema/editlist には codec を残し、統合試験 `direct_amf_hevc_output_probes_as_hevc` / `direct_amf_av1_output_probes_as_av1` / `direct_amf_hevc_10bit_pq_output_has_hdr_color_metadata` は理由付き `#[ignore]` にしている。H.264 direct AMF と従来の MF fallback は有効なまま。

分かっている症状:

- HEVC: 640x352 NV12・速度/品質どちらでも output worker が `amffi-0.1.0 src/core/interface.rs:74` で null pointer dereference abort になる。test process は `STATUS_STACK_BUFFER_OVERRUN` で落ちる。最初は 320x192 で `set HEVC FrameSize / OutOfRange` が出たが、ffmpeg `hevc_amf` も 320x192 では開けず、640x352 以上では encoder 自体は開けるため、アプリ側 property 名の問題ではない。現行試験は 640x352 に揃えてある。
- AV1: `QueryOutput` が初期化中に `AMF_OK` + null output や `InvalidArg` を返す。null/InvalidArg を not-ready として扱うと abort は避けられるが、最後まで compressed packet が出ず、10 秒間 input queue が進まず `AMF input queue made no progress` になる。
- ffmpeg の `hevc_amf` / `av1_amf` は同じ材料で正常に encode できる。ffmpeg は QueryOutput で data 有無を result code と独立に見て、no-buffer error を EAGAIN 相当として扱い、buffer interface を C で QueryInterface する。

試して解かなかったもの:

- output object null guard、`InvalidArg` の HEVC/AV1 not-ready 化、SubmitInput/QueryOutput/Drain/Terminate の mutex 直列化、amffi QueryInterface cast を避けた AMFBuffer 直接解釈、HEVC/AV1 の HighQuality usage を ffmpeg matrix と同じ Transcoding usage に揃える変更。
- forced keyframe は H.264 と同じく per-input surface property にし、HEVC header / AV1 sequence header 挿入を付けた。HEVC/AV1 の automatic GOP property は AMF release ごとの zero semantics が違うため残してある。
- HEVC/AV1 用 mux 自体は unit test で VPS/SPS/PPS → hvcC、Sequence Header OBU → av1C、length-prefixed sample、sync sample を検証している。失敗は mux 前の encoder output 取得段階である。

次に疑う点（coordinator メモを反映）: HEVC は output data type/property と AMFBuffer IID/キャストまわり、AV1 は必須 property（`ALIGNMENT_MODE`、`USAGE`、`ENCODING_LATENCY_MODE`）・入力 surface alignment（64x16 等）・Drain 扱い。ffmpeg `amfenc.c` は output buffer property `AMF_VIDEO_ENCODER_AV1_OUTPUT_FRAME_TYPE` も参照できるため、OBU parse ではなく driver metadata も keyframe 判定候補になる。再現ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-y1\hevc-usagefix.log`、`*.serial.log`、`*.patched.log`、`av1-isolated-current.log`。

## 2026-11-30: AMF 直結 HEVC / AV1 の復旧（hl-y4）

RX 9070 XT（ドライバー 32.0.32029.2010、AMF 1.5.3.0）で、`amffi 0.1.0` の `QueryOutput` 呼び出しを SDK と同じく null 初期化した出力スロットに差し替えると、HEVC のクラッシュと AV1 の入力キュー停止が解消した。amffi は出力スロットに `MaybeUninit` を使い、`AMF_OK` なら書き込み済みとみなしていた。公式 SDK の `AMFBuffer` IID は amffi と同じで、出力種別の設定・AV1 の Transcoding usage と `NoRestrictions` alignment は現行値で動いた。既存の QueryInterface、入力サーフェス、Drain は利用できた。このバージョンに限定する vtable 回避策を採用し、出力先初期化が upstream で直った時点で標準の呼び出しに戻せる。依存のフォークやレジストリの改変は不要だった。[AMF Component ABI](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/v1.5.0/amf/public/include/components/Component.h) / [AMF SimpleEncoder](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/v1.5.0/amf/public/samples/CPPSamples/SimpleEncoder/SimpleEncoder.cpp) / [FFmpeg AMF](https://github.com/FFmpeg/FFmpeg/blob/master/libavcodec/amfenc.c)

AV1 は出力取得後にも、`av1C` のみに Sequence Header OBU を置くと libdav1d と libaom がサンプルをデコードできない問題があった。ISO BMFF の AV1 バインディングは各同期サンプルの先頭フレームより前に Sequence Header OBU を要求する。AMF が出した Sequence Header OBU をサンプルにも残し、Temporal Delimiter と Padding は除いた。回帰試験では 2 秒の GOP 境界をまたぐ HEVC / AV1 の出力を検査し、全編とシーク後を FFmpeg でデコードする。HEVC Main10 PQ の試験では BT.2020 / PQ / limited のタグも確認する。[AV1 ISO BMFF §2.4](https://aomediacodec.github.io/av1-isobmff/#sampleformat)

映像のみの AV1 MP4 には互換ブランド `av01` が入る一方、AAC を追加する packet mux は `ftyp` を作り直す際に落としていた。AV1 の sample entry があるときに `av01` を付け、音声付きの通常出力を回帰試験に含めた。[AV1 ISO BMFF §2.1](https://aomediacodec.github.io/av1-isobmff/#brands)

実 OBS Edit の 1920×1080p60・4.1 秒を AAC 付きで HEVC / AV1 の SDR 8-bit と PQ 10-bit に書き出した。4 本とも 246 映像パケット、同期 PTS は 0 / 120 / 240。FFmpeg で映像と音声の全編デコード、および 2.05 秒と 4.02 秒からのシーク後デコードが通った。SDR の両コーデックは `playback_bench` の Fast / Full プレビューで 246 フレーム（初期化で 1、ループで 245）を描画した。PQ はビット深度・色タグの確認に SDR 録画を使っており、HDR 実素材での測色は残っている。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-y4\` の `smoke-final.log`、`final-*.probe.json`、`playback-*.log`。

### 実 Edit の比較

u11 / y1 と同じ実 OBS 240fps 素材の 4 シーンを、windowed ブレンドで 2560×1440p60・64 秒・3,840 フレームにした。24 Mbps 指定、音声なし、直結 AMF の直列書き出し。VMAF は u11 の NV12 参照に対して全フレームを採点した。初回は並行ビルドの影響があったため、rust-check 終了後に速度を再計測した。各方式の MP4 は初回と再計測で SHA-256 が一致した。HEVC と AV1 はそれぞれ 3,840 パケット、PTS と DTS が一致し、同期サンプルは 2 秒間隔で 32 個あった。ffprobe の結果は `stream-check.log`、初回と再計測は `pipeline-summary.json` と `timing-repeat/` にある。

| コーデック / 設定 | 秒数 初回 / 再計測 | 実時間比 初回 / 再計測 | 実ビットレート | VMAF 平均 / 最低 |
|---|---:|---:|---:|---:|
| H.264 quality PCVBR | 52.52 / 56.12 | 1.22× / 1.14× | 24.19 Mbps | 94.583 / 0.000 |
| H.264 speed CBR | 34.94 / 34.68 | 1.83× / 1.85× | 24.01 Mbps | 92.906 / 0.000 |
| HEVC speed CBR | 31.36 / 30.77 | 2.04× / 2.08× | 24.01 Mbps | 94.208 / 0.000 |
| AV1 speed CBR | 33.43 / 34.20 | 1.91× / 1.87× | 21.85 Mbps | 94.784 / 0.000 |

全 4 出力で killfeed シーンの同じ 26 フレームが VMAF 30 未満になった。全件を表に含めた。参考としてその 26 フレームを全方式から除いても、AV1 speed 95.347、H.264 quality 95.144、HEVC speed 94.768、H.264 speed 93.459 の順序だった。今回の AV1 speed は H.264 quality より平均 +0.201、ビットレート −9.7% で、書き出しは 1.57～1.64 倍速かった。H.264 speed と比べた速度差は 1～5% だった。VMAF の差は素材と参照を増やして追試できるまでは小差として扱う。

投稿共通の既定は H.264 quality を提案する。AV1 speed は取り込み対応が確認できる投稿先向けの明示選択に適する。HEVC は HEVC 指定や HDR 配信先の候補とする。実機検証は RX 9070 XT の 1 構成で、サービスへの投稿と異なる AMF 世代での検証が残る。UI と自動選択は現行の opt-in を維持する。

### 投稿先

- **YouTube** は通常投稿の推奨が H.264、対応形式に HEVC があり、HDR アップロードでは AV1 と HEVC が推奨される。SDR の横断プリセットは H.264 を使い、YouTube 専用で AV1 を選ぶ場合は取り込み後の再生まで確認する。[推奨アップロード設定](https://support.google.com/youtube/answer/1722171) / [対応形式](https://support.google.com/youtube/troubleshooter/2888402) / [HDR 動画](https://support.google.com/youtube/answer/7126552)
- **X** は Media Studio の投稿仕様が H.264。通常の Web 投稿ヘルプには AV1 / HEVC の受け入れが明記されていないため、H.264 を選ぶ。[Media Studio の投稿仕様](https://help.x.com/en/using-x/media-studio-faqs) / [Web 投稿](https://help.x.com/en/using-x/x-videos)
- **TikTok** の Content Posting API は H.264 を推奨し、H.265 にも対応する。AV1 は対応一覧に含まれない。[Media Transfer Guide](https://developers.tiktok.com/docs/en/content-posting-api-media-transfer-guide)
- **Discord** は MP4 添付で H.264 / HEVC / AV1 を列挙している。受け手の再生環境まで広く考える場合は H.264 を選び、対応環境では容量上限に収める候補として AV1 を選ぶ。[添付ファイルの仕様](https://support.discord.com/hc/en-us/articles/25444343291031-File-Attachments-FAQ) / [Windows のコーデック](https://support.discord.com/hc/en-us/articles/37976724130711-Microsoft-Store-Codecs-for-Discord)

### 回帰試験

`powershell -File tools/rust-check.ps1` は警告・エラー 0 で完走。1,174 件成功、失敗 0、既存ベンチマーク 1 件のみ ignore。y1 で ignore した直結 3 件はすべて有効化して成功し、`render_color_hevc` の 2 件も成功した。末尾は `OK: build / clippy / fmt / deslop / test all passed`。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-y4\rust-check-resume.log`。

### HEVC / AV1 を通常の選択肢に（2026-12-01）

y4 で AMF 直結の HEVC / AV1 が RX 9070 XT で書き出し・デコード・シークまで通ったため、利用者の判断で `CLIPTRIM_EXPERIMENTAL_AMF_CODECS` の制限を外し、書き出し設定で H.264 / HEVC / AV1 を常に選べるようにした。既定は H.264 のまま。投稿先での取り込み、別世代の AMF、HDR 実素材での測色は未確認。
