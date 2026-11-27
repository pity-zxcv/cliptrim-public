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

- キルログ ROI の false positive 削減が最大の残課題。購入フェーズ/スコアボード抑制、テンプレートまたは色/字形の確認、連続 active 区間の merge、グローバル motion・scene change 付近の抑制が必要
- confidence は未校正。イベント種別ごとの正例/負例ラベルを集めて閾値・重みを調整する必要がある
- 音声イベントは onset + spectral centroid の単純分類。銃声・命中音・環境音の区別は未検証。根拠映像フレームは低レート映像サンプルの最近傍で、オンセット時刻そのものではない
- ダウンビートは 4/4 前提の単純位相選択。セクション検出や拍子推定は無い
- `analysisRef` の音合わせ差分は、現状は解析イベント時刻と EditList 出力時刻を直接比べる簡易版。timeMap による source/output 写像まではまだ厳密ではない
- 音声デコード失敗時は音声解析なしの document になる。`AnalysisDocument` に解析警告列はまだ無い
- proxy 書き出しは CPU/GPU パイプラインを通る実レンダリングなので、長区間では低解像度でも時間がかかる
