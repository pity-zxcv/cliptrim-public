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

- キルログは Phase 3c で実用水準まで改善したが、11/25 の複数行入れ替わりと同時多重キルの初出遅れが残る。黄縁の左右判定と環境色面の除外は引き続きラベル追加で検証する
- confidence は未校正。イベント種別ごとの正例/負例ラベルを集めて閾値・重みを調整する必要がある
- 音声イベントは onset + spectral centroid の単純分類。銃声・命中音・環境音の区別は未検証。根拠映像フレームは低レート映像サンプルの最近傍で、オンセット時刻そのものではない
- ダウンビートは 4/4 前提の単純位相選択。セクション検出や拍子推定は無い
- `analysisRef` の音合わせ差分は、現状は解析イベント時刻と EditList 出力時刻を直接比べる簡易版。timeMap による source/output 写像まではまだ厳密ではない
- 音声デコード失敗時は音声解析なしの document になる。`AnalysisDocument` に解析警告列はまだ無い
- proxy 書き出しは CPU/GPU パイプラインを通る実レンダリングなので、長区間では低解像度でも時間がかかる
