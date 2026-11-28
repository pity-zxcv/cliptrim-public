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

## Dogfood follow-up（2026-11-29）

GUI/MCP で実素材 4 本から highlight Edit を通し作りした記録を `docs/highlight-dogfood.md` に追加した。dogfood で見つかった小さい問題として、解析対象 source の focus 順、古い clip index での style 適用失敗、style 適用後の output time が clip-local だった問題、MCP write verification の過剰な厳密等値を修正した。大きい課題（アクセシビリティ、kill 候補の整理、batch beat alignment、MCP batch/scaffold API）は同文書に提案として残した。

## 2026-11-29: hl-app の構造分割（hl-u7）

- 振る舞いと公開名を変えずに `hl-app` の大きなファイルを責務別へ分けた。`app.rs` は shared state/types を残す `app/mod.rs` と、入力・WorkEvent・lifecycle の `runtime/`、playback、preview、project、analysis、export、描画の `view/` に分けた。`panels.rs` はパネル別、`view.rs` は layout/timeline/speed に分け、`render_center` だけを view の合成点へ残して layout との相互依存を避けた。
- `model.rs` は EditList の状態と公開型を `model/mod.rs` に残し、永続化・timeline・undo/redo・clip 編集・speed key・audio・marker・effect・設定・event/beat 操作へ分けた。`EditorModel` の公開メソッド名と `hl_app::model` / `hl_app::app` から見える試験用 API は変えていない。
- 下位層の media key/waveform/scan/probe を `media_state.rs` と `scan.rs` に寄せ、project→analysis/runtime、project 内部、view 内部に出た module cycle を依存方向の整理で解消した。`EditorModel` の操作面が元から広いことは公開 API を変えられない今回の範囲では縮められないため、既存 architectural debt として `shallow-module hl_app::model` を lint baseline に記録した（新規の cycle/tangle ではない）。
- 分割後は `crates/hl-app/src` 12 項目、`app/` 10 項目、`model/` 11 項目で、hl-app 内の最大ファイルは `app/analysis/ops.rs` の 844 行。`media`・`media_key`・`preview_audio` は公開名を保ったまま `src/media/` に集め、目標の 1 ファイル 1200 行以下・1 フォルダー 12 項目以下を満たす。
- 検証: `powershell -File tools/rust-check.ps1` が build / clippy / fmt / deslop / test まで完走。実アプリを `--demo --background` で起動し、実録画の preview・速度カーブ・3 クリップの timeline・side panel が描画されることを `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-app-split\hl-app-after-split.png` で確認した。
