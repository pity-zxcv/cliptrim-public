# 次の一手レビュー: キル検出の方向性と改善優先順位

- 日付: 2026-12-01
- 目的: 実装せず、キル検出の方向性と、それ以外の改善案をコード根拠つきで評価する
- 対象: この worktree の `1f38da7` と、ローカル `master` の `7a87c3c`（hl-w6 評価）に含まれる文書・fixture・評価ツール。hl-w6 の検出器修正実験は `8425a33` で撤回済みなので、現行 detector は `c26187b` 時点の旧挙動とみなした
- 実行範囲: 文書・fixture・実装の読解のみ。cargo・ビルド・検出器変更は実行していない

## 0. 結論

**推奨は 1 つ: 現行規則 detector を production から外さず、「半自動ラベル付け基盤 + 学習モデルの shadow 評価」へ進める。**
これはコーディネーター案 1 を、いきなり置き換えるのではなく段階化した案である。案 2（今の精度で止める）だけでは、blind test の自キル recall 0.667 と 11-01 の密集連続キル失敗が残る。一方、現状の 16 素材・270 行・自キル 81 行では、完全な学習モデル置き換えに必要なデータが足りない。したがって、次の一手は detector 本体ではなく、**学習可能なデータと評価基盤**に投資する。

具体的には:

1. 現行 detector は既定のまま残し、これ以上規則調整で現在の test set に近づけない
2. `hl_dump_killfeed_frames` と既存ラベルを使い、行画像・lane・own/death/other/feed・追跡断片化を学習できる形式へ拡張する
3. まず structured feature の小さな分類器を baseline として shadow 実行し、次に ROI 画像を読む小型 CNN/時間モデルを比較する
4. production 置換は、新しい独立 test set で rows F1 を悪化させず、own-kill F1 が明確に改善し、ゼロ行素材で誤検出が増えない場合だけにする

短期の実用面では、検出漏れを前提にした確認 UX と MCP/GUI の手動補正導線を強化する方が費用対効果が高い。自動下書きは必ずプレビュー経由なので、完全自動化より「漏れを速く見つけて足す」ことを先に改善する。

## 1. 現状の読み取り

### 1.1 精度

`docs/highlight-phase5-results.md` の ±0.5 秒 greedy 評価では:

| 集合 | rows TP/FP/FN | rows P/R/F1 | own TP/FP/FN | own P/R/F1 |
|---|---:|---:|---:|---:|
| validation 6 本 | 100/4/2 | 0.962/0.980/0.971 | 30/0/0 | 1.000/1.000/1.000 |
| holdout 6 本 | 95/9/4 | 0.913/0.960/0.936 | 27/3/2 | 0.900/0.931/0.915 |
| test 4 本（旧 detector） | 37/8/3 | 0.822/0.925/0.871 | 8/2/4 | 0.800/0.667/0.727 |
| test 4 本（hl-w6 実験） | 37/9/3 | 0.804/0.925/0.860 | 8/2/4 | 0.800/0.667/0.727 |

重要なのは rows recall が test でも 0.925 ある一方、own recall が 0.667 まで落ちることである。つまり、少なくとも現 test set では「行が全然見えない」より「行は見えるが自分のキルと判定できない」「追跡が分裂・重複する」方が主問題である。validation の own P/R 1.0 は調整集合への適合であり、generalization を示さない。

test の own 評価対象は uncertain 8 行を除いた 12 行だけなので、統計的な分解能も低い。1 行の差で recall が大きく動く。したがって、test の数値を細かく追いかける規則調整は、測定ノイズへの過学習になりやすい。

### 1.2 失敗の構造

hl-w4/hl-w6 の分析では、主な失敗は次の通りだった。

- fingerprint の逸脱、lane の上下移動、fade-out 後の再獲得による同一行の分裂・重複
- 連続キル・同時キルで lane 追跡が壊れる
- 480 px 解析では自キルの黄色枠 vote が弱く、own attribution を落とす
- assist portrait や agent 色の弱い黄色を自分の黄色枠と誤認する
- performance telemetry が行末端・黄色枠へ重なり、row/own 判定を壊す
- 出現アニメーションや HUD 重なりで検出時刻が ±0.5 秒を外れる
- 長い player 名で行幅が変わり、固定幅前提の色情報がずれる

現行実装は `crates/hl-analysis/src/killfeed_legacy.rs` が全フレーム走査、`killfeed.rs` が v6 系の lane/tracker 実装である。`killfeed.rs` では normalized lane を x 0.66..1.0、y 0.088..0.271 に置き、team green `[102,192,167]`、red `[239,91,84]`、yellow `[236,231,119]`、32 bin fingerprint、EMA 更新、作成抑制・upward fragment 判定を使っている。規則は既にかなり具体的で、さらに閾値を足すほど「開発集合に合わせた例外処理」になりやすい。

### 1.3 データ量の実態

hl-w6 を含む `crates/hl-analysis/tests/fixtures/` では killfeed label JSON が 17 個、audio label JSON が 5 個で、ファイル数は合計 22 個である。audio label はすべて同名の killfeed 素材と重なり、一意な録画 stem は 17 個である。ただし `2026-11-27` は source media が無く eval set から外れているため、**現在の named eval set で採点できる視覚正解は 16 本**である。named eval set は validation 6・holdout 6・test 4 で、test には 2026-11-01/11-07/11-10/11-13 が入る。

killfeed 行数は 270 行で内訳は ownKill 81、otherKill 164、ownDeath 20、otherFeed 5、uncertain 8 である。画像分類や object detection の学習データとしては非常に少ない。さらに現在のラベルは時刻と種別が中心で、行の bounding box、lane、own 判定根拠、telemetry 重なり、row 出現/消滅、agent/icon 情報を直接持たない。学習に進む前に label schema を拡張する必要がある。

### 1.4 製品側の条件

自動下書きは採用前プレビューが必須である。`crates/hl-app/src/app/analysis/draft.rs` の `adopt_auto_draft` は `previewed` を要求し、`crates/hl-editlist/src/draft.rs` の `build_auto_draft` は low confidence、non-own、rejected、duplicate を見送り候補として残す。したがって製品として必要なのは、完全な自動判定だけでなく、

- 高確度はそのまま採用する
- 低確度を要確認として見逃さない
- 非採用理由を説明する
- 手動で 1 操作追加できる
- 修正が再生成・再解析へ反映される

ことである。検出器単体の F1 が少し悪くても、review cost が低ければ実用になる。逆に F1 を少し上げても、確認 UI が不便なら作業時間は減らない。

## 2. キル検出の方向性比較

### 2.1 一覧

| 案 | 効果見込み | 必要データ | 工数 | 主なリスク | 推論速度 | 判定 |
|---|---|---|---|---|---|---|
| 現行規則をさらに調整 | 低〜負 | 追加不要 | 小 | 開発/test への過学習、例外の増殖 | 現状と同じく軽い | **止める** |
| 今の精度で止め、確認 UX へ投資 | 中。実作業時間は短縮 | 不要 | 小〜中 | recall 自体は改善しない | 影響なし | 補助として必須 |
| structured feature の小型学習器 | 中。own 判定の第一 baseline | 現行 event ラベル + track 特徴 | 中 | handcrafted feature が既に情報を捨てている | CPU で十分軽い見込み | shadow baseline にする |
| ROI 画像の小型 CNN/時間モデル | 中〜高。yellow枠・重なり・行存在を直接学べる | bbox/lane/種別つき画像。最低でも現状の数倍 | 中〜大 | データ不足、合成 augmentation の domain gap | 入力が小さいので CPU/DirectML とも十分軽い見込み | **主候補** |
| object detector / 事前学習済み backbone | 中〜高。行・黄色枠・agent icon を同時検出できる | bbox annotation が必要 | 大 | 270 行では少なすぎる、モデル導入が重い | RX 9070 XT なら軽いが準備コスト大 | データ増後に検討 |
| OCR | 低〜中。row identity には使える可能性 | 文字領域と転写ラベル | 中 | 任意文字・streamer mode・font/HUD scale 依存。own 判定そのものには不要 | Windows/OCR や小型 OCR なら実用圏 | 主解にしない |
| template matching | 低〜中 | 少数の代表 template | 小 | 名前長・HUD scale・agent icon で脆い | 非常に軽い | prelabel 補助まで |
| 音声融合 | 中。own の補強・review ranking に有効 | 既存 audio label を拡張 | 中 | recall が低く、visual-guided 抽出は visual own 前提で循環する | 音声解析は既存処理内で軽い | feature として採用 |
| ゲーム側情報（Overwolf/replay bookmark） | 状況次第で高いが既存録画に効かない | 外部 runtime/手動 bookmark | 中 | 常駐アプリ、version 依存、過去録画を救えない | 画面推論不要 | optional plugin に留める |
| 大きな事前学習済み視覚モデル/VLM | 不明〜中 | prompt/fine-tune 用データ | 大 | 過剰、ローカル実行コスト、遅延、検証困難 | 4 fps 常時処理には重い | 不採用 |
| ONNX Runtime / DirectML | 学習モデルの実行基盤 | 学習済み ONNX | 中 | D3D11/D3D12 interop と依存増 | RX 9070 XT で余裕がある見込み | CNN 採用時に使う |

必要データ量の目安は段階で分ける。structured baseline は既存 270 行でも first experiment を作れるが、素材単位 split では 16 本しかないため結論用には不足する。ROI image model は少なくとも 50 本・500 行規模、できれば 100 本・1000 行規模を目指し、自キルだけで 150〜300 行、telemetry 重なり・長い名前・同時行を意図的に含める必要がある。object detector は bbox 1 つずつの annotation が必要なので、少なくとも同規模の行画像へ bbox を付け直すまで導入判断を保留すべきである。augmentation は増やせても、未知の HUD/名前/重なりパターンそのものは増やせない。

### 2.2 案 1: 小さな学習モデルへ切り替える

長所:

- yellow 枠の色、行の形状、telemetry 重なり、agent portrait の違いを、人手の規則ではなく画像から学べる
- 行存在と own attribution を分けられる。現状は行 recall が比較的高いので、own 判定だけでも改善効果が大きい
- 入力 ROI が小さい。`hl_dump_killfeed_frames` が切り出すのは 480x270 基準で約 x 0.625..1.0、y 0.055..0.32 の領域であり、元 2560x1440 では高々数百 px 幅である。常時 video decode に比べれば推論負荷は小さい
- shadow 実行なら production を壊さず比較できる

短所:

- 現状の視覚正解は一意 16 素材・270 行で、自キル 81 行しかない。deep learning の本格導入には少なすぎる
- 時刻ラベルだけでは「どこに行があるか」「なぜ own か」を直接教えられない
- 連続キルや同時キルの時間構造が本質なので、単純な frame classifier だけでは tracker の分裂・重複を解けない
- ONNX/DirectML 導入は dependency、モデル versioning、GPU fallback、cache key への mode/model version 追加を伴う

評価:**方向としては正しいが、現データ量でいきなり置き換える案 1 は早すぎる。**
まず shadow baseline とデータ拡張が必要である。

### 2.3 案 2: 今の精度で止めて他の改善へ

長所:

- validation/holdout では rows F1 が 0.971/0.936 で、完全に使えない水準ではない
- 自動下書きは preview-first であり、漏れは手動追加できる設計になっている
- 規則調整の追加は収穫逓減どころか悪化した実績がある

短所:

- blind test の own recall 0.667 は、連続キルの中心場面で漏れが出ることを意味する
- test で rows recall 0.925 なのに own recall 0.667 という構造は、学習または追加 signal で改善できる可能性が高い
- 「止める」だけでは、ラベル拡張や review 修正の情報が将来の改善に蓄積されない

評価:**production detector をこれ以上触らない意味では正しい。ただし改善全体を止めるべきではない。**
短期リリース判断としては案 2、研究・製品基盤としては段階化した案 1 を進めるのが妥当である。

### 2.4 OCR と template matching

OCR は killer/victim/agent 名の識別に使えるが、own kill 判定は Valorant の黄色枠が直接示す。player 名は任意文字で、streamer mode では agent 名に置き換わる。OCR を主判定にすると、汎用 OCR の文字誤り・小さなフォント・重なりの影響を新たに引き受けることになる。行 identity の照合やアシスト portrait の除外に副次的には使えるが、主解ではない。

template matching は色と形が固定に近い killfeed に向くように見えるが、player 名長で横幅が変わり、HUD scale、font rendering、agent icon、telemetry 重なりで脆い。既存 detector と同じ弱点を別実装で持つ。ただし半自動ラベル付けでは、行領域の初期候補や黄色枠の prelabel としては安価に使える。

### 2.5 音声融合

既存の `crates/hl-analysis/src/lib.rs::add_kill_confirmation_events` は visual row を中心に fire、hit、own、killConfirmSound を結び、`killConfirmed` を作る。しかし音単体の性能はまだ弱く、phase3 の leave-one-out では kill sound が visual oracle でも P 0.500/R 0.526、hit は end-to-end recall 0.200 前後である。したがって音声で row 検出を置き換えることはできない。

一方、キル確認音は自分のキルに対応する signal なので、own attribution の追加 feature としては価値がある。特に黄色枠 vote が弱い行を「要確認」へ上げる、または高確度音 evidence がある行の own confidence を補正する用途に向く。注意点は、visual own の時刻へ絞った guided extraction をそのまま独立 evidence に使うと循環することである。独立 onset/grid detector の score を feature 化し、visual-guided な命中は診断用途に分けるべきである。

### 2.6 ゲーム側情報

Valorant replay と match bookmark は進化しているが、replay は録画ではなく gameplay を別途録画する必要がある。Overwolf GEP は公式に近く有力だが、別アプリ常駐、イベントの version 依存、録画時点で動いている必要がある。既存の OBS 録画や過去素材には効かない。Vanguard 下での memory reading は現実的ではない。したがって、主経路は画面解析のまま、Overwolf 等は新規録画向け optional plugin とするのが妥当である。

### 2.7 GPU/推論速度

RX 9070 XT 優先だが、この問題で推論速度は主ボトルネックではない。killfeed ROI は小さく、4 fps 解析でも 180 秒で 720 frame である。小型 CNN なら CPU でも実用圏に入る可能性があり、ONNX Runtime DirectML ならさらに余裕が出る見込みである。D3D11 中心の現行 pipeline と DirectML/D3D12 の texture interop を最初から最適化する必要はなく、ROI RGB を CPU へ読み戻して推論しても帯域は小さい。先に model quality と cache key/versioning を確立し、速度が問題になってから zero-copy 化すべきである。

## 3. 推奨する進め方

### 3.1 段階 A: データと評価基盤

- `killfeed-eval-sets.json` と fixture の帳票を作り、22 label JSON と一意素材数の差を解消する
- 各素材に map、resolution、HUD scale、colorblind 設定、telemetry on/off、長い player 名の有無を記録する
- ラベルへ lane、bbox、row onset/offset、own/death/other/feed、uncertain 理由、occlusion flag を追加する
- `hl_dump_killfeed_frames` の manifest/frame RGB を学習用 snapshot として versioned に保存し、評価 cache と混ぜない
- test set は凍結を維持し、調整には validation/holdout と新規開発素材だけを使う

### 3.2 段階 B: 半自動ラベル付け

- 現行 detector の出力、template の prelabel、1 fps/4 fps contact sheet を初期値として表示する
- 人間は行を 1 から作るのではなく、分割/統合/own 判定/時刻修正だけを行う UI にする
- detector が low confidence の行、telemetry overlap、simultaneous row を優先キューへ出す active learning にする
- GUI の `KillReviewStore` で保存している confirmed/rejected/manual を学習ラベルと混同しない。review 状態は製品用、学習ラベルは真値用に分ける

### 3.3 段階 C: shadow model

最初に作るべきものは巨大な end-to-end 模型ではない。

1. **structured baseline**: `RowTrack`/`LaneObservation` が既に計算する fingerprint、色 vote、lane 位置、時間差、同時行数、telemetry overlap proxy、音声 score を入力にし、own/other/death/fragment を予測する小さな分類器。勾配 boosting か logistic/linear 系でよい
2. **image CNN baseline**: killfeed ROI から row presence heatmap、lane、birth/continuation、own/death/other を予測する小型 CNN。tracking は既存 DP/tracker を残し、検出 score だけ置き換える
3. 両者を `legacy|tracker|roi|v6` と同じ eval harness で shadow 比較し、event-level P/R/F1 で判断する。frame accuracy は診断に留める

採用条件の例:

- rows F1 が test/新規独立集合で旧 detector を下回らない
- own F1 が少なくとも 0.1 以上改善する、または recall を大きく改善しつつ precision を維持する
- `2026-11-10-1354` のようなゼロ行素材で新規 FP を出さない
- 低確度を要確認へ回す calibrated confidence が、現行の 0.80 閾値運用より review 件数を増やさない

## 4. キル検出以外の改善案（優先度順）

過去レビューで実装済みになった項目は除外し、現在のコード・文書に残っている形へ再評価した。

### 1. GUI と MCP でキル確認メタ・手動キルを共有する

- 根拠: `crates/hl-app/src/analysis.rs::load_kill_review` / `save_kill_review` は `KillReviewStore` を cache sidecar に保存する。`crates/hl-app/src/app/analysis/draft.rs::auto_draft_analyses` は review 状態と manual flag を `AutoDraftEvent` へ渡す。一方 `crates/hl-mcp/src/lib.rs::draft_edit` は analysis JSON の event を `manual: false`、`rejected: false` で生成する
- 問題: GUI で却下・確認・手動追加した情報が MCP draft に反映されない。逆に MCP フローでは人間/エージェントが manual kill を足す正式 API がなく、検出漏れを下書き生成へ戻せない
- 改善: shared cache sidecar schema を MCP から読み、`upsert_kill_review` / `add_manual_kill_event` / `set_kill_review_status` を追加する。analysis cache key と mode/version を receipt に記録する
- 効果: 検出 recall が未完でも、preview-first workflow の取りこぼし修正コストを大きく下げる。学習用 review signal の土台にもなる

### 2. 自動下書きとキル候補へ証拠フレーム・個別試聴導線を出す

- 根拠: `crates/hl-app/src/app/view/panels/draft.rs::render_auto_draft_section` は source、時刻、style、cluster を文字で表示し、「主キル」「型を変える」「除外」「追加」がある。`crates/hl-app/src/app/view/panels/analysis.rs::render_analysis_panel` も候補行は時刻と confidence の文字列中心である。一方 `hl_analysis::AnalysisEvent` には `evidence_frame_path` がある
- 問題: preview 全体は見られるが、個別候補を採用/除外する前に、そのキル周辺だけを素早く確認する導線が弱い
- 改善: row クリック時に該当 source time へ seek する現行動作を活かしつつ、行内または選択詳細に証拠 frame/contact strip を出す。draft row ごとに「この範囲だけ試聴」できる loop audition を付ける
- 効果: 低確度 salvage と見送り候補の判断時間を短縮し、検出器の imperfect recall を UX で吸収する

### 3. MCP に最終レンダリングと複数形式 export の正式 tool を追加する

- 根拠: `crates/hl-mcp/src/lib.rs` の tool 一覧には `render_proxy_segment` / `get_rendered_frames` はあるが、最終 output を書く正式 `render_editlist` tool がない。GUI 側では `crates/hl-app/src/app/export/plan.rs::plan_export_jobs` が 16:9/9:16/both を作るが、MCP から再利用できない
- 問題: MCP で分析・下書き・proxy 確認まで完結しても、最終 export だけ GUI 操作または CLI へ降りる必要がある
- 改善: 上書き禁止、preflight、progress polling、receipt、16:9/9:16/both variant、cache/検証結果を含む `render_editlist` job tool を追加する
- 効果: dogfood2 で 12〜14 操作まで減った MCP フローを、最終出力まで一貫させられる

### 4. 自動下書きの手動修正を学習可能な修正ログとして残す

- 根拠: `crates/hl-app/src/app/analysis/draft.rs::rebuild_auto_draft_with_mods` は `excluded_cluster_keys`、`force_event_keys`、`style_overrides`、`hero_overrides` をメモリ上の UI state として再生成へ渡す。`hl-editlist/src/draft.rs::build_auto_draft` も `AutoDraftOptions` でそれらを受けるが、採用後の修正履歴は永続化されない
- 問題: 利用者が毎回除外する候補、好む style、hero の選び方が蓄積されない。次回の自動下書きは同じ間違いを繰り返す
- 改善: EditList とは別の local-only feedback log に、cluster key ではなく source/media identity・時刻・候補特徴・採否・style/hero 修正を保存する。集計して low-confidence threshold、style 選択、cluster size の重みへ反映する
- 効果: kill detector 自体が同じでも、下書きの実用精度が利用者へ適応する。ClipTrim の learning と同じ思想で fail-open にできる

### 5. 解析 pipeline の音声/映像重ね合わせと適応的並列化

- 根拠: `crates/hl-app/src/app/analysis/queue.rs` は single-worker FIFO で、選択素材だけを先頭へ寄せる。`crates/hl-analysis/src/lib.rs::analyze_media_with_cancel_and_progress` は media open 後に音声抽出/beat/オンセットと video extraction を順に処理する。MCP 側は `analyze_media_batch` が最大 4 並列だが、GUI は 1 本ずつである
- 問題: dogfood2 では cold batch 解析が 252 秒だった。選択素材優先はできても、CPU 音声解析と GPU/decoder 依存の映像解析を重ねられていない
- 改善: 1 素材内で音声 CPU 処理と video frame extraction を overlap し、複数素材では GPU contention を計測しながら 2 本程度まで adaptive に並列化する。MCP/GUI 共通の scheduler policy にする
- 効果: 自動下書き開始までの待ち時間を直接減らす。機能追加より利用者体感が大きい
- リスク: video engine 共有による逆効果があるので、serial baseline との計測を必須にする

### 6. プレビュー AV sync の scanout/present 残件を仕上げる

- 根拠: `crates/hl-app/src/app/playback/worker.rs::insert_playback_frame` は ring へ frame を入れ、`degrade_quality_after_skips` が品質段を落とす。`crates/hl-app/src/app/playback/av_sync.rs::ScanoutSyncDispatcher` は DXGI scanout timing を使って audio position と比較する。`crates/hl-app/examples/measure_preview_av_sync.rs` が検証 harness である
- 問題: 設計書の現状では、負荷なし 6 秒以降は ±1 frame 内に入ったが、UI present を 60 fps へ近づける条件、startup prime 中の外れ値、並行負荷時の最大 1.123 frame が残っている
- 改善: present scheduling の位相選択、startup prime の厳密化、並行負荷時の再現条件つき regression test を追加する。品質 drop と AV resync を分離したまま維持する
- 効果: 音ゲー的な拍合わせ編集で、画面と音のずれ判断を利用者が安心して行える

### 7. 高負荷演出 shader の zero-weight culling・sample sharing を進める

- 根拠: `crates/hl-render/src/blend.rs` の HLSL `main` は `tap_count` 分 loop し、`weight` が 0 でも `sample_post_effects_rgb` を呼ぶ。`sample_post_effects_rgb` は radial だけの場合に 3 tap x RGB 取得を 1 回へ減らす最適化済みだが、radial+chromatic では各 radial position で r/g/b を別 sample している
- 問題: v5 測定では crossfade x5 0.64x、radial blur impact 0.40x、radial+chromatic 1.49x、worst-case confirmation render 0.47x だった。240 fps 素材を 60 fps へ出す通常編集に対し、演出密度が高い区間だけ実時間を割る
- 改善: host 側で zero/near-zero weight tap を compact し、shader 側でも early continue する。radial sample 位置間で chroma sample を共有できる式へ整理し、preview では impact 区間だけ taps 上限を下げる。compositor pass 数削減と併せて測定する
- 効果: 高負荷演出の worst-case を改善し、書き出し時間と preview 品質 drop の両方へ効く

### 8. smart render / ClipTrim 再入力の残件を整理する

- 根拠: `crates/hl-render/src/pipeline/smartrender.rs` / `packetmux.rs` / `crossamf.rs` と `crates/hl-editlist/src/smart.rs` が smart rendering を担う。設計書の Phase 4 には、複数 sample description を ClipTrim 側で再入力できるか、decode 重複を避ける parallel 構成、速度可変・追加音声床を含む分割、B frame 素材の nonzero `media_time` edit list、music bed/混在再エンコード時の連続 AAC fallback が残件とある
- 問題: ClipTrim の無劣化カット思想と highlight editor の smart output が完全には往復しない。ユーザが ClipTrim で後処理し直す運用で劣化や再エンコードが起き得る
- 改善: まず smart output の container metadata を inspect する fixture test を追加し、ClipTrim importer が複数 sample description と edit list を扱えるかを決める。音楽床を含む場合は smart copy 対象外と明示する
- 効果: 配布ワークフローの後工程で無駄な再エンコードを減らす。優先度は主用途の頻度に依存する

### 9. Media Foundation/COM lifetime を RAII で一元化する

- 根拠: `crates/hl-render/src/audio.rs::ensure_media_foundation` と `open_pcm_reader`、`crates/hl-render/src/gpu.rs::Gpu::create_with_adapter` は `CoInitializeEx` / `MFStartup` を呼ぶが、対応する `MFShutdown` / `CoUninitialize` が見えない
- 問題: 短命 CLI では実害が小さいが、長時間 GUI で decode reader を何度も作ると、COM/MF の初期化責任が曖昧になる。異常終了や thread 数増加時の診断も難しい
- 改善: process/thread 単位の refcounted guard か、明示的に leak する singleton のどちらかへ統一し、reader drop と shutdown 方針を文書化する。GUI では decode worker ごとに初期化せず共有 runtime state にする
- 効果: リソース漏れ・長時間稼働時の不定問題を減らし、audio/video decode の保守性を上げる

### 10. 起動時間・常駐メモリの regression 計測と GPUI patch の upstream/整理

- 根拠: `tools/measure-footprint.ps1` と `crates/hl-app/src/startup.rs` が起動・footprint 計測の入口である。設計書には cold/warm 起動の再測定と、待機 private memory の GPUI 初期化調査が残るとある。workspace では gpui 関連を `gpui-pre` / `gpui-pre-windows` / gpui-kit ピンで組み合わせている
- 問題: 軽量化は一度の最適化で終わらず、依存 update や assets 追加で簡単に戻る。local patch があると maintenance cost も増える
- 改善: cold/warm start、idle private memory、zip サイズを CI/手動 release checklist で比較できる regression harness にし、GPUI 側の初期化 patch は upstream 可能なものと製品固有なものへ分ける
- 効果: 既に得た zip 30.3% 削減などを維持し、配布物の軽さを崩さない

## 5. 総合おすすめ順トップ 5

### 1位: キル検出は「データ基盤 + shadow 学習モデル」へ進める

最大の不明点は detector のアルゴリズムではなく、十分な画像/行単位ラベルがないことである。現行 detector は rows recall が比較的高いので完全置換ではなく、own attribution・fragment 判定を学習で改善する余地が大きい。production を壊さず検証できるため、リスクと効果のバランスが最もよい。

### 2位: GUI/MCP のキル確認メタと手動キー導線を統一する

検出漏れをユーザーが補う仕組みは製品思想と一致する。現状は GUI 側だけに `KillReviewStore` があり、MCP draft へ反映されない。ここを繋ぐと、検出器が未完成でも実用時間を短縮でき、将来の学習データ取得にも効く。

### 3位: 証拠フレームと個別試聴を review/draft UI に出す

低確度候補をどう扱うかは、結局人間が決める。文字列だけの行より、証拠 frame・contact strip・該当範囲だけの loop audition の方が判断が速い。検出器改善と独立して効果があり、実装リスクも比較的低い。

### 4位: 解析 pipeline を overlap / adaptive 並列化する

cold analysis の待ち時間は dogfood 上の最大級の摩擦である。GPU/decoder が競合する可能性はあるが、音声 CPU 処理と映像処理を重ねるだけでも改善余地がある。機能ではなく待ち時間を削るため、すべての自動下書き利用者に効く。

### 5位: scanout/present 基準の AV sync 残件を仕上げる

拍合わせ編集では、preview の音画ずれは検出精度と同じくらい重要である。既に ±1 frame へ近いところまで来ているため、残りの startup/並行負荷 outlier を計測付きで潰す価値が高い。ここを放置すると、キル位置や拍位置の手修正精度そのものを疑うことになる。

次点は MCP の最終 render tool である。MCP フローをエンドツーエンドで完結させる意味は大きいが、現状でも CLI/GUI で最終出力はできるため、上記 5 件よりは一段下と判断した。

## 6. やらない方がよいこと

- 現在の test set に合わせた閾値調整や、個別素材名を意識した規則追加
- 270 行だけで end-to-end の大きな画像モデルを学習して production 置換する
- OCR だけで own kill 判定を作る
- Overwolf GEP を必須依存にする
- kill sound 単独で row を生成する
- DirectML zero-copy など、model quality が未確立な段階での推論最適化

## 7. 最終判断

現行 detector を捨てる必要はない。rows の土台は既にあり、問題は own attribution と時間追跡に集中している。したがって、次の投資は「規則をもう一段複雑にする」でも「大きな学習モデルへ賭ける」でもなく、**人間の修正を低コスト化しながら、その修正と画像証拠を学習可能なデータへ変えること**である。この路線なら、仮に学習モデルが失敗しても review UX とデータ基盤は残り、成功した場合は現在の規則 detector と同じ evaluation harness で安全に置き換えられる。
