# ハイライトエディタ Phase 1 結果（2026-11-27）

Phase 1 として、EditList の純粋な JSON スキーマ crate `crates/hl-editlist` と、Windows / D3D11 / Media Foundation のヘッドレス書き出し crate `crates/hl-render` を実装した。対象機材は Phase 0 と同じ RX 9070 XT / Ryzen 9 9900X。

## 実装済み

### `hl-editlist`

- serde JSON の EditList 型。`schemaVersion=1`、時刻は OTIO RationalTime 相当の `{value,rate}`
- プロジェクト設定、素材、ビデオトラック、クリップのトリム範囲
- `timeMap`: 速度キーフレーム `{t,speed,ease}`、区分ごとの積分、逆写像、クリップ出力尺の計算。`hold` / `linear` / `smooth` / `easeIn` / `easeOut`
- `frameSynthesis`: `nearest` / `blend2` / `windowed{blurAmount,weighting}`
- f0e/blur 互換の窓計算（`frame_gap=int(in/out)`、`blur_frames=int(frame_gap*blurAmount)`、偶数なら +1）と `equal` / `vegas` / `pyramid` / `gaussianSym` / `custom` の正規化重み
- `audioPolicy`: `mute` / `keep`（`keep` はスキーマのみ。renderer は未実装エラー）
- `effects` / `delivery` / `interpolate` / `smartRender` / `analysisRef` / LUT を予約型として置き、使用時に JSON パス付きで未対応エラー
- timeMap の単調性、速度 0.05〜10、素材範囲はみ出し、実効 fps が出力 fps の半分未満になる警告などの validation
- スキーマ文書: [highlight-editlist-schema.md](highlight-editlist-schema.md)
- JSON Schema: [highlight-editlist.schema.json](highlight-editlist.schema.json)（`cargo run -p hl-editlist --example export_schema` で再生成）

### `hl-render`

- CLI: `hl-render <editlist.json> -o <out.mp4> [--frames-png <dir> --every N]`
- 複数素材・複数クリップの連結、トリム、timeMap による速度変化
- `nearest` / `blend2` / `windowed` の GPU 合成。windowed は実効入力 fps（素材 fps × 速度）に応じて窓幅を変える
- H.264 1080p60 / 1440p60、HW / SW エンコーダ選択。実測デモは HW
- 音声 `mute`（video-only MP4）
- 前進のみのデコード。クリップ頭は直前キーフレームからデコードし、クリップより前のフレームはキャッシュしない
- AMD ドライバの NV12 texture array / multi-slice SRV 制限を避けるため、デコードキャッシュは単一 NV12 アトラスに GPU コピーする
- 合成は `R16G16B16A16_FLOAT`、Video Processor で NV12 に変換し、テクスチャのまま SinkWriter に渡す。CPU 読み戻しは PNG のみ
- 出力は一時ファイルに書き、完了後に名前変更する。途中失敗では完成品側を残さない
- `--frames-png` で NV12 から RGB に戻した PNG を書く

## 自動試験

合計 20 件。

### `hl-editlist`（13 件）

- EditList JSON の往復と camelCase 名
- timeMap の定数速度・区分線形・smooth easing の積分と逆写像、hold のジャンプ
- f0e/blur の窓数式、重みの正規化、pyramid / vegas の形状
- 正常 EditList、timeMap 不正、素材範囲はみ出し、予約機能使用、低実効 fps 警告

### `hl-render`（7 件）

ユニット試験 3 件:

- `nearest` / `blend2` の tap 選択と端クランプ
- windowed が速度に応じて窓幅を変えること
- windowed の tap 選択と、64 tap 超過を部分和 pass へ分割する書き出し

合成素材の統合試験 4 件。試験動画は実行時に MF/H.264 で生成し、上位 1/4 に 8bit のフレーム番号バーコードを焼き込む:

1. `nearest`、速度 0.5 / 2.0 で出力フレーム数・尺・各出力フレームのソースフレーム番号を検査
2. 区分線形 timeMap で出力フレーム数と尺が理論値どおりであることを検査
3. 240fps 入力の `windowed(equal,blurAmount=1)` が 5 tap の時間平均になっていることを、同じ変換系を通した `nearest` 出力でキャリブレーションして許容誤差内で検査
4. 2 素材・トリム・連結で出力順とフレーム番号を検査

試験中に、MF SinkWriter が入力を非同期に保持し、NV12 表面を再利用するとキュー済みフレームまで書き替わる問題を確認した。renderer はフレームごとの新しい NV12 表面を使い、参照は MF 側の sample/buffer に保持させる。合成試験生成も GPU surface 更新ではなくメモリバッファ入力に変え、AMD ドライバでの断続的なアクセス違反を回避した。

## 実素材デモ

読み取り専用の `D:\obs\sample-15.mp4`（HEVC 2560x1440 240fps、179.8 秒）を使い、3 クリップを連結した。

1. 等速 2 秒
2. 1 秒かけて 1.0x から 0.25x へ smooth に落とし、その後 0.25x を維持する 3 秒分のスロー区間
3. 等速 2 秒

すべて `windowed(equal, blurAmount=1.0)` で 2560x1440 60fps H.264（HW、24 Mbps）に書き出した。

成果物:

- EditList: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\demo-editlist.json`
- 出力: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\demo-1440p60.mp4`
- ログ: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\render-log.txt`
- probe: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\probe.json`
- PNG: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\png\frame000000.png` ほか 120 フレームごと 8 枚

結果:

- 出力フレーム数: 870
- 出力尺: 14.500 秒
- 所要時間: 6.496 秒
- 実時間倍率: **2.23x**
- probe: H.264 / 2560x1440 / 60fps / 870 frames / 14.500s / yuv420p / tv range
- PNG はゲーム画面として明るさ・色相ともおおむね正常だった

## Phase 1 時点の残作業・制限

- `audioPolicy=keep` は未実装。速度 1.0 区間の音声を残す設計はスキーマに入っているが、Phase 1 renderer は `mute` のみ書き出す。MF の音声デコード・再タイムスタンプ・AAC エンコードと、速度区間外の無音生成が必要
- 予約型（effects / delivery / interpolate / smartRender / analysisRef / LUT）は validation までで、レンダリングしない
- 出力コーデックは H.264 のみ。HEVC 出力は未対応（この項目は 2026-11-27 追記で解消）
- 色は事実上 BT.709 limited を仮定している。BT.2020 / full range の変換は未実装（この項目は 2026-11-27 追記で解消）
- AMD Video Processor の FP16→NV12 変換は理想的な BT.709 往復と一致しない挙動がある。見た目は Phase 0 同様おおむね正常だが、数値キャリブレーションを入れた色精度検証は次の課題（この項目は 2026-11-27 追記で較正し、compute shader 変換へ置き換えて解消）
- windowed の書き出しは 64 tap ごとの部分和 pass に分割するため、64 tap を超える高 fps・高 blurAmount・低速組み合わせもエラーにしない（この項目は下の 10bit/HDR/windowed 追記で解消）
- デコードは前進のみで、クリップ頭はキーフレームから読む。長 GOP 素材ではクリップ開始までのデコード時間が残る
- CPU/SW エンコード経路はあるが、Phase 1 の性能検証は HW 中心。ソフトウェア 240fps 入力生成は MF ソフトウェアエンコーダが受け付けず、合成素材生成には HW を使った
- エンコーダ名の取得が AMF で `unknown encoder` になる。書き出し自体は成功している

---

## Phase 1b 結果（2026-11-27）

Phase 1b として、`hl-render` に音声・演出・LUT を追加し、EditList スキーマを additive に拡張した。既存の型名・JSON 名は変えていない。対象機材は Phase 0/1 と同じ RX 9070 XT / Ryzen 9 9900X。

### 実装済み（Phase 1b）

#### `hl-editlist`

- ルートに `audioTracks[]` を追加。`id` / `path` / `start` / `sourceStart` / `volume` / `fadeIn` / `fadeOut` / `ducking[]` を持つ。ducking は出力時間軸の区間に gain を掛ける簡易版
- `project.lut` と `clips[].lut` を追加。`.cube` パスと `intensity`（0〜1、設計既定 0.6）
- `Effect::Impact` を実装用に拡張。`at`（クリップ内出力時刻）、`punchKind`、決定的 `shakeParams`、`punch` / `shake` / `flash` / `intensity`
- `punchKind` は `impact`（3 フレームで最大 112%、4 フレームで戻る）と `cinematicPush`（1 秒ランプ後に保持）を実装。`trackPunch` は予約のまま validation error
- `TransformSample` と `evaluate_effects` を追加。punch の scale、seed 決定性の shake、2 フレームの flash exposure を純粋関数として評価できる
- 音声・LUT・effect の範囲検査を validation に追加。effect の struct variant フィールドは `punchKind` / `shakeParams` / `amplitudePx` など camelCase で JSON 化する（`rename_all_fields`）
- JSON Schema を再生成: [highlight-editlist.schema.json](highlight-editlist.schema.json)

#### `hl-render`

- Media Foundation Source Reader で音声を 48 kHz stereo PCM16 にデコード。`audioPolicy=keep` では瞬間速度がちょうど 1.0 の区間だけ素材音を出力時間へ再配置し、速度変更区間を無音にする
- Sink Writer に AAC（48 kHz stereo、192 kbps）を video と並行して feed し mux。PCM は output timeline 長に合成しておき、動画フレームの進行に合わせて書き込む
- `audioTracks[]` をゲーム音へ加算ミックス。volume・fade-in/out・ducking を処理し、最後に -1..+1 でクリップする
- impact を transform に展開し、windowed/blend2/nearest の各 temporal tap に対して個別評価してから平均する。ズーム・シェイクが post-warp ではなく時間方向のモーションブラーになる
- `.cube` 3D LUT（17/33/65、identity domain 0..1）を解析し、GPU Texture3D + hardware trilinear sampling で適用。clip LUT の後に project LUT を適用。CPU 側の intensity 0/1 は端点で正確に元色/LUT色になり、GPU 側は統合試験で bypass/全適用を検査した
- transform が全 tap identity のフレームでは scale/rotation/translation の shader 分岐を外す fast path を入れた。最初の実装では全ピクセルで三角関数を評価して 1440p デモが 32.936 秒（0.44x）まで落ちたが、fast path 後は 7.454 秒（1.95x）になった

### 自動試験（Phase 1b 時点）

合計 **37 件**。`hl-editlist` 19 件、`hl-render` 18 件。

##### `hl-editlist`（19 件）

- 既存の JSON roundtrip、timeMap、window 重み、validation
- impact punch が 3 フレームで 112%、7 フレーム後に戻ること
- cinematicPush が 1 秒ランプして保持すること
- shake が同一 seed で完全に一致し、seed 変更で変わり、decay 後に identity へ戻ること
- flash が 2 フレームの減衰パルスであること
- audioTracks / ducking / LUT / impact の範囲検査、`trackPunch` の予約判定
- `audioTracks`・`sourceStart`・`punchKind`・`shakeParams`・`amplitudePx` など Phase 1b フィールドが camelCase JSON で往復すること

##### `hl-render`（18 件）

ユニット試験 9 件:

- 既存 nearest/blend2/windowed tap 選択
- 速度 1.0 のゲーム音保持、速度変更時の無音化
- BGM fade と ducking の gain
- `.cube` identity roundtrip、unsupported size/color count、intensity 0/1 の厳密な端点

統合試験 9 件:

- 既存の nearest 速度 0.5/2.0、区分線形 timeMap、2 素材連結、240fps windowed 平均
- 音声付き合成素材で AAC が出力に入り、container の開始・終了誤差と decode 波形の相関 lag がどちらも 1/60 秒未満であること
- 速度 0.5 区間のゲーム音が実用上無音であること
- 正弦波 BGM がミックスされ、ducking 区間で RMS が下がること
- windowed impact punch が合成後フレームを実際に中心外方向へ変形すること（固定ランドマークの centroid で検査）
- 白 LUT で intensity 1 が GPU 出力へ効き、intensity 0 が bypass とほぼ同じであること

### 実素材デモ（Phase 1b）

Phase 1 と同じ読み取り専用素材 `D:\obs\sample-15.mp4`（HEVC 2560x1440 240fps）と同じ 3 クリップ構成を使い、次を追加した。

- `audioPolicy=keep`
- 著作権の無い合成クリック/プラック音列 `bgm-click.wav`（ローカル生成）
- ハイライトの切れ目・スロー入りに見立てた位置へ impact（punch/shake/flash）
- クリップ LUT（スロー区間、intensity 0.35）と project LUT（生成した 17x17x17 teal-orange、intensity 0.6）
- BGM fade-in/out とキル位置付近の ducking

成果物:

- EditList: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\demo-editlist.json`
- 出力: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\demo-1440p60.mp4`
- ログ: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\render-log.txt`
- probe: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\probe.json`
- 音響統計: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\audio-stats.txt`
- PNG: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\png\frame000000.png` ほか 120 フレームごと 8 枚
- impact 付近 PNG: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1b\png-impact\frame000123.png` ほか 5 枚

結果:

- 出力フレーム数: 870
- 出力尺: 14.500 秒
- 所要時間: **7.454 秒**
- 実時間倍率: **1.95x**（Phase 1 の mute/LUT なしデモは 6.496 秒・2.23x）
- probe: 映像 H.264 / 2560x1440 / 60fps / 870 frames / 14.500s、音声 AAC / 48 kHz stereo / 14.506667s
- `png-impact/frame000126.png` では punch のズーム、flash、windowed tap ごとの transform によるブラーが見える
- 音声 peak は約 -8.2 dB、RMS は約 -29.8 dB で、無音出力ではないことを確認した

### 残作業・制限（Phase 1b 後）

- `trackPunch`、motion interpolation、delivery、smartRender、analysisRef は予約のまま
- 出力コーデックは H.264 のみ。HEVC 出力は未対応（この項目は 2026-11-27 追記で解消）
- 色は引き続き事実上 BT.709 limited。BT.2020/full range と、AMD Video Processor 変換の数値キャリブレーションは未解決（この項目は 2026-11-27 追記で解消）
- windowed の書き出しは 64 tap を超えても部分和 pass で処理する（この項目は下の 10bit/HDR/windowed 追記で解消）
- 音声は素材全体を一旦 PCM へデコードする。長尺・多素材ではメモリと事前デコード時間が増えるので、必要区間だけの range decode が次の最適化候補
- `keep` は「瞬間速度がちょうど 1.0」だけを残す仕様なので、1.0 に近い遷移中も無音になる。クロスフェードや微小区間の保持は未実装
- ducking は手動指定区間の簡易版で、銃声・キル音の自動検出ではない
- エンコーダ名の取得が AMF で `unknown encoder` になる。書き出し自体は成功している

## 2026-11-27 追記: 色空間と HEVC 出力

### 色空間変換

- 入力は MP4 `colr` nclx（matrix / primaries / transfer / full-range flag）を読み、BT.709 / BT.2020 と limited / full を区別する。コンテナに色情報がない場合だけ EditList の `colorSpace` を使い、両者が矛盾する場合は probe したコンテナ値を優先して warning に残す
- 合成器内部は nonlinear BT.709 RGB に統一した。入力 YUV→RGB は limited/full の量子化範囲を正しくスケールし、BT.2020 は linear light で BT.2020 primaries から BT.709 primaries へ gamut conversion する。BT.2020 の HDR transfer（PQ/HLG）トーンマップはまだ扱わず、現行スキーマの色空間は SDR BT.2020 として扱う
- 出力は引き続き 8bit 4:2:0 BT.709 limited。`MF_MT_VIDEO_PRIMARIES=BT709`、`MF_MT_TRANSFER_FUNCTION=BT709`、`MF_MT_YUV_MATRIX=BT709`、`MF_MT_VIDEO_NOMINAL_RANGE=16_235` を圧縮側・入力側 media type の両方へ設定した
- H.264 / HEVC 出力とも、ネイティブ probe が読む MP4 `colr` が `bt709Limited` になることを統合試験で確認した。HEVC 出力は ffmpeg `trace_headers` で bitstream VUI も `video_full_range_flag=0`、`colour_primaries=1`、`transfer_characteristics=1`、`matrix_coefficients=1` だった

### AMD Video Processor の FP16→NV12 較正と置き換え

固定 FP16 入力を 1 枚ずつ作り、NV12 plane を直接読み戻して較正した。`roundtrip_max_error` は変換後 YUV を理想 BT.709 limited で RGB に戻したときの 8bit 最大誤差。旧 AMD Video Processor パスは gray ramp が圧縮され、彩度の高い色では大きな hue/saturation error があった。

| 入力 | VP 出力 Y/U/V | 理想 Y/U/V | VP roundtrip max |
|---|---:|---:|---:|
| black | 0/128/128 | 16/128/128 | 0.0 |
| gray25 | 117/128/128 | 70.75/128/128 | 53.9 |
| white | 185/128/128 | 235/128/128 | 58.2 |
| red | 54/99/249 | 62.6/102.3/240 | 0.0 |
| green | 151/53/48 | 172.6/41.7/26.3 | 39.2 |
| cyan | 161/147/46 | 188.4/153.7/16 | 46.5 |
| yellow | 177/41/135 | 219.2/16/138.3 | 55.0 |
| skin-ish | 153/112/146 | 130.1/106.2/156.3 | 39.0 |

このずれは係数較正では除去できない非線形処理を含んでいたため、Video Processor を使う経路をやめ、D3D11 compute shader で RGB→BT.709 limited NV12 を直接書く変換器に置き換えた。NV12 texture を R8 / R8G8 UAV plane として書けることを AMD GPU 上で確認済み。4:2:0 chroma siting は horizontally co-sited / vertically centered、downscale 時は面積加重平均を使う。新変換器の測定は次のとおりで、輝度・色差とも量子化 1 LSB 以内、roundtrip 誤差は全パターン 1.1/255 以下だった。

| 入力 | 新変換 Y/U/V | 理想 Y/U/V | roundtrip max |
|---|---:|---:|---:|
| black | 16/128/128 | 16/128/128 | 0.0 |
| gray25 | 71/128/128 | 70.75/128/128 | 0.3 |
| white | 235/128/128 | 235/128/128 | 0.0 |
| red | 63/102/240 | 62.6/102.3/240 | 0.6 |
| green | 173/42/26 | 172.6/41.7/26.3 | 1.1 |
| cyan | 188/154/16 | 188.4/153.7/16 | 0.6 |
| yellow | 219/16/138 | 219.2/16/138.3 | 0.7 |
| skin-ish | 130/106/156 | 130.1/106.2/156.3 | 0.7 |

較正 CSV は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\color-hevc-parallel\vp-calibration-fullout.csv`（旧 VP）と `shader-nv12-calibration.csv`（新 compute）にある。

### HEVC 出力

- EditList schema の `codec` に `"hevc"` を追加し、renderer / smart-render probe の encoder 設定へ配線した
- AMD Media Foundation hardware HEVC で 2 秒 / 1440p60 / CBR 24Mbps を書いた。出力は `hevc` / `Main` / `yuv420p`（8bit）/ 120 frame。実ビットレートは 25.42Mbps（2 秒のファイル全体・container overhead込み）で、目標 24Mbps に対し約 +6% だった。Phase 0 で見られた指定値との大きな乖離は再現していない
- 8bit HEVC 対応時点では Main10 / 10bit 出力は未対応だった。下の 10bit/HDR/windowed 追記で P010 テクスチャ・10bit 量子化・Main10 media type・decoder validation を追加した
- parallel encode は HW H.264 + MF software H.264 の対構成のままなので、`codec=hevc` では serial に fallback する。HEVC 用の software pair や HW 同時エンコードの有効性は未検証

残る色関連の制限: chromatic adaptation の white point 設定をユーザーが変える機能はない。BT.709/BT.2020 SDR と limited/full の入力判別、BT.709 limited への出力変換、出力タグは実装済みである。BT.2020 HDR transfer（PQ/HLG）と 10bit P010/Main10 は下の追記で基本経路を実装した。


## 2026-11-27 追記: 10bit/HDR 出力と 64 tap 超過 windowed

### 実装

- EditList の `project.output` に `bitDepth`（省略時 8）と `transfer`（`sdr` / `pq` / `hlg`、省略時 `sdr`）を追加した。serde default があるため、これらを持たない既存 version-1 EditList は従来どおり 8bit SDR BT.709 として読める。10bit は HEVC Main10 に限定し、PQ/HLG は 10bit を必須にする validation を入れた
- 入力は MP4 `colr` nclx の primaries/matrix/full-range に加えて transfer も読む。HEVC/H.264 SPS の bit depth を見て、10bit 入力では MF decoder の出力を P010 へ交渉する。frame cache は NV12/P010 の両方を扱い、D3D11 の 16384 px 制限を超える大きな窓では複数アトラスへ分ける
- 合成は従来どおり FP16。入力 YUV を transfer まで考慮して linear light に戻し、BT.2020/BT.709 primaries を変換してから出力 transfer へ再符号化する。PQ/HLG 入力を SDR 出力へ変換するときの tone mapping は意図的に最小限で、reference white を保ち highlight を clip する。renderer report warning に明示する。PQ/HLG 出力では BT.2020 primaries と transfer を保つ
- FP16 からの出力変換 compute shader を 10bit P010 に拡張した。10bit limited range は Y=64..940、C=64..960、中心 512 を MSB-aligned 16bit UNORM へ量子化する。HEVC + 10bit では output media type に Main 4:2:0 10 profile、input media type に P010、transfer に応じた BT.2020+PQ/HLG または BT.709 の色属性を設定する。finalize 後の MP4 `colr` も同じ nclx に決定的に揃える
- windowed 合成は 64 tap ごとの部分和 pass に分割し、FP16 destination へ累積する。LUT は最終 pass だけに適用する。書き出し側の cache slots は最大窓数とソース進行量から動的に決める。再生プレビューは負荷軽減のため従来どおり tap を間引くことがあり、こちらの最大 64 tap はプレビューだけの制限である

### 自動試験と実測

対象機材は前項と同じ RX 9070 XT / Ryzen 9 9900X。HDR 試験成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-render-hdr-tests\main10-10592-1795779100955958400\`、65 tap windowed の出力と測定メモは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-render-windowed65\` に残っている。

- `hl-editlist` validation: `bitDepth` / `transfer` を省略した JSON が 8bit SDR として decode されること、10bit + H.264 が `project.output.bitDepth` error、10bit + HEVC + PQ が valid、8bit + PQ が `project.output.transfer` error であることを確認した
- `render_hdr` 統合試験: H.264/8bit 入力から 1920x1080 60fps HEVC Main10 PQ を 60 フレーム書き、そのファイルを P010 入力として再decodeして 8bit H.264 SDR へ変換し、さらに HEVC Main10 HLG を 60 フレーム書いた。3 出力とも ffprobe で 60 frames を確認した
- PQ 出力は ffprobe で `hevc` / `Main 10` / `yuv420p10le` / tv range / `bt2020nc` / `smpte2084` / `bt2020`。ffmpeg `trace_headers` の HEVC bitstream VUI も `general_profile_idc=2`、`bit_depth_luma_minus8=2`、`video_full_range_flag=0`、`colour_primaries=9`、`transfer_characteristics=16`、`matrix_coefficients=9` だった
- HLG 出力は ffprobe で `hevc` / `Main 10` / `yuv420p10le` / tv range / `bt2020nc` / `arib-std-b67` / `bt2020`。bitstream VUI も `transfer_characteristics=18`、primaries/matrix は 9 だった
- PQ Main10 を入力にした SDR H.264 出力は `h264` / `yuv420p` / tv range / `bt709` で、report warning に `tone-mapped to SDR BT.709` が入った。P010 decode 経路が失敗するとこの再レンダリングは成立しない
- `render_windowed` 統合試験では 240fps・速度 4.0・`blurAmount=4.0` の 65 tap window がエラーなく書き出せた。出力 frame 30 の lower-luma mean は 83.390、同じ変換系でキャリブレーションした期待値は 83.426、差は **0.035 luma code** だった（許容 8.0）。2 件とも成功した
- 上記の個別実行は他の cargo/rustc プロセスと並行していたため wall-clock は安定しない。windowed 2 件の並行実行は 106.97 秒、HDR 統合は最終再実行で 2.24 秒だった。HDR 側は合成素材 1 秒・3 本の短い書き出しで、性能指標としては使わない
- 最終確認の `powershell -File tools/rust-check.ps1` は build / clippy `-D warnings` / fmt / deslop / workspace test まで通過した。test result 96 行の合計は **903 passed / 0 failed / 1 ignored** で、windowed 2 件は 11.03 秒、HDR 統合は 2.86 秒だった

### 残る制限

- HDR→SDR tone mapping は reference-white clip のみで、BT.2390 などの色域・輝度マッピングではない。HDR 素材を SDR 配信用に仕上げる用途では別途 tone mapping 設計が必要
- HLG はシーン参照の簡易変換で、display-referred system gamma の調整はしていない
- 10bit/HDR 出力では compressed packet copy smart render は使わず全再エンコードになる。parallel encode は従来どおり HW H.264 + software H.264 の対構成なので HEVC では serial fallback である
- 大きな window の cache は窓数に比例した GPU メモリを使う。複数アトラスで 16384 px 制限は回避したが、超大窓を constant-memory で stream する設計ではない
- 再生プレビューは品質維持のために tap を間引く。最終書き出しだけが全 tap を保証する
