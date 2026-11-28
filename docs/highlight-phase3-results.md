# ハイライトエディタ Phase 3 結果（2026-11-27）

Phase 3 として、解析 crate `crates/hl-analysis` と MCP サーバー crate `crates/hl-mcp` を実装した。`hl-editlist` の既存型・JSON 名は変えず、予約型だった `clips[].analysisRef` を実装済み機能へ昇格した。`crates/hl-app` は変更していない。

## 実装済み

### `hl-analysis`

- `AnalysisDocument` JSON（`schemaVersion=1`）
  - 素材情報: container、尺、映像 codec/profile/bit depth/解像度/fps/frame count/bitrate/GOP/color space/transfer/primaries/range、音声 codec/sample rate/channels
  - 音声解析: RMS/peak 包絡、spectral flux ベースのオンセット強度・オンセット検出、テンポ推定、ビート/ダウンビート
  - 映像解析: 低解像度フレームの輝度ヒストグラム差によるシーンチェンジ、フレーム差分による動き量
  - イベント: `time`・`type`・`confidence`・`evidenceFramePath`・`details`
- 音楽解析
  - Ellis 系の動的計画法ビートトラッキングを `rustfft` ベースで自前実装した。aubio/Essentia/madmom は使っていない
  - ダウンビートは 4 位相のオンセット強度平均が最大の位相として出す単純なヒューリスティクス
- Valorant イベント候補
  - 正規化 ROI（右上キルログ `x=0.78,y=0.035,w=0.215,h=0.14`、下部 HUD `x=0.25,y=0.87,w=0.50,h=0.12`）の時間変化、エッジ密度、明暗コントラストから `killFeedLineCandidate` を出す
  - 音声オンセットとスペクトル重心から低周波側を `gunshotCandidate`、高周波側を `hitSoundCandidate` として出す
  - ここでの confidence は校正済み確率ではなく、人手/VLM 確認の順位付け用スコア
- 低解像度解析経路
  - Media Foundation の HW デコード出力を D3D11 上で 320px 程度へ縮小し、縮小 RGB だけを CPU へ読み戻す
  - 任意時刻抽出は presentation/decode index 対応と timestamp jitter 許容を持つ。長 GOP では直前キーフレームからデコードする
  - イベントには scene/kill/audio の根拠フレーム PNG を書ける
- デモ用 example: `cargo run -p hl-analysis --example phase3_demo -- <replay.mp4> <artifact-dir>`

### `hl-mcp`

stdio MCP サーバー。公式 Rust SDK `rmcp 3.12.0` を使い、設計書どおり第一弾 7 個だけを公開する。

1. `inspect_editlist` — EditList JSON、validation、source/clip/audio track/尺の概要
2. `analyze_media` — 素材から `AnalysisDocument` を作り、メモリと workspace 内 JSON にキャッシュ。disk cache は素材パス/サイズ/更新時刻/解析オプションを含む cache key の sidecar metadata が一致するときだけ再利用する
3. `get_frames` — 指定時刻の低解像度 PNG とコンタクトシート
4. `set_editlist` — validation 後に EditList を原子的に全体置換し、読み戻し一致を確認
5. `validate_editlist` — error/warning、impact 密度、`analysisRef` がある場合のイベント/ビートとの時間差、実効 fps warning
6. `render_proxy_segment` — 出力時間区間を切り出し、低解像度/低 fps の proxy MP4 を書く
7. `get_rendered_frames` — 書き出した動画から確認用 PNG/コンタクトシートを作る

変更系は transaction UUID を返し、`<editlist>.receipts/<transaction>.json` に入力・EditList SHA-256・設定・validation を残す。`set_editlist` は EditList 自体も読み戻して不一致なら失敗にする。生の ffmpeg/シェル実行ツールは無い。

パス制限:

- write 系パスは workspace 外を拒否する。既存ファイルは自身を、未作成ファイルは最も近い既存 ancestor を canonicalize して判定する
- 素材などの read は workspace 外の絶対パスも許可するが、書き込みはしない
- 解析キャッシュ・証拠フレーム・proxy・receipt は workspace 内に書く。`render_proxy_segment` は receipt を EditList の隣へ書くため、対象 EditList が workspace 内にあることを要求する

### `hl-editlist` / `hl-render` の追加

- `clips[].analysisRef` を Phase 3 の実装済み参照として validation する。空パスは error。既存の JSON 名・型は変更していない
- `docs/highlight-editlist-schema.md` と `docs/highlight-editlist.schema.json` を更新した。JSON Schema は `cargo run -p hl-editlist --example export_schema` の出力と JSON として一致することを確認した（改行はリポジトリの CRLF を保持）
- `RenderOptions` に内部 proxy 用の `output_size_override` / `output_fps_override` を追加した。schema の出力設定は変えず、proxy 書き出し時だけ renderer へ適用する

## 検証

### rust-check

`powershell -File tools/rust-check.ps1`（外部では `CARGO_TARGET_DIR` 未設定）:

```text
   Doc-tests hl_render

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


OK: build / clippy / fmt / deslop / test all passed
EXIT:0
```

workspace test 全体では **91 suites / 848 passed / 0 failed / 1 ignored** だった。

### 対象 crate の試験

- `hl-editlist`: **20 passed / 0 failed**
- `hl-analysis`: **3 passed / 0 failed**
  - 既知 128 BPM クリック列で tempo が 128±2 BPM、ビート位相誤差が 40ms 未満
  - 合成映像で輝度シーンチェンジ検出
  - 合成映像の既知矩形出現で ROI イベント検出
- `hl-mcp`: **1 passed / 0 failed** の stdio 子プロセス結合試験
  - `initialize` → `notifications/initialized` → `tools/list`（7 個ちょうど）→ 合成素材で `analyze_media` → `set_editlist` → `inspect_editlist` → `validate_editlist` → `render_proxy_segment` → `get_rendered_frames`
  - receipt ファイルと proxy/PNG の存在、cache metadata、同一オプションでの cache hit、異なる sampleFps での再解析、workspace 外 EditList への proxy render 拒否も確認した

### 実素材デモ

読み取り専用の `D:\obs\sample-15.mp4` を解析した。成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase3\`:

- `replay-analysis.json` — 実素材の `AnalysisDocument`
- `demo-summary.json` — デモ集計
- `click-bgm-analysis.json` — 合成 128 BPM クリック BGM の解析
- `synthetic-click-128bpm.wav` — ローカル生成した BGM 入力
- `evidence\*.png` — 現行 JSON から参照される 218 枚（kill/scene/audio event の根拠フレーム）

素材と解析条件:

- 映像: HEVC 2560x1440 240fps、179.796 秒、43,151 フレーム、BT.709 limited、GOP mean/max 250
- 音声: AAC 48kHz stereo、179.797 秒
- 解析: 2fps・320x180、359 サンプルフレーム

検出数（あくまで候補）:

| type | count |
|---|---:|
| `killFeedLineCandidate` | 124 |
| `gunshotCandidate` | 21 |
| `hitSoundCandidate` | 54 |
| `sceneChange` | 37 |

音声オンセットは 423 個。ゲーム音声のテンポ推定は 146.25 BPM / confidence 0.118 で、BGM ではない実戦音声なので参考値にすぎない。合成 128 BPM クリック BGM は 126.5 BPM / confidence 0.995、63 beats、16 downbeats だった。BPM の 1.5 差はテンポ走査刻みとクリック列の自己相関によるもので、ビート間隔は 128 BPM 格子に追従している。

### キル候補の目視確認（正直な評価）

320x180 の根拠フレームを複数確認した。結論として、現状は**高リコールの候補抽出であり、キル確定検出器ではない**。

| time | 目視結果 |
|---:|---|
| 1.5s / 5.0s / 13.5s | 購入フェーズまたはスコアボード表示。右上パネルの変化を拾っており、 false positive |
| 28.5s | 通常プレイ画面。右上に細い白文字らしき行があり plausible だが、低解像度では確証は弱い |
| 47.0s | 通常プレイ画面。右上に複数行のキルフィードらしい文字/色が見え、true positive らしい |

124 件 / 179.5 秒は実際のキル数より明らかに多い。特に購入フェーズの右側スコアボードと、キルフィード滞留中の微小変化を連続イベントとして拾う問題がある。confidence も 0.7〜0.88 の false positive が多く、現状は絶対値ではなくソート用にしか使えない。`gunshotCandidate` / `hitSoundCandidate` は音声オンセットの構造化には成功しているが、今回は音を聴いた個別確認までは行っていない。

この精度不足は Phase 3 の受け入れとして残課題にする。構造化イベント・confidence・根拠フレーム・MCP 反復確認の土台は動いている。

## Phase 3b: Valorant キル検出の精度改善（2026-11-27）

### 正解データ

`D:\obs` の 240fps リプレイ 3 本（11/25・11/26・11/27）について、右上キルログ領域を 2fps で切り出したコンタクトシートを目視し、行が視認できるようになった時刻を約 0.25 秒単位で手動ラベルした。ラベルは `crates/hl-analysis/tests/fixtures/valorant-replay-2026-11-*.killfeed-labels.json` にあり、`ownKill`・`ownDeath`・`otherKill`・`otherFeed`（蘇生などキルではない行）を区別する。素材本体はコミットしていない。 ffmpeg の 2fps 抽出は出力時刻より約 +0.25 秒遅いフレームを拾うため、±0.5 秒評価に収まる近似時刻として扱った。

評価は `cargo run -p hl-analysis --example hl_killfeed_eval -- <labels-json> <media-mp4> [artifact-dir] [sample-width]`。`killFeedLineCandidate` を全キルログ行、`ownKillCandidate` を自分のキルとして、時刻差 ±0.5 秒以内を greedy に一対一対応させる。同時刻の多重キルはラベル・予測とも重複エントリとして数える。

### 検出器の変更

- 固定 ROI 差分ではなく、正規化した 4 レーン（おおよそ y=0.113–0.254, x=0.74–1.0）でチーム色（緑・赤）の帯、白文字、水平方向の coverage を判定
- 自分のキルは行左端の黄色縁（自分が倒された行は右端）を使い、`ownKillCandidate` として分離
- 行は下へ追加され、古い行は上へずれるため、下側レーンからの移動を fingerprint で抑止し、滞留行の連続検出を減らした
- 自分のキル候補は 5.5 秒以内の類似 fingerprint を再イベント化しない
- 320px では黄色縁が 1–2px に潰れるため、既定 sample width を 480px に変更した。レーン座標は正規化済みで、1080p/1440p に依存しない
- 購入画面・スコアボードの大きな色面は、レーン内の狭い帯形状・チーム色ペア・水平 coverage を満たさない形で抑制している

### 改善前後（180 秒、±0.5 秒）

改善前の検出器は自分のキルを区別しないため、own kill の precision/recall は 0 として扱った。全キルログの baseline は、Phase 3 で保存済みだった 11/27 素材の JSON を同じラベルに突き合わせたもの（17 truth / 124 predictions / TP14 / FP110 / precision 0.113 / recall 0.824 / F1 0.199）。

| material | rows P / R / F1 | own kill P / R / F1 |
|---|---:|---:|
| baseline 11/27（旧 ROI 差分） | 0.113 / 0.824 / 0.199 | 0 / 0 / 0 |
| 11/27 | 0.636 / 0.412 / 0.500 | 1.000 / 1.000 / 1.000 |
| 11/26 | 0.467 / 0.500 / 0.483 | 1.000 / 0.500 / 0.667 |
| 11/25 | 0.324 / 0.600 / 0.421 | 0.778 / 1.000 / 0.875 |
| **aggregate** | **0.413 / 0.510 / 0.456** | **0.846 / 0.786 / 0.815** |

自分のキルは **precision 0.846・recall 0.786** で、precision は目標 0.8 を超えたが recall は 0.8 にわずかに届かなかった（11/14 TP、2 FP、3 FN）。残る FN はすべて 11/26 の 64s・153s 付近などで、行の左端が crop 境界ぎりぎり、または前の行の消失と入れ替わるタイミングで黄色縁が安定しないものだった。一方、11/25 の 124.5–126.5s 付近には複数行の移動・消失を新規行と誤認する FP が残った。

全キルログ行の precision/recall は自分のキルより低い。これは通常行が黄色縁を持たず、同色蘇生行・長い名前による行幅変化・複数行の同時シフトを fingerprint だけでは安定追跡できないためである。特に 11/25 は複数行が短時間に入れ替わり、予測 37 / truth 20 と過剰だった。全行追跡の精度は今後の課題であり、少なくとも自分のキル抽出は実用に近い水準まで改善した。

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase3b\`（目視用切り抜き、scan、評価 JSON、根拠フレーム、rust-check ログ）にある。

## Phase 3c: キル検出 recall 改善（2026-11-27）

### 検出器の変更

- 解析 crop を x=0.66–1.0 へ広げ、長い行でも左端の黄色縁を欠かさないようにした。レーン位置は実素材の 480px フレームで測り直した
- 各行を 32bin×4色 fingerprint として追跡し、行の作成順を保つ動的計画法で上下移動を同一行へ割り当てる。短い消失は 1.5 秒の記憶で跨ぎ、2 フレーム以上確認できた行だけを数える
- 入れ替わり時に fingerprint が一時的に汚染されても同一行へ戻れるよう、matching 閾値を 0.90 とした。一方で環境の大きな緑/赤面は、右寄せ形状・右半分への分布・左端への bleed がないことで除外する
- 黄色縁は単なる画素数ではなく、列 projection の peak・±1列への集中度・複数フレーム多数決で判定する。自分が倒された行の右端黄色とは左右の票で分ける
- 新規に `sample-12.killfeed-labels.json` を目視で作り、多重キル・性能 HUD への重なり・煙/壁の色面を含む 15 行を追加した

### 4 本 aggregate（180 秒、±0.5 秒）

| material | rows P / R / F1 | own kill P / R / F1 |
|---|---:|---:|
| 11/25 07:20 | 0.810 / 0.850 / 0.829 | 0.857 / 0.857 / 0.857 |
| 11/25 06:24（新規） | 0.933 / 0.933 / 0.933 | 0.800 / 0.800 / 0.800 |
| 11/26 | 1.000 / 1.000 / 1.000 | 1.000 / 1.000 / 1.000 |
| 11/27 | 1.000 / 1.000 / 1.000 | 1.000 / 1.000 / 1.000 |
| **aggregate** | **0.925 / 0.939 / 0.932** | **0.895 / 0.895 / 0.895** |

自分のキルは **precision 0.895・recall 0.895**（17/19 TP、2 FP、2 FN）で目標の両方 0.8 を達成した。全行も Phase 3b の F1 0.456 から **0.932** へ改善した。新規素材単体でも own kill は precision/recall とも 0.800、全行 F1 は 0.933 で、既存 3 本だけへの過学習ではないことを確認した。残る誤差は 11/25 07:20 の複数行入れ替わりと、同時多重キルで片方の初出が 0.5–1.0 秒遅れる箇所である。

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase3c\`（Python prototype、目視用切り抜き、rust評価 JSON、根拠フレーム、rust-check ログ）にある。

## Phase 3d: 同時多重キルの初出遅れ・実音検証・timeMap 音合わせ（2026-11-28）

### キルログ: 4fps 化と第 5 ラベル素材

同時多重キルの初出遅れは、追跡前の入力解像度が 2fps（500ms 格子）だったことが主因だった。`AnalyzeOptions::default` と MCP `analyze_media` の既定 sample fps を **4fps** に上げ、キル行追跡は既存の ordered fingerprint tracking をそのまま使った。4fps では confirm に必要なフレーム数と 1.5 秒 memory が frame delta から計算されるため、確認待ちによるイベント時刻の遅れは増えない（イベント時刻は最初に観測したフレームへ遡る）。

新規に `sample-11.killfeed-labels.json`（`sample-11.mp4`、16 行、同時出現・行入れ替わりを含む）を目視で追加した。評価は ±0.5 秒、180 秒、sample width 480。共通 4 本での前後比較:

| condition | rows P / R / F1 | mean / median / max abs error | mean signed error |
|---|---:|---:|---:|
| 2fps、4 本 aggregate | 0.925 / 0.939 / 0.932 | 0.197 / 0.000 / 0.500 s | +0.197 s |
| 4fps、同じ 4 本 aggregate | **0.955 / 0.955 / 0.955** | **0.112 / 0.000 / 0.250 s** | **+0.094 s** |
| 4fps、5 本 aggregate | **0.963 / 0.963 / 0.963** | **0.124 / 0.000 / 0.500 s** | **+0.110 s** |

自分のキルは共通 4 本で precision/recall とも 0.895 のままだが、時刻誤差は mean 0.206→0.118 秒、max 0.5→0.25 秒へ改善した。5 本 aggregate では own kill precision 0.905 / recall 0.864。第 5 素材単体では全行 16/16 TP で precision/recall とも 1.0、own kill は 2/3（141.5 秒の黄縁が検出できず 1 FN）だった。最大 0.5 秒誤差は 175.5 秒行で、フラッシュ状の画面に重なり最初の 1 フレームを拾えなかったためである。11/25 07:20 は rows 0.900/0.900 まで改善したが、158 秒の `otherFeed` と 126 秒同時キル重複の扱いに残課題がある。

### 音声: 実素材オンセット検証と段階イベント

音声オンセットに周波数帯 power fraction、attack ratio、peak RMS、50/150ms decay を追加し、centroid だけの分類をやめた。`fireCandidate` / `hitCandidate` は transient 形状と帯域形状で候補化し、confidence は実素材でのキル前イベント一致率に合わせて低めに校正した。さらに `killFeedLineCandidate` と前 1.5 秒以内の fire・前 1.2 秒以内の hit を結び、`stage=confirmed` の `killConfirmed` イベントを出す。details には `linkedFireTime` / `linkedHitTime` / `fireToConfirmSeconds` / `hitToConfirmSeconds` / `ownKill` を入れる。

5 本の own kill ラベル 22 件に対する proxy 評価（候補がキル前 window に入るか）では:

| candidate | count | candidate match rate | own kill coverage | mean confidence |
|---|---:|---:|---:|---:|
| fire（1.5 秒前まで） | 159 | 0.101 | 0.545 | 0.139 |
| hit（1.2 秒前まで） | 32 | 0.094 | 0.182 | 0.122 |

旧 centroid だけの heuristic は gunshot match rate 0.05 / coverage 0.105、hit match rate 0.106 / coverage 0.789 だった。fire は帯域・attack 特徴で match rate と coverage を改善した。hit 側は高周波オンセットの多くが銃声自体であり、高周波 recall を追うと fire を食ってしまうことが分かった。そのため現行は意味分離を優先した strict hit にし、coverage は低い。hit/fire の音響分離は未解決であり、confidence は「キルに結び付く確率」としては低い値が正しい、という校正結果である。

### validate_editlist: timeMap 出力時刻のずれ

`validate_editlist` の `analysisRef` 処理に `beatEventAlignment` を追加した。各映像イベントについて `eventSourceTime - clip.sourceRange.start` を `clip.time_map.invert()` に通し、clip-local output time、clip 先頭を足した output time、最近接 marker との `markerMinusEventMs` / `markerMinusEventFrames`（出力 fps 換算）を返す。速度が 1x→3x へ線形変化するクリップで、source offset 4 秒が output 2.0 秒に写像され、2.02 秒 marker との差が +20ms/+1.2frames になる unit test を追加した。

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase3d-analysis-improvements\`（`killfeed-before-after-summary.json`、`audio-final-proxy-metrics.json`、5 本の評価 JSON、目視ラベル用 scan、rust-check ログ）にある。

## Phase 3e: 黄縁・death recap 除外・fire/hit 音響特徴（2026-11-28）

### 変更

- 141.5 秒で取りこぼした薄い黄縁に合わせ、黄色判定を高彩度の狭い色相条件へ広げ、列 peak ではなく peak ±1 列の局所集中度で投票するようにした。11/23 21:35 素材では own kill 3/3、全行 16/16 となり、この FN は解消した
- キルログ 5 本目（`sample-10.mp4`）として 22 行の候補補助目視ラベル `sample-10.killfeed-labels.json` を追加した。蘇生/非キル行、同時行、性能 HUD 重なりを含む
- デスリキャップ/性能 HUD の緑単色面を弾くため、単色行は白い武器/アイコン画素を必須にし、最下段 lane 5 はチーム色ペア行だけに限った
- 音声オンセットに spectral flatness、spectral peak、帯域別 positive flux fraction、立ち上がり時間、持続時間を追加し、envelope を 1024→512 sample hop へ細かくした。MCP analysis cache version を 2 に上げた
- fire は broadband/noise-like（flatness・低域+中高域 power・attack・peak・decay）、hit は短持続かつ集中した positive flux を使う。両者は同じオンセットに共存できる（最後の銃声と命中音が重なるため）

### 5 本評価（180 秒、±0.5 秒、480px/4fps）

| condition | rows TP/FP/FN | rows P / R / F1 | rows mean abs error | own TP/FP/FN | own P / R / F1 | own mean abs error |
|---|---:|---:|---:|---:|---:|---:|
| Phase 3d、5 本 | 79/3/3 | 0.963 / 0.963 / 0.963 | 0.124 s | 19/2/3 | 0.905 / 0.864 / 0.884 | 0.118 s |
| Phase 3e、5 本 | 76/6/6 | 0.927 / 0.927 / 0.927 | 0.139 s | 18/6/4 | 0.750 / 0.818 / 0.783 | 0.139 s |

11/23 21:35・11/26・11/27 は全行 F1 0.941–1.000 で、11/23 の黄縁 FN は解消した。一方、11/25 の 149–151 秒クラスタと 123–126 秒クラスタで行の入れ替わり/同時行の初出誤りが残り、5 本 aggregate では Phase 3d を戻せていない。123–126 秒では lane 5 を復活させたことで同時行自体は lane 5 の 2 行として分離されたが、124.5 秒の行が 123.5 秒に早発し、もう 1 件の 126 秒行は lane 4/5 の入れ替わりに埋もれる。特に古い行の消失直後に似た赤赤行が同じ lane に出ると、ordered fingerprint が新行を古い track へ吸収する。121 秒行の目視では、左端の黄色が自分のキル本体ではなくアシスト肖像の highlight だった。own kill 本線とアシスト帯を x 位置・幅で分ける必要がある。

ホールドアウト素材では全行 TP21/FP0/FN1（P/R/F1 = 1.000/0.955/0.977、時刻誤差 0 秒）、own kill TP7/FP0/FN1（P/R/F1 = 1.000/0.875/0.933、時刻誤差 0 秒）だった。ただしこのラベルは候補時刻を目視確認して作ったため完全な blind test ではなく、種別判定と過剰適合の確認として扱う。

### fire/hit proxy（5 本、own kill 22 件）

| candidate | count | candidate match rate | own kill coverage | mean confidence | mean time before kill |
|---|---:|---:|---:|---:|---:|
| fire（1.5 秒前まで） | 95 | 0.200 | 0.682 | 0.142 | 0.479 s |
| hit（1.2 秒前まで） | 38 | 0.132 | 0.273 | 0.115 | 0.365 s |

Phase 3d から fire は 159 件/match 0.101/coverage 0.545 へ対し、候補を絞りつつ match rate と coverage を改善した。hit は 32 件/match 0.094/coverage 0.182 から小幅改善したが、依然として弱い。全特徴を使った弱ラベル logistic probe でも素材分割 holdout の平均 ROC-AUC は 0.674、平均 AP は 0.140（positive base rate 85/1637=0.052）に留まった。数値上も、命中音は最後の銃声と時間的・周波数的に重なり、単発オンセット特徴では完全には分離できない。現行 hit は「確実な独立命中音」ではなく、銃声にマスクされた短い集中 flux への弱い proxy として扱うべきである。

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase3e-analysis-finish\`（評価 JSON、ホールドアウト切り抜き、rust-check ログ）にある。

## Phase 3f: 同時キル追跡と黄縁/チーム色の分離（2026-11-28）

### 変更

- 黄色判定を色相 43–75°・彩度差 65 以上に絞り、肌色/肖像画の橙や薄い白文字を黄縁から外した。141.5 秒の薄い黄縁に必要な淡い黄色 `(225,212,151)` は残し、`(203,189,145)` や `(224,167,97)` は除外する unit test を追加した
- 味方チーム色を「緑優勢」ではなく、青成分を伴う cyan-teal の色相・彩度条件へ変更した。葉/壁の yellowish green や、空・雪面の低彩度 cyan をキルログ帯と混同しにくくした
- チーム色ペア行は左右両端の欠けだけで落とさず、右寄せ・右半分 coverage を満たせば長い行として認める。単色行は白い武器/アイコン画素を 20 以上要求し、ペア行も小さい側チーム色を 30 以上要求した
- キルログ行は下方向には既存 track へ結び付けず、未一致行も下側 suffix だけを新規 track にする。新生行は半透明でシーン色を拾う最初の 3 フレームだけ fingerprint 許容を緩め、安定後は従来閾値に戻す。確認済み track の直後に上位 lane へ移った類似 fingerprint の重複 track は再イベント化しない

### 5 本評価（180 秒、±0.5 秒、480px/4fps）

| condition | rows TP/FP/FN | rows P / R / F1 | rows mean abs error | own TP/FP/FN | own P / R / F1 | own mean abs error |
|---|---:|---:|---:|---:|---:|---:|
| Phase 3d、5 本 | 79/3/3 | 0.963 / 0.963 / 0.963 | 0.124 s | 19/2/3 | 0.905 / 0.864 / 0.884 | 0.118 s |
| Phase 3e (`db05bb1`)、5 本 | 76/6/6 | 0.927 / 0.927 / 0.927 | 0.139 s | 18/6/4 | 0.750 / 0.818 / 0.783 | 0.139 s |
| Phase 3f、5 本 | **80/4/2** | **0.952 / 0.976 / 0.964** | **0.123 s** | **21/1/1** | **0.955 / 0.955 / 0.955** | **0.119 s** |

### 6 本集計と holdout（180 秒、±0.5 秒、480px/4fps）

| condition | rows TP/FP/FN | rows P / R / F1 | rows mean abs error | own TP/FP/FN | own P / R / F1 | own mean abs error |
|---|---:|---:|---:|---:|---:|---:|
| 6 本 aggregate | 101/4/3 | 0.962 / 0.971 / 0.967 | 0.097 s | 28/1/2 | 0.966 / 0.933 / 0.949 | 0.089 s |
| holdout 11/23 03:35 | 21/0/1 | 1.000 / 0.955 / 0.977 | 0.000 s | 7/0/1 | 1.000 / 0.875 / 0.933 | 0.000 s |

素材別:

| material | rows TP/FP/FN | rows P / R / F1 | rows mean err | own TP/FP/FN | own P / R / F1 | own mean err |
|---|---:|---:|---:|---:|---:|---:|
| 2026-11-23 | 16/0/0 | 1.000 / 1.000 / 1.000 | 0.172 s | 3/0/0 | 1.000 / 1.000 / 1.000 | 0.083 s |
| 2026-11-23-0335 | 21/0/1 | 1.000 / 0.955 / 0.977 | 0.000 s | 7/0/1 | 1.000 / 0.875 / 0.933 | 0.000 s |
| 2026-11-25-0624 | 15/0/0 | 1.000 / 1.000 / 1.000 | 0.117 s | 5/0/0 | 1.000 / 1.000 / 1.000 | 0.150 s |
| 2026-11-25-0720 | 18/4/2 | 0.818 / 0.900 / 0.857 | 0.114 s | 6/1/1 | 0.857 / 0.857 / 0.857 | 0.125 s |
| 2026-11-26 | 14/0/0 | 1.000 / 1.000 / 1.000 | 0.089 s | 6/0/0 | 1.000 / 1.000 / 1.000 | 0.083 s |
| 2026-11-27 | 17/0/0 | 1.000 / 1.000 / 1.000 | 0.118 s | 1/0/0 | 1.000 / 1.000 / 1.000 | 0.250 s |

11/25 06:24 の 149.5/150.0 秒同時キルは、半透明の新生行を追跡したまま 2 行として分離できた。11/25 07:20 の 123–126 秒でも 124.5/125.75 秒の lane 5 行は残るが、123.5 秒の早発行と 126 秒のもう 1 行は残課題である。155.5/159.0/170.0 秒の誤行と 158 秒 `otherFeed` も残る。holdout の 152.75 秒は 2 行同時出現のうち `otherKill` 1 行だけ FN で、own kill 側は precision/recall とも 0.8 を超えている。

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase3f-killfeed-fix\`（6 本の評価 JSON、candidate/final 比較、rust-check ログ）にある。

## Phase 3g: 手付け音ラベル・高音ペア命中音・自己テンプレート照合（2026-11-28）

### 変更

- 3 本（2026-11-25 06:24、2026-11-25 07:20、2026-11-26）について、キル前後 15 窓に fire 40・hit 21・killConfirm 15 の音響オンセット ラベルを作り、`tests/fixtures/*.audio-labels.json` に入れた。時刻はキルログ行の視認時刻ではなく波形/スペクトログラム上の音響オンセット。最終弾に埋もれる致命 hit は `maskedByFire` として区別した
- FFT オンセットへ 8.4/11.7 kHz 付近の同時・持続 narrowband tone pair score、自前録画から切り出した hit/kill PCM テンプレートとの正規化相互相関を追加した。hit ding は銃声の 70ms refractory に隠れることがあるため、tonal pair の立ち上がりは broadband onset とは別候補にする。kill は 4 個の自己テンプレート一致と持続 tonal tail を conservative に結合し、`killConfirmSoundCandidate` として出す
- `hitCandidate` / `killConfirmSoundCandidate` は confidence 0.5 未満を stage event 評価・出力対象にしない。`killConfirmed` には近接した kill sound の時刻・confidence もリンクする。MCP analyzer cache version は 3
- `hl_audio_eval` / `hl_audio_probe`、fixture parse・合成 tone pair・窓内評価の regression test を追加した

### ±50ms 評価（3 本 aggregate、ラベル窓内）

| event | truth | predicted | TP/FP/FN | precision | recall | mean abs error |
|---|---:|---:|---:|---:|---:|---:|
| fire（参考） | 40 | 17 | 11/6/29 | 0.647 | 0.275 | 0.003 s |
| hit | 21 | 8 | 5/3/16 | 0.625 | 0.238 | 0.007 s |
| killConfirm sound | 15 | 5 | 4/1/11 | **0.800** | 0.267 | 0.013 s |

hit 内訳は maskedByFire 4/15（recall 0.267）、それ以外 2/6（recall 0.333）。目標 precision 0.8 / recall 0.6 には届かなかった。killConfirm は precision だけ 0.8 に達したが recall が低く、hit は両方不足である。従来の proxy（fire match 0.200/coverage 0.682、hit match 0.132/coverage 0.273）とは母集団・窓・許容誤差が違うため直接比較ではないが、±50ms の明示ラベルでは現行 fire/hit の recall がかなり低いことが分かった。

### 取りこぼし原因

1. **致命 hit と最終銃声の重なり**: masked hit は 15 件中 11 件を逃した。hit を kill sound 連動で出しても kill 自体を逃すと hit も連鎖的に逃す。単発オンセット power/flux は銃声に支配され、hit 単独の位相・時間分解が残らない
2. **kill 音の killstreak/skin 変化**: 同一ソース位置では自己テンプレート相関が 0.724–1.000 に達する一方、別素材・別 killstreak では 0.2–0.45 程度に落ち、普通の銃声/効果音と重なる。4 テンプレートでは網羅できず、killConfirm 15 件中 11 件が FN
3. **低音声オンセット未分離**: kill 音が最終射撃 transient に内包されると独立 onset が立たず、±25ms の template search がグリッド上の射撃 onset に依存する。tonal hit も 10.7ms hop/46.9Hz bin では ding の立ち上がりが ringing peak 側へ寄ることがある
4. **正例数不足**: hit の非マスク正例は 6 件だけで、body hit と headshot ding を分ける十分な統計ではない。ラベルは波形/スペクトログラム目視だが、重なり区間の hit 時刻は物理的な発生推定を含む

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\audio-events\`（目視用 waveform/spectrogram、template scan、評価 JSON、rust-check ログ）にある。


## Phase 3h: キルログ逆算の連続テンプレート照合（2026-11-28）

### 変更

- 音ラベルを 2026-11-23 21:35 と 2026-11-27 の 2 本に追加し、fixture は 5 本になった。追加側は連続 reference scan のピークを手がかりに波形/スペクトログラム上の broadband/tail を確認した半自動ラベルで、embedded template には入れていない holdout として扱う
- 既存 3 本の killConfirm 音響オンセットから 0.25 秒の自己録画テンプレートを 15 個に拡張した。素材・キルストリーク位置・武器/スキン混在の典型波形を辞書化したもので、外部 ML モデルは使っていない
- `killConfirmSoundCandidate` に、visual own kill を粗いアンカーとして ±0.8 秒を連続 lag で normalized cross-correlation する経路を追加した。従来の broadband onset 上だけの ±25ms 照合と違い、最終銃声に埋もれて独立 onset が立たない位置も探索する。相関は FFT convolution で計算し、視認時刻から 0.35 秒を超えて離れる候補へ弱い temporal penalty を掛ける。近接した複数 visual row が同じ音を指す場合は 120ms 以内を dedupe する
- `hl_audio_eval` の visual sampling を killfeed 評価と同じ 480px/4fps に合わせ、MCP analyzer cache version を 4 に上げた。FFT correlation が正しい lag を返す regression test と 5 fixture parse test を追加した

### ±50ms 評価（killConfirm sound、visual anchor 条件付き offline scan）

下表は音響検出段を分離するため、正解 visual own kill 行を粗いアンカーにした offline prototype の値である。visual 検出を含む end-to-end 値ではない。前段は Phase 3g の onset-grid detector、後段は連続 scan である。

| set | event | truth | predicted | TP/FP/FN | precision | recall |
|---|---|---:|---:|---:|---:|---:|
| Phase 3g・元 3 本 before | killConfirm sound | 15 | 5 | 4/1/11 | 0.800 | 0.267 |
| 元 3 本 after（template 素材を含む） | killConfirm sound | 15 | 15 | 15/0/0 | **1.000** | **1.000** |
| 追加 2 本 holdout after | killConfirm sound | 4 | 4 | 2/2/2 | 0.500 | 0.500 |
| 5 本 aggregate after | killConfirm sound | 19 | 19 | 17/2/2 | **0.895** | **0.895** |

目標の precision ≥0.8・recall ≥0.6 は 5 本 aggregate では killConfirm sound で達した。ただし 15 個の embedded template のうち 11 個は元 3 本の正例から切り出しているため、元 3 本の 1.000/1.000 は一般化性能ではなく dictionary source performance を含む。holdout 2 本では 73.4 秒と 160.6 秒で相関の低い別 killstreak/skin 音を外し、precision/recall とも 0.5 に留まる。したがって「自分の録画辞書を使えば目標値に届く」ことは確認できたが、未知素材への一般化は未完である。

hit 側の致命 hit reverse selection も調べた。高時間分解 broadband transient は ±50ms の正しい最終射撃候補を多く生成するが、tail 中の疑似 transient と最終弾の分離が線形特徴では不足で、実装には到らなかった。fire/hit の単発オンセット性能は Phase 3g と変えていない。

### 残る原因

1. cross-material な raw waveform 相関は 0.13〜0.46 と低く、同じ正解位置でも noise/reverb/final shot mixture が残る。holdout の low-correlation kill では visual-time prior だけでは足りない
2. visual row 検出時刻は±0.8秒アンカーとして使えるが、end-to-end では detector の行時刻量子化・重複行が残る。今回の offline 表は visual oracle 条件なので、映像側 FN は音響 FN として数えていない
3. hit/fire 分離は未解決。最終弾候補は存在しても、kill tail 中の変動と attack/presto 特徴が重なる

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\audio-recall-improvement\`（template scan、holdout scan、追加ラベル生成 script、`guided-scan-measurement.json`、rust-check ログ）にある。


## Phase 3i: leave-one-out 評価と multi-template mean scan（2026-11-28）

### 変更と評価方法の修正

Phase 3h の 5 本 aggregate P0.895/R0.895 は、評価対象と同じ録画から切り出した template を辞書に残したままだったため一般化性能としては取り消す。今回は 1 本ずつ評価対象を外し、残り 4 本由来の template だけで scan する leave-one-recording-out を正とした。あわせて `master` を取り込み、amfbench の `AdapterSelection` 不整合は共有 target 経由の artifact ではなく master 側の正式な仕様変更であることを確認した。

実装は、visual own kill ごとに ±0.8 秒を連続 lag で scan する点は変えず、「最も強い 1 template の最大相関」から「15 template の相関を lag ごとに平均した系列の最大」へ変えた。単一 template の偶然一致は銃声でも 0.3–0.5 に達する一方、正しい kill 音では複数 template が同じ lag に弱く揃うことが多いためである。MCP analyzer cache version は 5。

### visual oracle 条件の leave-one-out（±50ms、killConfirm sound）

正解 visual own kill を anchor にした offline scan。before は 7d55584 の single-best-template scan、after は今回の mean aggregation である。

| condition | truth | predicted | TP/FP/FN | precision | recall |
|---|---:|---:|---:|---:|---:|
| before: single best template | 19 | 19 | 4/15/15 | 0.211 | 0.211 |
| after: 15-template mean scan | 19 | 19 | 9/10/10 | **0.474** | **0.474** |
| exploratory: onset candidate + small linear model | 19 | 19 | 10/9/9 | 0.526 | 0.526 |

small linear model は Python 側の検証で、実装には入れていない。いずれも目標 P0.8/R0.6 に届かない。

### end-to-end（480px/4fps、180秒、±50ms）

`hl_killfeed_eval` が出力した実 `analyze_media` document を再利用し、5 本の audio label window 内だけを評価した。visual oracle ではなく visual detector 込みである。

| event | truth | predicted | TP/FP/FN | precision | recall |
|---|---:|---:|---:|---:|---:|
| fire | 56 | 20 | 14/6/42 | 0.700 | 0.250 |
| hit | 25 | 11 | 5/6/20 | 0.455 | 0.200 |
| killConfirm sound | 19 | 6 | 5/1/14 | **0.833** | **0.263** |

killConfirm は precision だけ 0.8 を超えたが recall 0.263 で目標未達である。visual oracle の 0.474 より低い主因は、visual row 時刻と手付け音ラベル window のずれ、複数行/重複行、confidence 0.5 未満または window 外の候補を数えない end-to-end 評価側の差である。

### キルログ非劣化（6 本、180秒、±0.5秒、480px/4fps）

| condition | rows TP/FP/FN | rows P / R / F1 | own TP/FP/FN | own P / R / F1 |
|---|---:|---:|---:|---:|
| Phase 3f baseline | 101/4/3 | 0.962 / 0.971 / 0.967 | 28/1/2 | 0.966 / 0.933 / 0.949 |
| Phase 3i after | 101/4/3 | **0.962 / 0.971 / 0.967** | 28/1/2 | **0.966 / 0.933 / 0.949** |

音声変更によるキルログ検出の回帰はない。

### 残る原因（数値）

1. cross-recording の template 相関は正例でも 0.17–0.47、銃声などの負例でも 0.2–0.4 に達し、単一波形照合では重なる。mean aggregation で P/R 0.211→0.474 に改善したが、誤った銃声ピークが正しい kill 音より強い例が残る
2. 音響オンセットは visual row から -0.607〜+0.303 秒に分布し、±50ms に直接換算できない。temporal prior を強めると誤り側へ寄るため今回は外した
3. 帯域 envelope、new narrowband ridge、持続 tonal 成分を加えた leave-one-out 線形モデルでも最良 10/9/9（P/R 0.526）どまりで、実装する根拠として不足だった
4. hit は end-to-end P0.455/R0.200。最終銃声に埋もれる masked hit の分離は未解決である

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\audio-recall-improvement\`（leave-one-out scan、feature/ML 検証、6 本 killfeed JSON、end-to-end audio 集計、rust-check ログ）にある。


## Phase 3j: FFT normalized correlation の修正と最終測定（2026-11-28）

### 修正内容

`guided_correlation_scan_recovers_embedded_lag` が expected lag 173 に対して 2675/3241 などを返した原因を再現調査した。FFT convolution の向きと `start + template_len - 1` の index 換算は正しく、総当たり直接相関とも一致していた。実際の不具合は、完全無音またはほぼ無音 window では normalized correlation の分母がほぼ 0 になり、FFT roundoff だけの微小 numerator が `1e-12` の fallback 分母で増幅され、正しい lag の相関 1.0 を 5 桁上回る巨大値になっていたことだった。

そこで `correlation_scan` は window の centered power が `1e-10` 以下なら相関 0 を返すようにした。合成信号試験は、中央・先頭・末尾への埋め込み、正負 1 sample のずれ、反転波形、完全無音 window を含み、FFT scan が総当たり直接相関と 0.002 未満で一致することを確認する。hl-analysis は 11/11 test pass、workspace 全体では rust-check 内 99 suite・931 passed・0 failed（1 ignored）だった。

### visual oracle 条件の leave-one-out 最終値（±50ms、killConfirm sound）

1 本ずつ評価対象の録画由来 template を外し、残り 4 本由来 template の lag ごと平均相関で scan した。実装と同じく threshold 0.025 と 120ms dedupe を適用し、無音 window guard も再現した offline scan である。Phase 3i の P0.474/R0.474 は guard 前 cache と実装詳細の差を含むため、下記を最終値とする。

| condition | truth | predicted | TP/FP/FN | precision | recall |
|---|---:|---:|---:|---:|---:|
| final: leave-one-out 15-template mean scan | 19 | 20 | 10/10/9 | **0.500** | **0.526** |

目標 precision ≥0.8 / recall ≥0.6 には届かなかった。これ以上の検出手法追加は行わず、この値を音声判定の generalization 最終値とする。

### end-to-end 最終値（480px/4fps、180秒、±50ms）

正しい guided scan を含むことをバイナリ文字列で確認した `hl_killfeed_eval` の実 `analyze_media` document を使い、5 本の audio label window 内だけを評価した。こちらは leave-one-out ではなく、評価対象と同じ録画由来 template も辞書に入った通常動作の値である。また `killConfirmSoundCandidate` には visual-guided scan と従来 onset-grid detector の両方が含まれる。

| event | truth | predicted | TP/FP/FN | precision | recall |
|---|---:|---:|---:|---:|---:|
| fire | 56 | 23 | 17/6/39 | 0.739 | 0.304 |
| hit | 25 | 14 | 5/9/20 | 0.357 | 0.200 |
| killConfirm sound | 19 | 23 | 16/7/3 | **0.696** | **0.842** |

内訳として visual-guided 候補だけでは 14/5/5（P0.737/R0.737）、onset-grid 候補だけでは 2/2/17（P0.500/R0.105）だった。通常動作では recall は 0.6 を超えるが、precision が 0.8 未満であり、leave-one-out の正とする値でも両指標が不足するため、目標は未達である。

### キルログ非劣化（6 本、180秒、±0.5秒、480px/4fps）

| condition | rows TP/FP/FN | rows P / R / F1 | own TP/FP/FN | own P / R / F1 |
|---|---:|---:|---:|---:|
| Phase 3f baseline | 101/4/3 | 0.962 / 0.971 / 0.967 | 28/1/2 | 0.966 / 0.933 / 0.949 |
| Phase 3j after | 101/4/3 | **0.962 / 0.971 / 0.967** | 28/1/2 | **0.966 / 0.933 / 0.949** |

音声側の変更によるキルログ検出の回帰はない。

### 残る原因（最終）

1. cross-recording の正例 mean correlation は 0.044–0.171 程度まで下がり、銃声や効果音の負例ピークと重なる。無音 window の数値異常は消えたが、波形そのものの類似度不足は残る
2. visual row 時刻と音のピークは常に一致せず、複数行・重複行・遅い行が残る。end-to-end の誤検出には visual anchor 側のずれも含まれる
3. hit は P0.357/R0.200 で、最終銃声に埋もれる masked hit の分離は未解決である

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\audio-recall-improvement\`（`loo_guarded_final.txt`、`loo-guarded-final.json`、`killfeed-fftfix2/`、`eval_audio_fftfix2.txt`、`rust-check-fftfix2.log`）にある。



## Phase 3k: proxy 区間の素材パス基準と timeMap 切り出し（2026-11-28）

### 修正内容

astra 第 2 レビュー 3 位・10 位への対応として、MCP の `render_proxy_segment` と GUI のクリップ分割で使う区間表現を修正した。

- `render_proxy_segment` は区間 EditList を出力ディレクトリへ書く前に `rebase_editlist_paths` で素材・音声・LUT・analysisRef の相対パスを元 EditList の基準から区間 JSON の基準へ張り替える。同名素材が別フォルダーにある場合でも、レンダラーは元プロジェクト側の素材を解決する
- proxy MP4 と区間 EditList は常に transaction id を含む `<stem>-<transaction>.mp4` / `<stem>-<transaction>.segment.editlist.json` に書く。従来の `proxy.mp4` / `proxy.segment.editlist.json` は上書きせず、ジョブ固有名が衝突した場合はエラーにする。レスポンスと receipt には requested output と実際の `outputPath` / `segmentEditlistPath` を両方記録する
- `TimeMap` に省略可の `outputOffset` を追加し、キーフレーム時刻を速度カーブ座標として扱う。通常クリップでは 0 で、区間切り出し後はクリップ内出力 0 が元カーブ上の切り出し位置に対応する。`TimeMap::cut` / `split_at` は切り出し範囲を覆う元キーフレームと `outputOffset` を保持するため、Ease 区間の途中で切っても速度と積分済みソース時刻を再近似しない
- MCP の区間切り出しと GUI の分割はこの共通実装を使う。速度キー表示・編集は `outputOffset` を差し引いたクリップ内出力時刻で行う。`outputOffset` は schemaVersion 1 に後方互換で追加された省略可フィールドで、既存 JSON は変更なく読める

### 回帰試験

- `hl-editlist`: すべての Ease について `cut` 後の各フレームでソース時刻・速度が元写像と一致すること、分割した 2 片の境界で速度と積分値が元と一致すること、非零 `outputOffset` が validation を通り負値が拒否されること、`outputOffset` 省略 JSON の互換性を確認する
- `hl-app`: すべての Ease について出力 2.0 秒で分割し、前後クリップの各フレームのソース時刻・速度が元クリップの対応位置と一致することを確認する
- `hl-mcp` 単体試験: すべての Ease について `render_proxy_segment` の区間切り出しが元の速度カーブを保つこと、ジョブ固有 artifact 名を確認する
- `hl-mcp` stdio 結合試験: `project/media/same.mp4` と `renders/media/same.mp4` の同名異内容素材を用意し、既存 `renders/proxy.mp4` と `renders/proxy.segment.editlist.json` のバイトが変わらないこと、返された artifact 名が transaction id を含むこと、区間 JSON の `../project/media/same.mp4` が decoy ではなく元素材へ解決されることを確認する

2026-11-28 の `powershell -File tools/rust-check.ps1` は build / clippy / fmt / deslop / test まで完走し、最終行は `OK: build / clippy / fmt / deslop / test all passed` だった。

## Claude Code から使う `.mcp.json` 例

`cargo build -p hl-mcp` 後、workspace（プロジェクト）ディレクトリを指定して起動する:

```json
{
  "mcpServers": {
    "highlight-editor": {
      "command": "C:\\path\\to\\repo\\target\\debug\\hl-mcp.exe",
      "args": [
        "--workspace",
        "C:\\path\\to\\highlight-project"
      ]
    }
  }
}
```

素材は read なので `D:\obs\...mp4` のような workspace 外パスを `analyze_media` / `get_frames` に渡せる。一方、`outputPath`、`outputDir`、EditList、proxy、receipt などの write 先は `--workspace` の中に置く。

## 残作業・制限

- 141.5 秒の薄い黄縁 FN と 11/25 06:24 の同時刻重複キルは解消した。一方、11/25 07:20 の 123–126 秒クラスタでは早発行と 126 秒の 1 行漏れが残り、155.5/159.0/170.0 秒の誤行と 158 秒 `otherFeed` の扱いも残る。holdout でも 152.75 秒同時 2 行のうち `otherKill` 1 行が FN
- 音声は Phase 3h で visual-guided 連続 template scan により 5 本 aggregate の kill sound P0.895/R0.895（visual oracle 条件）まで改善した。ただし holdout 2 本だけでは P/R 0.5、hit は未改善で、end-to-end の visual detector 込み測定と cross-material template の間引き/平均化、致命 hit の最終弾 selection が残る
- 音声イベントの根拠映像フレームは低レート映像サンプルの最近傍で、オンセット時刻そのものではない
- ダウンビートは 4/4 前提の単純位相選択。セクション検出や拍子推定は無い
- `analysisRef` の `beatEventAlignment` は timeMap を通した出力時刻差を返すようになった。ただし marker 選択は最近接のみで、楽曲セクションや impact 配置の評価はまだ無い
- 音声デコード失敗時は音声解析なしの document になる。`AnalysisDocument` に解析警告列はまだ無い
- proxy 書き出しは CPU/GPU パイプラインを通る実レンダリングなので、長区間では低解像度でも時間がかかる
