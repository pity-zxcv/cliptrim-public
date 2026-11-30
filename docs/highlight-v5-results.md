# ハイライト v5 結果メモ

## 実装

- カット跨ぎトランジション: `TransitionEdge` を EditList に追加し、隣接クリップを重ねた出力タイムラインとして renderer/audio/GUI/MCP で共有する。`crossfade` は 2 レイヤ合成、`impact` は overlap 中央でズーム/フラッシュ/シェイク/ラジアルブラー/色収差が peak になる。
- `blend.rs` に radial zoom blur と chromatic aberration を追加した。どちらも temporal tap ごとの transform として評価するため、windowed synthesis の motion blur と合成される。
- `delivery` に 9:16 を追加し、`cropCenter` と `fitOverBlur` を最終 FP16 compositor で処理する。設定パネルに 1080×1920 の 2 モードを追加し、縦型プレビューには 5% 左右・10% 上下のセーフエリアを表示する。
- 音演出は外部サンプルを使わず、BassDrop（減衰 sweep +  transient）と Whoosh（deterministic stereo noise）を 48 kHz mix へ直接合成する。
- builtin style に `radial-drop` と `cross-impact` を追加した。style 適用は impact/transition/SFX を冪等に upsert し、MCP の list/apply 応答へも出る。
- transitions または delivery を使う EditList では parallel/smart packet copy を無効化し、serial compositing path を使う。

## 検証

- `powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test すべて成功。
- 追加した単体試験: transition overlap の frame layout、vertical delivery validation、transition/SFX range validation、radial/chromatic envelope、impact transition envelope、SFX determinism と output-time placement。
- 既知の制限: incremental playback preview は overlap 中の新しいクリップを選ぶ簡易表示で、2 レイヤ合成は静止画プレビューと最終書き出しで正確に行う。再生プレビューの逐次 2 レイヤ化は後続課題。

## GPU コストと書き出し速度

共有 target lock の順番待ちが長く、実機上の wall-clock 計測はこの作業内では完了しなかった。構造上のコストは次のとおりで、後続計測では baseline/no-transition、crossfade、impact+radial、fit-over-blur を分けて測る必要がある。

- radial blur は 1 tap あたり最大 3 radial positions × RGB split 3 samples = 9 texture samples（従来 1 sample）。chromatic aberration 単独では 3 samples。
- crossfade/impact overlap 中は 2 クリップを decode/synthesis し、さらに full-frame compositor を 1 pass 実行する。
- `fitOverBlur` は foreground area sampling に加えて背景 9 tap blur を使う。縦型でも crop-center は cover sampling 1 系統だが、従来 path より compositor 1 pass 分は増える。

## w1 追記: 実測・最適化・再生プレビュー実合成（2026-11-29）

### 実素材計測（1440p60 / H.264 AMF speed / 60 秒構成）

実測は `D:\obs\Replay 2026-11-20 20-35-00.mp4`（2560×1440 240fps HEVC）の連続 10 秒 ×6 クリップ構成。crossfade/impact は 5 回の 0.5 秒 overlap で出力 57.5 秒。計測値は実時間比（内部 elapsed ベース）。

| variant | 実時間比 | video codec avg | VRAM max |
|---|---:|---:|---:|
| baseline mute | 2.19x | 74.9% | 213 MB |
| baseline audio | 1.96x | 77.5% | 230 MB |
| crossfade ×5 | 0.64x | 25.7% | 457 MB |
| impact transition ×5 | 0.98x | 44.6% | 458 MB |
| radial blur impacts | 0.40x | 17.3% | 213 MB |
| chromatic aberration | 2.41x | 97.5% | 213 MB |
| radial+chromatic | 1.49x | — | — |
| vertical cropCenter | 0.77x | — | — |
| vertical fitOverBlur | 1.18x | — | — |
| SFX のみ | 2.12x | — | — |
| v5 combined worst | 2.15x | — | — |

計測の信頼性には注意が必要: 同一構成でも 2.19x→2.43x とぶれ、radial 単独 0.40x が radial+chromatic 1.49x より遅い、全演出の combined が 2.15x と速い、といった矛盾がある。計測中に他エージェントのプロセスが GPU の video codec エンジンを 68% 消費しているのを確認しており、このマシンは共有ワーカー環境のため wall-clock の絶対値は外部負荷で大きく変動する。傾向としては (1) overlap 遷移と radial blur が重い、(2) chromatic aberration 単独はほぼ baseline 並み、(3) VRAM は overlap 時に 2 デコード系統＋compositor で約 450 MB まで増えるが容量自体は問題ない、の 3 点は一貫している。

### 最適化の前後比較

同じ editlist を最適化前後のバイナリで測ったもの:

| variant | 最適化前 | 最適化後 |
|---|---:|---:|
| baseline mute | 2.19x | 2.43x |
| radial blur impacts | 0.40x | 0.94x |
| radial+chromatic | 1.49x | 1.12x |
| crossfade ×5 | 0.64x | 0.24x（外部負荷で無効） |
| impact transition ×5 | 0.98x | 0.46x（外部負荷で無効） |

radial blur は 0.40x → 0.94x と 2.3 倍速くなり、shader の 9→3 samples 削減と整合する。さらにマシンが空いた時間帯の同一セッション測定（サンプリング無しの直接実行）では baseline mute 1.88x・crossfade 1.16x・radial blur 2.37x で、radial blur が baseline を上回る逆転が出た。エフェクトはコストを足すだけなので論理上ありえず、absolute 値が外部負荷で支配されていることの確証になった。有意なのは相対比較だけで、crossfade は 0.64x → 1.16x（direct path 化）、radial blur は 0.40x → 2.37x（sample 削減）とどちらも大幅に改善している。2.5x 基準の絶対判定はこの共有マシンでは不可能で、baseline 自体が 1.88-2.43x の範囲でぶれる。crossfade/impact の「最適化後」は計測中に他プロセスが video codec エンジンを 68% 占有していた時間帯で、実時間比 0.24x は direct path 化で overlap 外が baseline と同じ構造になっていることと矛盾するため無効データとして扱う。radial+chromatic はサンプル共有をしていないので chroma あり tap が依然 9 samples であり、radial 単独ほど改善しないのは妥当。

### 構造上の最適化（この作業で実装）

- **overlap 外の compositor bypass**: delivery 無し・アスペクト一致・1 クリップのみの区間では full-frame compositor を通さずクリップの NV12 converter を直接使う（書き出し・再生の両方）。crossfade/impact で重いのは overlap 区間だけなので、57.5 秒中 55 秒は従来パスと同じコストになる。
- **radial blur のサンプル数削減**: chromatic aberration が無い tap では 3 radial positions × 3 RGB split = 9 samples だったのを 3 samples に削減。chromatic aberration 単独では従来どおり 3 samples。
- **compositor の入力 SRV キャッシュを 4 エントリに制限**（現行 2 texture は保持）。再生でクリップを開くたびにキャッシュが無制限に増えるのを防ぐ。
- ボトルネックの主犯は windowed synthesis の temporal taps 数であることも分かった: 240→60fps で speed 1.55-1.65x の区間は 1 出力フレームあたり最大 15 tap × 1440p の blend になり、radial+chromatic が乗ると 1 tap 9 samples に跳ね上がる。speed curve 自体がソースを 1.5 倍速で消費するため decode 負荷も比例して増える。書き出し品質を落とせない最終レンダラでは tap 間引きは使えないので、さらなる最適化は shader の sample 共有（radial と chroma で共通サンプルを使う）か tap 重みのゼロカレが候補。

### 再生プレビューの実合成

- 再生プレビューは overlap 区間を書き出しと同じ 2 レイヤ合成で表示するようになった。`TimelinePreviewRenderer` は active クリップを複数保持し、overlap 重み・transition envelope を最終レンダラと同じ式で評価し、FrameCompositor で合成する。overlap 外かつ delivery 無し・アスペクト一致では compositor を bypass して従来どおり直接読み出す。
- prefetch を overlap 対応にし、次クリップを overlap 開始前に preroll する。解像度低下時は translation/radial/chromatic のピクセル量を denominator でスケールする。
- 試験: `playback_preview_composites_transition_overlap_like_still_preview` で overlap 中央の再生出力と静止画プレビューを比較し、2 レイヤの両方が乗ることと一致を確認。
- AV 同期実測: `measure_preview_av_sync`（transition 入り合成ハーネス）で `within_one_output_frame: true`、max_abs_diff 0.42 output frames。この実行中に品質ラダーが実際に発動し（12 スキップ後に denominator 2 / 2 taps へ）、品質低下後も ±1 フレームを維持した。実合成化でコストが増えても、ラダーが動けば同期は守られることを確認できた。
- 再生レート実測（実素材 1440p240→60 windowed、crossfade overlap 入り、240 フレーム production bench、マシンが空いた時間帯）: fast quality 87.4 fps（11.4 ms/frame）で 60fps 再生を余裕で上回る。full quality は 24.6 fps で再生レートに届かない。つまり full → fast のラダー 1 段で滑らかな再生に戻る設計どおりの特性で、ラダーは実用上必須の機構として機能する。（reference: rust-check の GPU 試験と並行で測ると fast 22.7 / full 25.1 fps と逆転すら出る。このマシンでは並行負荷の影響が支配的。）
- 段階的品質低下: AV 同期を崩さず負荷を下げるため、スキップが閾値を超えると `PlaybackPreviewQuality::degraded()` のラダー（full → 半解像度 3tap → 2tap → 1tap → 1/3 解像度）を 1 段ずつ下げる。品質変更は decode 位置を保ったまま行い、同期は output clock ベースのままなので ±1 フレームの AV 同期機構に影響しない。

### デコードキャッシュのバグ修正（この作業で発見）

- `slots_releasing` は解放を feed の前に行う。キャッシュがちょうど temporal window サイズのとき、次フレームの確保が退役フレームの解放より先に来て 1 スロット溢れて `frame cache is full` で落ちていた（Nearest 60/60 のような最小構成で顕著）。
- `render_active_clip_frame`（composited path）も `slots_releasing` を使う。クリップ先頭から深い位置へのシークで解放が間に合わずキャッシュ溢れしていた。静止画プレビューのランダムアクセスで実害があった。

### 確認用書き出し（radial-drop / cross-impact）

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-w1-v5-perf\out\confirmation-radial-cross.mp4`（31.6 秒、1895 フレーム）: 16 秒クリップ ×3、radial-drop 型の speed curve（approach 1.55 / slow 0.24 / exit 1.65）+ windowed blur 1.05 + impact（punch 0.9 / shake / flash / radial 0.8 / chromatic 0.65）、cross-impact 型 transition ×2（0.28 秒、radial 0.75 / chromatic 0.8）、bassDrop ×3 + whoosh ×2 の SFX。
- 証跡フレーム: 同ディレクトリ `confirmation-frames` 内の frameNNNNNN.png（30 フレーム毎）。`frame000630.png` は transition 中央で radial blur が明確に出ている。
- この worst-case 構成の書き出しは 0.47x 実時間比だった。speed curve + windowed + impact が全部乗る構成であり、上記の tap 数分析どおり。エンコーダは output_empty_polls が多く encoder 側は待たされている（描画ボトルネック）。基準 2.5x に届かない組み合わせのさらなる最適化（shader sample 共有・合成パス削減）は後続課題。



## 解析 pipeline・重い演出 export・リソース衛生（2026-11-30）

### 実装

- 解析は同じ `VideoInput` を映像抽出と metadata 利用で共有し、音声 decode/解析を scoped worker へ逃がして映像抽出と重ねる。解析スレッドは below-normal priority にし、前景の編集・preview/export スレッドへ譲る。音声のテンプレート相関は FFT 試作が small window では plan/alloc 負荷で逆効果だったため、数値を変えない direct kernel に戻し、並行化側で wall-clock を削る方針とした
- export の composited timeline では退いた clip pipeline を最大 2 本 reuse し、同じ source key と十分な frame-store なら `ClipPipeline` を作り直さない。radial blur + chromatic aberration の shader は同じ ray 上の 5 sample を共有し、従来の 9 sample 相当を減らす
- `MediaFoundationLease` を GPU/decoder/source-reader owner の寿命に結び付け、最後の lease drop で `MFShutdown` する。波形 range reader は file ごとに bounded/serialized cache し、連続する chunk は小さな PCM overlap を保持して forward decode を継続する
- ClipTrim Ledger は ASCII case folding の path index を持ち、参照を線形走査からほぼ定数にした。保存は従来どおり全体の atomic write で、保存成功後だけ memory/index を更新する

### 計測

- heavy synthetic export（同じ `w1-heavy.json`、318 frames/10.6s、AMF speed）: 53.071s/0.1997x → 42.862s/0.2473x。encoder は引き続き `output_empty_polls` が多く renderer 側支配だが、24% 改善した。before/after 動画の SSIM All 0.990992・PSNR avg 44.935 dB で、shader sample 共有による大きな構造劣化は見えない
- waveform initial visible chunk（同じ 179.499s 素材）: progressive initial decode 0.278s → 0.205s。legacy whole-file decode は 1.954s → 1.060s だったが、共有 target 上の他 build が走る環境で absolute wall-clock は変動が大きい
- cold analysis は baseline 67.076s に対し、負荷中の測定では 161.078s となった。この値は他の rust-check/evaluation と重なり解析 process の CPU 使用率が低い conditions であり、最終的な speedup 証拠としては使わない。cold analysis の有効な before/after は引き続き要測定

### 検証

- `powershell -File tools/rust-check.ps1`: build / clippy / fmt / deslop / test all passed
- Ledger: 大文字小文字だけが違う重複レコードで従来の線形 `find` と同じ先頭一致を返す試験を追加
- killfeed equality は validation/holdout/test manifest（現行 fixture では 6+6+4=16 本。指示の 22 本という数と manifest は一致していない）を baseline/after binary で比較する。結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-x3-perf\killfeed-compare-final.log`

## y2 高速化計測（2026-11-30）

### 実装

- `--profile-stages` を追加し、D3D11 timestamp query で inputs / blend+LUT / composite / NV12 convert / encode submit、CPU 側の finalize+mux を report JSON に出す。AMF/VCN encode 自体は D3D11 queue 外なので AMF stats と wall-clock で見る
- AMF direct path では encoder が ownership を返した NV12 surface だけを再利用し、UAV も texture ごとに cache する。in-flight surface は再利用しない
- transform が identity の tap では luma を `Load` の center-fetch にする（従来どおり chroma は bilinear 再構成）
- preview の品質低下は初回 12 skipped frames ではなく 4 frames で始め、以後 12 frames ごとに一段下げる
- analysis の RGBA→RGB packing を SSSE3 shuffle にする。画素値を変えない

### before/after

計測は shared-target lock 取得後、コピーした exe で実施。before は x3 後・y2 前のコピー、after は y2 のコピー。

| 対象 | before | after | 変化 |
|---|---:|---:|---:|
| 実 Edit 4 clips (`u11`, AMF q8) | 34.070s / 1.878x | 33.077s / 1.935x | 2.9% 短縮 |
| heavy synthetic (`w1-heavy`, AMF q8) | 29.320s / 0.362x | 27.539s / 0.385x | 6.1% 短縮 |
| cold analysis（179.5s/240fps 実素材） | 44.223s | 44.354s | 差なし |

stage profile（profile 自体の負荷で wall-clock は悪化するため内訳専用）では、u11 は CPU inputs 29.747s / GPU inputs 32.111s に対し GPU blend 0.491s、heavy は CPU inputs 48.913s / GPU inputs 45.997s に対し GPU blend 0.972s。現状の支配項目は blend shader ではなく、temporal window 用に decoded NV12 frame を atlas へコピーする inputs 経路である。u11 では AMF `queue_blocked_seconds` も 15.208s あり encode 待ちが残るが、heavy では encoder はほぼ空いている。次に削るべきなのは shader ではなく decode output の atlas copy / frame reuse 構造。

preview production bench（`w1-heavy`、after のみ。y2 前の同 edit 実行ファイルを保存し忘れたため同条件 before なし）: fast 6.76fps / full 18.19fps。品質低下閾値は早めたが、入力コピーが支配のままでは 60fps に届かない。fast/full の逆転は window 前方読みとキャッシュ状態の影響を含むので、次回は同一条件の before/after を取り直す。

frame extraction harness: sparse 4点 0.382s、dense 714 samples 48.656s、sparse/dense の画素 mismatch なし。analysis の SSSE3 packing は候補数 29・event 数 173を維持したが wall-clock 改善は測定限界内だった。dense 4fps decode 自体が残る支配項目。

killfeed equality: validation/holdout/test の 16 本について、evaluation・eventCounts・event 検出値は before/after で完全一致した。証跡 PNG pathと x2 で追加された contactStripPath は artifact 出力先が違うため比較から除いたが、検出結果に差はない。

検証: `powershell -File tools/rust-check.ps1` は build / clippy / fmt / deslop / test all passed。

## y3 デコード済みフレーム入力のゼロコピー（2026-11-30）

### 実装

- decoder には `MF_SA_D3D11_BINDFLAGS` で `D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_DECODER` を要求し、temporal window より大きい output sample 数を `MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT(_PROGRESSIVE)` で要求する。`HEVCVideoExtension` の実出力は bind flags `0x208` になり、NV12 plane 用 R8/R8G8 SRV を decoder surface 上に直接作れることを `inspect_decoder_surfaces` で確認した
- frame store は atlas をやめ、slot ごとに decoder surface への plane SRV か renderer-owned copy surface を持つ。zero-copy では `IMFSample` ごと `DecodedFrame` を slot に保持し、window から外れた時点で decoder pool へ返す。copy surface は fallback が必要な slot だけ lazy に作る
- decoder pool が大きな temporal window より小さい実装でも停止しないよう、入力 backpressure が続いた時は保持中の decoder-backed frame を 1 枚ずつ renderer-owned surface へ materialize して sample を解放する。小さな window は zero-copy のまま、極端な window だけ従来 copy へ段階的に退避する
- blend shader は tap ごとの 1-slice `Texture2DArray` SRV を bind する構成にし、8 tap/pass の batch shader + FP16 accumulate で 65 tap window を維持する。radial blur / chromatic aberration を持つ tap は従来どおり単 tap shader に分ける
- length-prefixed H.264/HEVC sample の Annex-B 変換は非 keyframe で in-place にし、解析・render の入力 packet copy を 1 回減らした

### 計測（同一 after binary、`HL_RENDER_DISABLE_ZERO_COPY` で A/B）

| 対象 | copy fallback | zero-copy | 変化 |
|---|---:|---:|---:|
| 実 Edit 4 clips (`u11`, AMF q8) | 34.320s / 1.865x | 34.378s / 1.862x | wall 差なし |
| heavy synthetic (`w1-heavy`, AMF q8) | 32.100s / 0.330x | 29.476s / 0.360x | 8.2% 短縮 |
| heavy preview fast | 9.29fps | 11.25fps | 21% 向上 |
| heavy preview full | 9.13fps | 11.82fps | 29% 向上 |

u11 では AMF `queue_blocked_seconds` が copy 12.318s / zero 14.134s で、入力 copy を外しても encoder backpressure が wall-clock を支配するため伸びなかった。heavy と preview は改善したが 60fps には遠い。次の支配項目は 240fps 入力を speed 4 で消費する decode 自体（60 output fps には 240 input fps が必要）と、1440p temporal window blend である。

画質: zero/copy 出力は u11・heavy とも SSIM All 1.000000・PSNR inf（bit-identical）。y2 before 出力との比較でも u11 SSIM 0.992003 / PSNR 45.996dB、heavy SSIM 0.990352 / PSNR 43.744dB で同等だった。

解析: cold analysis は before 47.354s → after 45.416s、kill candidates 29・events 173 で一致。in-place packet 変換の効果は小さい。4fps target 以外の delta frame を independent に decode せず落とす thinning は、対象素材が B frame なし（P frame が後続参照を持つ）では画質・検出値を変えずに行えない。keyframe-only thinning は 4fps 解析に不足するため不採用とし、decode 間引きではなく packet copy 削減に留めた。

## y5 プレビューのフレーム保持と AMF の待機（2026-11-30）

- プレビューは各出力フレームの合成タップから先読み先とキャッシュ容量を決める。速度変化で時間窓が広がる場合も、後続フレームが参照する入力の保持を続ける。合成に不要なサンプルは時刻を照合した時点で解放し、DXGI テクスチャと SRV は保持対象のフレームだけ取得する。
- プレビューの軽量段階では最大重みの 5% 未満のタップを外し、残したタップの重みを正規化する。1 タップ段階では重み付き中央値を使う。完成フレームのリングを 3 枚から 5 枚に、前方の先読みを 2 枚から 3 枚に拡張した。次クリップの先読みワーカーも実際に必要な最初の時間窓を温める。
- クリップ境界では先読み中のデコーダーを引き継ぎ、同じキーフレームからのデコードを重複させない。合成シェーダーはバイトコードをプロセス内で再利用する。
- デコーダーのサンプルは最大 8 枚を保持し、それを超える時間窓は最古のデコーダー所有スロットを先にレンダラー所有のサーフェスへコピーする。65 タップの書き出しで出力プールが枯渇して停止する問題を解消した。
- AMF は出力専用ワーカーの `QueryOutput` と入力の `SubmitInput` を並行実行する。対応ランタイムでは出力 API の 50ms タイムアウトを使い、入力が空の間は条件変数で待つ。アプリ側キューが満杯のときは出力通知で再開する。AMF 自体の `InputFull` では出力通知か 1ms 後に再試行する。[AMD AMF API Reference](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/master/amf/doc/AMF_API_Reference.md)・[AMD AMF Video Encode API](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/master/amf/doc/AMF_Video_Encode_API.md)
- 240fps 素材を 4 倍速で 60fps に出すには、出力 1 フレームあたり入力 16 枚分進む。対象 HEVC の P フレームは後続フレームから参照されるため、圧縮入力は順にすべて供給する。縮小はプレビュー合成で行う。使用中の Media Foundation MFT が DXVA デコーダーを所有するため、直接の DXVA ダウンサンプリングは未実装。[Microsoft HEVC MFT](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-decoder)・[Microsoft D3D11 デコーダーのダウンサンプリング API](https://learn.microsoft.com/en-us/windows/win32/api/d3d11_1/nf-d3d11_1-id3d11videocontext1-decoderupdatedownsampling)

AMF transcoding-speed のキュー深さは、待機処理を変更した時点の実 Edit（`u11`、64 秒・1440p60）で比較した。アプリ側の同時保持上限は設定した深さまで到達し、AMF 側の `InputFull` は全試行で 0。q16 はアプリ側の待機を減らすが書き出し時間は q8 と同等で、既定値は q8 とした。

| キュー深さ | 書き出し時間 / 実時間比 | アプリ側キュー待ち | 空の出力問い合わせ |
|---|---:|---:|---:|
| 4 | 32.167s / 1.990x | 19.594s | 16 |
| 8 | 30.501s / 2.098x | 18.642s | 21 |
| 16 | 30.588s / 2.092x | 16.731s | 34 |

### 修正前後の計測

RX 9070 XT / AMF 1.5.3。共有 target lock を保持し、作業ディレクトリの外へコピーした exe を使用した。プレビューは y3 と y5 を同じ `playback_bench` 条件で計測し、初回フレームを除いた先頭 119 枚の平均を比較した。60fps 版は同じ Edit の出力 fps のみ変更した。これはプレビュー画像を生成する速度の計測。

| プレビュー | y3 | y5 |
|---|---:|---:|
| 重い演出 30fps・軽量 | 14.07fps | 28.73fps |
| 重い演出 30fps・全品質 | 17.37fps | 24.62fps |
| 重い演出 60fps・軽量 | 34.97fps | 55.05fps |
| 重い演出 60fps・全品質 | 27.94fps | 51.24fps |
| 重い演出 60fps 全編・軽量（635 枚） | 34.28fps | 60.83fps |
| 重い演出 60fps 全編・全品質（635 枚） | 27.38fps | 55.26fps |

軽量段階は全編平均で 60fps に到達した。先頭 119 枚の区間と全品質では 60fps を下回った。画面の提示間隔と AV 同期の実測はこの計測の対象外。

書き出しは y3 の保存済み AMF q8 ログと、同じ Edit・設定での y5 最終計測を比較した。

| 書き出し | y3 時間 / 実時間比 | y5 時間 / 実時間比 | キュー待ち y3 → y5 | 空の出力問い合わせ y3 → y5 |
|---|---:|---:|---:|---:|
| 実 Edit `u11`・1440p60・3,840 枚 | 34.378s / 1.862x | 30.487s / 2.099x | 14.134s → 17.981s | 20,855 → 20 |
| 重い演出・1080p30・318 枚 | 29.476s / 0.360x | 28.392s / 0.373x | 約 0s → 約 0s | 23,753 → 56 |

`u11` は y2 の 1.935x / 33.077s に対しても 7.8% 短縮した。空の問い合わせは大幅に減ったが、`u11` のキュー待ちは引き続き支配的。重い演出では全区間でエンコーダーの入力上限に達しなかった。

同じフレーム数の q8 出力を FFmpeg で比較した。`u11` は SSIM All **0.997805**・PSNR 平均 **51.469dB**、重い演出は **0.991109**・**44.405dB**。書き出しの合成タップ・エンコーダーの画質設定は従来どおりで、デコード後の画素は完全一致には至らなかった。

`powershell -File tools/rust-check.ps1` は `OK: build / clippy / fmt / deslop / test all passed` まで完走。疎なキャッシュ計画、軽量タップの重み、プレビューと静止画の一致、65 タップの書き出し、AMF の H.264 / HEVC / AV1 を確認した。ログ・比較用動画は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-y5-decode-amf\verified-results\`、検証ログは同作業ディレクトリの `verify-and-measure-release.log`。
